//! The sync engine: writes connector pages into the graph, idempotently and incrementally.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ko_graph::{ErasureOrigin, Graph, GraphError};
use ko_kernel::{
    BranchName, Cause, CommitId, DERIVED_FROM, Document, DocumentId, KernelType, Label, LabelSet, Node,
    NodeId, Person, Props, Record, ScopeId, Source, SourceContent, SourceId, TenantCtx, TypeName,
};
use ko_store::{Ref, Store};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::item::{Connector, ConnectorError, ExternalItem};

/// Namespace for every deterministic id minted here.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_636f_6e6e_4563_8074_6f72_7300_0001);
const STATE_TYPE: &str = "ConnectorState";

pub struct SyncConfig {
    /// Scope the content lands in.
    pub scope: ScopeId,
    /// Maximum pages per run (10).
    pub max_pages: usize,
    /// Maximum characters per source chunk (2000).
    pub chunk_chars: usize,
}

impl SyncConfig {
    /// Defaults: 10 pages per run, 2000-character chunks.
    pub fn new(scope: ScopeId) -> Self {
        Self {
            scope,
            max_pages: 10,
            chunk_chars: 2000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncReport {
    /// Sources to hand to the ingest pipeline.
    pub new_sources: Vec<SourceId>,
    pub documents_created: usize,
    pub documents_updated: usize,
    pub unchanged: usize,
    pub shredded: usize,
    /// The erasure commits made for items deleted at the source: (source, commit on `main`).
    /// The caller settles each (beliefs, packs) and queues the purge.
    pub erasures: Vec<(SourceId, CommitId)>,
    /// The cursor to resume from.
    pub cursor: Option<String>,
    pub done: bool,
}

/// The label put on restricted content of a connector: `restricted:<name>`.
///
/// Characters outside `[a-z0-9_:-]` in `connector` become `_` and the name is cut so the
/// label fits the 64-character limit, so this is total.
pub fn restricted_label(connector: &str) -> Label {
    let name: String = connector
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | ':' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(50)
        .collect();
    let name = if name.is_empty() { "unknown" } else { &name };
    // Always valid by construction; the iterator form avoids a panic path.
    std::iter::repeat_with(|| Label::new(&format!("restricted:{name}")))
        .find_map(Result::ok)
        .unwrap_or_else(|| restricted_label("unknown"))
}

/// Splits text into chunks of at most `max_chars` characters, preferring paragraph then
/// sentence then whitespace breaks. Chunks are trimmed, never empty and never split a
/// character; only whitespace is lost.
pub fn chunk(text: &str, max_chars: usize) -> Vec<String> {
    let max = max_chars.max(1);
    let min_soft = max / 4;
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if rest.chars().count() <= max {
            out.push(rest.to_owned());
            break;
        }
        let (mut para, mut sent, mut ws) = (None, None, None);
        let mut prev: Option<char> = None;
        let mut hard = rest.len();
        // Cutting at byte `i` keeps `k` characters, so candidates are valid for k <= max.
        for (k, (i, c)) in rest.char_indices().enumerate() {
            if k == max {
                hard = i;
            }
            if k > 0 && c.is_whitespace() {
                ws = Some(i);
                if k >= min_soft {
                    if rest[i..].starts_with("\n\n") {
                        para = Some(i);
                    }
                    if prev.is_some_and(|p| matches!(p, '.' | '!' | '?')) {
                        sent = Some(i);
                    }
                }
            }
            if k >= max {
                break;
            }
            prev = Some(c);
        }
        let cut = para.or(sent).or(ws).unwrap_or(hard);
        let piece = rest[..cut].trim_end();
        if !piece.is_empty() {
            out.push(piece.to_owned());
        }
        rest = rest[cut..].trim_start();
    }
    out
}

fn document_id(connector: &str, external_id: &str) -> DocumentId {
    DocumentId::from_uuid(Uuid::new_v5(
        &NAMESPACE,
        format!("{connector}:{external_id}").as_bytes(),
    ))
}

fn source_id(doc: DocumentId, index: usize, text: &str) -> SourceId {
    let digest = hex::encode(Sha256::digest(text.as_bytes()));
    SourceId::from_uuid(Uuid::new_v5(
        &doc.as_uuid(),
        format!("{index}:{digest}").as_bytes(),
    ))
}

fn state_id(connector: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(
        &NAMESPACE,
        format!("connector-state:{connector}").as_bytes(),
    ))
}

/// Syncs connectors into the graph.
pub struct SyncEngine {
    graph: Graph,
}

/// What the graph holds for one item's document.
struct Existing {
    document: Option<Record<Document>>,
    sources: BTreeMap<SourceId, Record<Source>>,
}

impl SyncEngine {
    pub fn new(graph: Graph) -> Self {
        Self { graph }
    }

    /// Pulls up to `max_pages` pages from the stored cursor and writes them to `main`.
    /// `ctx` must be a system ctx.
    pub async fn sync(
        &self,
        ctx: &TenantCtx,
        connector: &dyn Connector,
        config: &SyncConfig,
        now: DateTime<Utc>,
    ) -> Result<SyncReport, ConnectorError> {
        let store = self.graph.system_store(ctx)?;
        let name = connector.name();
        let main = BranchName::main();
        let head = store.resolve(ctx, &Ref::main()).await?;
        let scope = store
            .get_node(ctx, &Ref::Commit(head), config.scope.into())
            .await?;
        if !scope.is_some_and(|n| n.ty.as_str() == "Scope") {
            return Err(ConnectorError::UnknownScope(config.scope));
        }
        let internal = Label::new("internal")?;
        let mut cursor = self.cursor(ctx, name).await?;
        let mut report = SyncReport {
            cursor: cursor.clone(),
            ..SyncReport::default()
        };
        let mut pages = 0;
        while pages < config.max_pages {
            pages += 1;
            let page = connector.pull(cursor.as_deref()).await?;

            // Later duplicates of an item supersede earlier ones.
            let mut latest: BTreeMap<&str, &ExternalItem> = BTreeMap::new();
            for item in &page.items {
                latest.insert(item.external_id.as_str(), item);
            }

            // Items deleted at the source are erased for real, before the page is written (so
            // the page's own commit pins the head after them, and a failure here leaves the
            // cursor where it was: the next run pulls the page again and finds the rest). Each
            // source is erased by `Graph::erase_source_for`: its key is shredded, the claims
            // left without a living source are redacted, and the commit carries the typed
            // marker the purge looks for (spec 0068).
            {
                let head = store.resolve(ctx, &Ref::main()).await?;
                let at = Ref::Commit(head);
                for item in latest.values().filter(|i| i.deleted) {
                    let doc_id = document_id(name, &item.external_id);
                    let existing = load_existing(&self.graph, &*store, ctx, &at, doc_id).await?;
                    let mut erased = 0;
                    for rec in existing.sources.values() {
                        if matches!(rec.value.content, SourceContent::Inline { .. }) {
                            let e = self
                                .graph
                                .erase_source_for(
                                    ctx,
                                    rec.value.id,
                                    now,
                                    ErasureOrigin::Connector,
                                )
                                .await?;
                            if let Some(commit) = e.commit {
                                report.erasures.push((rec.value.id, commit));
                            }
                            erased += 1;
                        }
                    }
                    if existing.document.is_some() && erased == 0 {
                        report.unchanged += 1;
                    }
                    report.shredded += erased;
                }
            }

            let head = store.resolve(ctx, &Ref::main()).await?;
            let at = Ref::Commit(head.clone());
            let people = people_by_email(&*store, ctx, &at).await?;
            let mut tx = self.graph.tx_at(ctx, &main, &head).await?;
            let mut page_sources = Vec::new();

            for item in latest.values() {
                let doc_id = document_id(name, &item.external_id);
                if item.deleted {
                    continue;
                }
                let existing = load_existing(&self.graph, &*store, ctx, &at, doc_id).await?;
                let labels = if item.restricted {
                    LabelSet::from_labels([restricted_label(name)])
                } else {
                    LabelSet::empty()
                };
                let scopes = BTreeSet::from([config.scope]);
                let desired_doc = Record {
                    value: Document {
                        id: doc_id,
                        title: item
                            .title
                            .clone()
                            .unwrap_or_else(|| item.external_id.clone()),
                        uri: item.uri.clone(),
                        connector: Some(name.to_owned()),
                        mime: None,
                    },
                    labels: labels.clone(),
                    scopes: scopes.clone(),
                };
                let author = item
                    .author_email
                    .as_ref()
                    .and_then(|e| people.get(&e.to_lowercase()).copied());
                let chunks: Vec<(SourceId, String)> = chunk(&item.text, config.chunk_chars)
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| (source_id(doc_id, i, &text), text))
                    .collect();
                let wanted: BTreeSet<SourceId> = chunks.iter().map(|(id, _)| *id).collect();

                let doc_changed = existing.document.as_ref() != Some(&desired_doc);
                let stale: Vec<&Record<Source>> = existing
                    .sources
                    .values()
                    .filter(|r| {
                        matches!(r.value.content, SourceContent::Inline { .. })
                            && !wanted.contains(&r.value.id)
                    })
                    .collect();
                let to_write: Vec<&(SourceId, String)> = chunks
                    .iter()
                    .filter(|(id, text)| match existing.sources.get(id) {
                        Some(r) => {
                            r.labels != labels
                                || !matches!(&r.value.content,
                                    SourceContent::Inline { text: t, .. } if t == text)
                        }
                        None => true,
                    })
                    .collect();
                if !doc_changed && stale.is_empty() && to_write.is_empty() {
                    report.unchanged += 1;
                    continue;
                }
                if doc_changed {
                    tx.put(desired_doc)?;
                }
                for (id, text) in to_write {
                    let record = Record {
                        value: Source {
                            id: *id,
                            kind: item.kind.clone(),
                            uri: item.uri.clone(),
                            content: SourceContent::Inline {
                                text: text.clone(),
                                language: item.language.clone(),
                            },
                            author,
                            captured_at: item.updated_at,
                        },
                        labels: labels.clone(),
                        scopes: scopes.clone(),
                    };
                    match existing.sources.get(id) {
                        Some(old) => {
                            let fresh = matches!(old.value.content, SourceContent::Shredded { .. });
                            tx.add_source(record)?;
                            if fresh {
                                page_sources.push(*id);
                            }
                        }
                        None => {
                            tx.add_source(record)?;
                            tx.link(DERIVED_FROM, (*id).into(), doc_id.into());
                            page_sources.push(*id);
                        }
                    }
                }
                for rec in stale {
                    shred(&mut tx, rec, now)?;
                    report.shredded += 1;
                }
                if existing.document.is_some() {
                    report.documents_updated += 1;
                } else {
                    report.documents_created += 1;
                }
            }

            let next = match &page.next_cursor {
                Some(c) => Some(c.clone()),
                None => cursor.clone(),
            };
            if next != cursor {
                let mut props = Props::new();
                props.insert("connector".to_owned(), serde_json::json!(name));
                props.insert("cursor".to_owned(), serde_json::json!(next));
                tx.put_node(Node {
                    id: state_id(name),
                    ty: TypeName::new(STATE_TYPE),
                    props,
                    labels: LabelSet::from_labels([internal.clone()]),
                    scopes: BTreeSet::new(),
                })?;
            }
            if !tx.is_empty() {
                tx.commit_at(
                    Cause::Connector {
                        name: name.to_owned(),
                    },
                    &format!("sync {name}"),
                    page_sources.clone(),
                    now,
                )
                .await?;
            }
            report.new_sources.extend(page_sources);
            cursor = next;
            report.cursor = cursor.clone();
            if page.done || page.next_cursor.is_none() {
                report.done = true;
                break;
            }
        }
        Ok(report)
    }

    /// The stored cursor of `connector`, if any. `ctx` must be a system ctx.
    pub async fn cursor(
        &self,
        ctx: &TenantCtx,
        connector: &str,
    ) -> Result<Option<String>, ConnectorError> {
        let store = self.graph.system_store(ctx)?;
        let node = store
            .get_node(ctx, &Ref::main(), state_id(connector))
            .await?;
        Ok(node
            .and_then(|n| n.props.get("cursor").cloned())
            .and_then(|v| v.as_str().map(str::to_owned)))
    }
}

fn shred(
    tx: &mut ko_graph::Tx,
    rec: &Record<Source>,
    now: DateTime<Utc>,
) -> Result<(), GraphError> {
    let mut value = rec.value.clone();
    value.content = SourceContent::Shredded { at: now };
    tx.add_source(Record {
        value,
        labels: rec.labels.clone(),
        scopes: rec.scopes.clone(),
    })?;
    Ok(())
}

/// Reads the item's document and sources. Sources are read through the graph so that sealed
/// content is opened (`Inline` while its key lives, `Shredded` after), never seen as `Sealed`.
async fn load_existing(
    graph: &Graph,
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    doc: DocumentId,
) -> Result<Existing, ConnectorError> {
    let document = match store.get_node(ctx, at, doc.into()).await? {
        Some(n) => Some(Record::<Document>::from_node(&n)?),
        None => None,
    };
    let mut sources = BTreeMap::new();
    if document.is_some() {
        for edge in store
            .edges_to(ctx, at, doc.into(), Some(DERIVED_FROM))
            .await?
        {
            if let Some(n) = store.get_node(ctx, at, edge.from).await?
                && n.ty.as_str() == Source::TYPE
            {
                let id = Record::<Source>::from_node(&n)?.value.id;
                if let Some(rec) = graph.open_source(ctx, at, id).await? {
                    sources.insert(id, rec);
                }
            }
        }
    }
    Ok(Existing { document, sources })
}

async fn people_by_email(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
) -> Result<BTreeMap<String, ko_kernel::PersonId>, ConnectorError> {
    let mut out = BTreeMap::new();
    for node in store
        .nodes_by_type(ctx, at, &TypeName::new(Person::TYPE))
        .await?
    {
        let rec = Record::<Person>::from_node(&node)?;
        if let Some(email) = rec.value.email {
            out.entry(email.to_lowercase()).or_insert(rec.value.id);
        }
    }
    Ok(out)
}
