//! The upload vault: uploading, extracting, perceiving, attaching, sharing and erasing files.
//!
//! Every function takes the caller's `&TenantCtx`. Reads go through `Graph::view` as the
//! caller; writes that must not depend on the caller's own clearance are made by the system on
//! the caller's behalf, after this module has checked the caller's right to the act. Nobody
//! adds a label they are not cleared for (see `require_labels_held`).

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ko_graph::{ErasureMark, ErasureOrigin, Graph, GraphError, ROLE_ADMIN, View};
use ko_kernel::{
    ABOUT, ASSERTED_BY, Actor, BranchName, Cause, Claim, ClaimId, ClaimKind, ClaimObject,
    ClaimStatus, CommitId, DERIVED_FROM, Document, DocumentId, IN_SCOPE, Interview,
    InterviewStatus, KernelType, Label, LabelSet, LogOdds, Node, NodeId, PersonId, Record, ScopeId,
    ScopeKind, Source, SourceContent, SourceId, SourceKind, TenantCtx, TenantId, TypeName,
};
use ko_models::SpeechToText;
use ko_policy::{Action, Principal, Resource};
use ko_store::{Ref, StoreError};
use ko_vault::{Sealed, Vault};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::chunks::ChunkStore;
use crate::detect::{Detected, Kind, detect, media_kind};
use crate::entries::Revs;
use crate::error::FilesError;
use crate::item::{ATTACHED_TO, EVIDENCE_FOR, ITEM_TYPE, MediaMeta, Stored, tombstone};
use crate::media::MediaConfig;
use crate::parse::{self, Parsed, guarded};
use crate::types::*;
use crate::video::FrameDescriber;

const DEDUPE_SECRET: &str = "files:dedupe-key";
/// Failed transcription attempts after which the item is marked failed.
const MAX_TRANSCRIBE_ATTEMPTS: u32 = 3;
/// Writes are retried this many times when another commit lands first.
const RETRIES: usize = 4;

pub(crate) fn data_key(id: ItemId) -> String {
    format!("file:{id}")
}

fn blob_name(id: ItemId) -> String {
    format!("filedata:{id}")
}

pub(crate) fn uri_of(id: ItemId) -> String {
    format!("upload:{id}")
}

pub(crate) fn sys(ctx: &TenantCtx) -> TenantCtx {
    ctx.with_actor(Actor::System)
}

pub(crate) fn person_of(ctx: &TenantCtx) -> Result<PersonId, FilesError> {
    ctx.principal_person().ok_or(FilesError::NotAPerson)
}

pub(crate) fn is_admin(principal: &Principal) -> bool {
    principal.system || principal.roles.contains(ROLE_ADMIN)
}

pub(crate) async fn retry<T, F, Fut>(mut f: F) -> Result<T, FilesError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, FilesError>>,
{
    let mut attempt = 0;
    loop {
        match f().await {
            Err(FilesError::Graph(GraphError::Store(StoreError::HeadMoved { .. })))
                if attempt < RETRIES =>
            {
                attempt += 1;
            }
            other => return other,
        }
    }
}

/// Where a placement puts an item.
pub(crate) struct Plan {
    /// Scopes that exist now.
    pub(crate) ids: BTreeSet<ScopeId>,
    /// A team scope to create with the item's commit if it does not exist yet.
    pub(crate) ensure_team: Option<ko_kernel::TeamId>,
    /// Every scope kind, for the write check.
    pub(crate) kinds: Vec<ScopeKind>,
}

/// The upload vault over one tenant's graph.
#[derive(Clone)]
pub struct Files {
    pub(crate) graph: Graph,
    pub(crate) vault: Arc<Vault>,
    pub(crate) stt: Option<Arc<dyn SpeechToText>>,
    pub(crate) regulated: bool,
    /// Where videos live and how `ffmpeg` runs (spec 0214).
    pub(crate) media: MediaConfig,
    /// Sealed video chunks and key frames on the media volume.
    pub(crate) chunks: ChunkStore,
    /// Describes key frames, when a workspace turns that on.
    pub(crate) describer: Option<Arc<dyn FrameDescriber>>,
    pub(crate) limits: Limits,
    /// Most versions of a document kept readable (ADR 0021).
    pub(crate) max_versions: usize,
    /// Derived listing and content-search state (spec 0194), shared by clones.
    pub(crate) catalog: Arc<crate::search::Catalog>,
    /// Reads the free space of the data volume (spec 0216).
    pub(crate) free_space: crate::space::FreeSpaceProbe,
}

impl Files {
    /// `vault` must be the vault `graph` seals its sources in. Videos go under the media
    /// directory the environment names ([`MediaConfig::from_env`]); see [`Files::with_media`].
    pub fn new(graph: Graph, vault: Arc<Vault>) -> Self {
        let media = MediaConfig::default();
        Self {
            graph,
            vault,
            stt: None,
            regulated: false,
            chunks: ChunkStore::new(media.blobs()),
            media,
            describer: None,
            limits: Limits::default(),
            max_versions: crate::docs::DEFAULT_MAX_VERSIONS,
            catalog: Arc::new(crate::search::Catalog::new()),
            free_space: crate::space::statvfs_probe(),
        }
    }

    /// The tenant's speech-to-text provider, used to transcribe audio. `regulated` is the
    /// tenant's flag: a regulated tenant's audio is only sent to a provider that is
    /// self-hosted or covered by an agreement; otherwise the file is stored with no text.
    pub fn with_stt(mut self, stt: Arc<dyn SpeechToText>, regulated: bool) -> Self {
        self.stt = Some(stt);
        self.regulated = regulated;
        self
    }

    /// Replaces the default limits.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    // ---- reading -----------------------------------------------------------------------

    pub(crate) async fn read(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
    ) -> Result<(Stored, View), FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let stored = self.stored_in(&view, id).await?;
        Ok((stored, view))
    }

    pub(crate) async fn stored_in(&self, view: &View, id: ItemId) -> Result<Stored, FilesError> {
        let node = view
            .node(id.into())
            .await?
            .filter(|n| n.ty.as_str() == ITEM_TYPE)
            .ok_or(FilesError::UnknownItem(id))?;
        let stored = Stored::from_node(&node)?.ok_or(FilesError::UnknownItem(id))?;
        if !visible(view.principal(), &stored) {
            return Err(FilesError::UnknownItem(id));
        }
        Ok(stored)
    }

    /// One item the caller may read.
    pub async fn get(&self, ctx: &TenantCtx, id: ItemId) -> Result<Item, FilesError> {
        Ok(self.read(ctx, id).await?.0.item)
    }

    /// The items the caller may read, newest first.
    pub async fn list(
        &self,
        ctx: &TenantCtx,
        filter: &ItemFilter,
    ) -> Result<Vec<Item>, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let mut items = Vec::new();
        for node in view.nodes_of_type(&TypeName::new(ITEM_TYPE)).await? {
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            if !visible(view.principal(), &stored) {
                continue;
            }
            let i = stored.item;
            if filter.uploader.is_some_and(|u| u != i.uploader)
                || filter.placement.is_some_and(|p| p != i.placement.kind())
                || filter
                    .name_contains
                    .as_ref()
                    .is_some_and(|n| !i.title.to_lowercase().contains(&n.to_lowercase()))
                || filter
                    .mime_prefix
                    .as_ref()
                    .is_some_and(|p| !i.mime.starts_with(p.as_str()))
            {
                continue;
            }
            items.push(i);
        }
        items.sort_by(|a, b| b.uploaded_at.cmp(&a.uploaded_at).then(b.id.cmp(&a.id)));
        Ok(items)
    }

    /// The original bytes. The access check is made again here, on every call.
    pub async fn download(&self, ctx: &TenantCtx, id: ItemId) -> Result<Vec<u8>, FilesError> {
        let (stored, _) = self.read(ctx, id).await?;
        if stored.doc.is_some() {
            // A document written or edited in the app is its current text (ADR 0021).
            return self
                .current_doc_text(ctx.tenant(), &stored)
                .await?
                .map(String::into_bytes)
                .ok_or(FilesError::ContentGone);
        }
        if stored.chunked {
            // A video, whole: prefer `reader`, which reads only the range asked for.
            return self
                .load_chunked(ctx.tenant(), stored.item.id, stored.item.size)
                .await?
                .ok_or(FilesError::ContentGone);
        }
        self.load_bytes(ctx.tenant(), stored.item.id)
            .await?
            .ok_or(FilesError::ContentGone)
    }

    /// The start of each of `sources` that was cut from the text of a file the caller may read,
    /// with that file and its type (spec 0214: an answer's evidence offers to play a video
    /// from the time its cited source starts at). A source the caller may not read, an erased
    /// one, one that is not part of a file's text (a perception about a file is not) and one
    /// of a file the caller may not read get nothing, and nothing about them is returned: the
    /// source is read as the caller, and the file gets the check of [`Files::get`], once per
    /// file. At most `chars` characters of each text, in the order of `sources`, each source
    /// once. One view serves them all; the caller bounds how many sources it asks about.
    pub async fn quotes(
        &self,
        ctx: &TenantCtx,
        sources: &[SourceId],
        chars: usize,
    ) -> Result<Vec<SourceQuote>, FilesError> {
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let view = self.graph.view(ctx, &Ref::main()).await?;
        // Each file once: `None` when the caller may not read it.
        let mut items: std::collections::BTreeMap<ItemId, Option<Item>> = Default::default();
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for source in sources {
            if !seen.insert(*source) {
                continue;
            }
            // Read as the caller: a source they may not read is `None`, never an error.
            let Some(rec) = view.record::<Source>((*source).into()).await? else {
                continue;
            };
            let src = &rec.value;
            if src.kind != SourceKind::Upload {
                continue;
            }
            let SourceContent::Inline { text, .. } = &src.content else {
                continue;
            };
            let Some(uri) = src.uri.as_deref() else {
                continue;
            };
            let Some(id) = uri
                .strip_prefix("upload:")
                .and_then(|raw| raw.parse::<ItemId>().ok())
                .filter(|id| uri_of(*id) == uri)
            else {
                continue;
            };
            if let std::collections::btree_map::Entry::Vacant(slot) = items.entry(id) {
                slot.insert(match self.stored_in(&view, id).await {
                    Ok(stored) => Some(stored.item),
                    Err(FilesError::UnknownItem(_)) => None,
                    Err(e) => return Err(e),
                });
            }
            let Some(Some(item)) = items.get(&id) else {
                continue;
            };
            if !item.sources.contains(source) {
                continue;
            }
            out.push(SourceQuote {
                source: *source,
                item: id,
                mime: item.mime.clone(),
                text: text.trim_start().chars().take(chars).collect(),
            });
        }
        Ok(out)
    }

    /// The extracted text of an item the caller may read, parts joined by blank lines. `None`
    /// when it has none (not extracted yet, no text, failed or erased). The access check is
    /// made here; the sources are then opened as the system, because anyone who may read the
    /// item may read the text drawn from it.
    pub async fn text(&self, ctx: &TenantCtx, id: ItemId) -> Result<Option<String>, FilesError> {
        let (stored, _) = self.read(ctx, id).await?;
        if stored.doc.is_some() {
            // The exact text of the current version: chunks are trimmed and re-joined, which
            // would corrupt a table or a chart (ADR 0021).
            return self.current_doc_text(ctx.tenant(), &stored).await;
        }
        let system = sys(ctx);
        let mut parts = Vec::new();
        for source in &stored.item.sources {
            if let Some(rec) = self
                .graph
                .open_source(&system, &Ref::main(), *source)
                .await?
                && let SourceContent::Inline { text, .. } = &rec.value.content
            {
                parts.push(text.clone());
            }
        }
        Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
    }

    /// Sources of items that must not be turned into company claims (yet): personal items, items
    /// in a chat thread and shared entries (spec 0235). Crash repair leaves these alone. Needs a system ctx.
    pub async fn held_sources(&self, ctx: &TenantCtx) -> Result<BTreeSet<SourceId>, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        if !view.principal().system {
            return Err(FilesError::Graph(GraphError::NotSystem));
        }
        let mut held = BTreeSet::new();
        for node in view.nodes_of_type(&TypeName::new(ITEM_TYPE)).await? {
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            if !stored.item.is_ingested() {
                held.extend(stored.item.sources.iter().copied());
            }
            // Text of a superseded version waiting to be erased is never ingested.
            if let Some(doc) = &stored.doc {
                held.extend(doc.retired.iter().copied());
            }
        }
        Ok(held)
    }

    // ---- bytes -------------------------------------------------------------------------

    async fn store_bytes(
        &self,
        tenant: TenantId,
        id: ItemId,
        bytes: &[u8],
    ) -> Result<(), FilesError> {
        let sealed = self.vault.seal(tenant, &data_key(id), bytes).await?;
        let json =
            serde_json::to_string(&sealed).map_err(|e| FilesError::Corrupt(e.to_string()))?;
        self.vault.put_secret(tenant, &blob_name(id), &json).await?;
        Ok(())
    }

    pub(crate) async fn load_bytes(
        &self,
        tenant: TenantId,
        id: ItemId,
    ) -> Result<Option<Vec<u8>>, FilesError> {
        let Some(json) = self.vault.get_secret(tenant, &blob_name(id)).await? else {
            return Ok(None);
        };
        let sealed: Sealed = serde_json::from_str(&json)
            .map_err(|_| FilesError::Corrupt("stored bytes".to_owned()))?;
        Ok(self.vault.open(tenant, &data_key(id), &sealed).await?)
    }

    async fn drop_bytes(
        &self,
        tenant: TenantId,
        id: ItemId,
        now: DateTime<Utc>,
    ) -> Result<(), FilesError> {
        self.vault.shred_at(tenant, &data_key(id), now).await?;
        self.vault.delete_secret(tenant, &blob_name(id)).await?;
        // A video's chunks and key frames (unreadable already: their key is gone).
        self.chunks.remove(tenant, id).await?;
        Ok(())
    }

    /// Keyed hash of the bytes under a key only this tenant has (kept in the vault), so equal
    /// files can be found without the hash saying anything to another tenant.
    async fn content_hash(&self, tenant: TenantId, bytes: &[u8]) -> Result<String, FilesError> {
        let mut mac = self.dedupe_mac(tenant).await?;
        mac.update(bytes);
        Ok(hex::encode(mac.finalize().into_bytes()))
    }

    /// The keyed hash [`Files::content_hash`] uses, to feed in pieces (a video's chunks).
    pub(crate) async fn dedupe_mac(&self, tenant: TenantId) -> Result<Hmac<Sha256>, FilesError> {
        let key = match self.vault.get_secret(tenant, DEDUPE_SECRET).await? {
            Some(key) => key,
            None => {
                let key = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
                self.vault.put_secret(tenant, DEDUPE_SECRET, &key).await?;
                key
            }
        };
        <Hmac<Sha256> as Mac>::new_from_slice(key.as_bytes())
            .map_err(|_| FilesError::Corrupt("hash key".to_owned()))
    }

    // ---- placement ---------------------------------------------------------------------

    pub(crate) async fn plan(
        &self,
        view: &View,
        person: PersonId,
        placement: &Placement,
    ) -> Result<Plan, FilesError> {
        let principal = view.principal();
        let existing = |kind: ScopeKind| {
            view.scope_for(&kind)
                .map(|id| (BTreeSet::from([id]), vec![kind]))
                .ok_or(FilesError::BadPlacement)
        };
        let (ids, kinds, ensure_team) = match placement {
            Placement::Personal => {
                let (ids, kinds) = existing(ScopeKind::PersonPrivate(person))?;
                (ids, kinds, None)
            }
            Placement::Company => {
                let (ids, kinds) = existing(ScopeKind::Tenant)?;
                (ids, kinds, None)
            }
            Placement::Team(team) => {
                if !(principal.teams.contains(team) || is_admin(principal)) {
                    return Err(FilesError::BadPlacement);
                }
                if view.node((*team).into()).await?.is_none() {
                    return Err(FilesError::BadPlacement);
                }
                let kind = ScopeKind::Team(*team);
                match view.scope_for(&kind) {
                    Some(id) => (BTreeSet::from([id]), vec![kind], None),
                    None => (BTreeSet::new(), vec![kind], Some(*team)),
                }
            }
            Placement::Interview(interview) => {
                let rec = view
                    .record::<Interview>((*interview).into())
                    .await?
                    .ok_or(FilesError::BadPlacement)?;
                if rec.value.interviewee != person || rec.value.status != InterviewStatus::Active {
                    return Err(FilesError::BadPlacement);
                }
                let (ids, kinds) = existing(ScopeKind::Tenant)?;
                (ids, kinds, None)
            }
            Placement::Thread(thread) => {
                let node = view
                    .node((*thread).into())
                    .await?
                    .filter(|n| n.ty.as_str() == "Thread")
                    .ok_or(FilesError::BadPlacement)?;
                if thread_viewer(view, &node, person).await? {
                    return Err(FilesError::ReadOnly);
                }
                let ids = node.scopes.clone();
                if ids.is_empty() {
                    return Err(FilesError::BadPlacement);
                }
                let kinds = ids.iter().filter_map(|s| view.scope_kind(*s)).collect();
                (ids, kinds, None)
            }
        };
        Ok(Plan {
            ids,
            ensure_team,
            kinds,
        })
    }

    /// A person may only put on a file labels they are cleared for themselves. The clearance
    /// check on a read (`ko-policy`, checked before any Cedar rule) has no exception for the
    /// person who added the label, so a file with a label they lack would vanish from their
    /// own list and they could not even erase it. Refusing the label keeps that from
    /// happening; someone who is cleared (a lead, an admin) can add it.
    pub(crate) fn require_labels_held(
        &self,
        principal: &Principal,
        labels: &LabelSet,
    ) -> Result<(), FilesError> {
        for label in labels.iter() {
            let one = LabelSet::from_labels([label.clone()]);
            if !self.graph.authorizer().cleared_for(principal, &one) {
                return Err(FilesError::LabelNotHeld(label.as_str().to_owned()));
            }
        }
        Ok(())
    }

    /// The write check for a document in `plan`'s scopes, ignoring labels: a label only
    /// restricts, so it never needs clearance to add.
    pub(crate) fn check_write(&self, principal: &Principal, plan: &Plan) -> Result<(), FilesError> {
        let mut resource = Resource::of_type(Document::TYPE);
        for kind in &plan.kinds {
            resource = resource.with_scope(kind.clone());
        }
        self.graph
            .authorizer()
            .authorize(principal, Action::Write, &resource, ())?;
        Ok(())
    }

    // ---- upload ------------------------------------------------------------------------

    /// Stores a file: the bytes sealed in the vault, a `Document` and an item node in the
    /// graph. The text is read later by `extract` (the worker's `ExtractFile` job).
    ///
    /// The same bytes uploaded again into the same scope return the existing item.
    pub async fn upload(&self, ctx: &TenantCtx, up: Upload) -> Result<Uploaded, FilesError> {
        let person = person_of(ctx)?;
        if up.bytes.is_empty() {
            return Err(FilesError::Empty);
        }
        // A video may be larger than other files (the workspace's video cap); which it is is
        // known from its first bytes.
        let video = media_kind(
            up.declared_mime.as_deref(),
            &up.bytes[..up.bytes.len().min(64)],
        )
        .filter(|d| d.kind == Kind::Video);
        let limit = match &video {
            Some(_) => usize::try_from(self.video_cap(ctx).await?).unwrap_or(usize::MAX),
            None => self.limits.max_bytes,
        };
        if up.bytes.len() > limit {
            return Err(FilesError::TooLarge {
                size: up.bytes.len(),
                limit,
            });
        }
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let plan = self.plan(&view, person, &up.placement).await?;
        self.check_write(view.principal(), &plan)?;
        self.require_labels_held(view.principal(), &up.labels)?;

        let tenant = ctx.tenant();
        let hash = self.content_hash(tenant, &up.bytes).await?;
        if !plan.ids.is_empty()
            && plan.ensure_team.is_none()
            && let Some(existing) = self.find_duplicate(&view, &hash, &plan.ids).await?
        {
            return Ok(Uploaded {
                item: existing,
                duplicate: true,
            });
        }

        let (name, declared, bytes) = (up.name.clone(), up.declared_mime.clone(), up.bytes);
        let (detected, bytes) = if let Some(found) = video {
            (found, bytes)
        } else {
            let for_detect = bytes.clone();
            let found = guarded(self.limits.parse_timeout, move || {
                detect(&name, declared.as_deref(), &for_detect)
            })
            .await;
            (
                found.unwrap_or(Detected {
                    mime: "application/octet-stream".to_owned(),
                    kind: Kind::Opaque,
                }),
                bytes,
            )
        };

        let id = ItemId::new();
        let item = Item {
            id,
            document: DocumentId::new(),
            title: clean_name(&up.name),
            mime: detected.mime,
            size: bytes.len() as u64,
            uploader: person,
            placement: up.placement,
            labels: up.labels,
            extraction: Extraction::Pending,
            sources: Vec::new(),
            uploaded_at: up.now,
            entry: None,
        };
        let chunked = detected.kind == Kind::Video;
        if chunked {
            self.store_video(tenant, id, &bytes).await?;
        } else {
            self.store_bytes(tenant, id, &bytes).await?;
        }
        drop(bytes);
        let written =
            retry(|| self.write_upload(ctx, person, &item, &hash, &plan, up.now, chunked)).await;
        match written {
            Ok(item) => Ok(Uploaded {
                item,
                duplicate: false,
            }),
            Err(e) => {
                // Nothing in the graph points at the bytes: do not leave them behind.
                if let Err(cleanup) = self.drop_bytes(tenant, id, up.now).await {
                    tracing::warn!(error = %cleanup, "could not remove the bytes of a failed upload");
                }
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn write_upload(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        item: &Item,
        hash: &str,
        plan: &Plan,
        now: DateTime<Utc>,
        chunked: bool,
    ) -> Result<Item, FilesError> {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let mut tx = self
            .graph
            .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(person), &head)
            .await?;
        let mut scopes = plan.ids.clone();
        if let Some(team) = plan.ensure_team {
            scopes.insert(tx.ensure_scope(ScopeKind::Team(team), &format!("team:{team}"))?);
        }
        tx.put(Record {
            value: Document {
                id: item.document,
                title: item.title.clone(),
                uri: Some(uri_of(item.id)),
                connector: None,
                mime: Some(item.mime.clone()),
            },
            labels: item.labels.clone(),
            scopes: scopes.clone(),
        })?;
        let stored = Stored {
            item: item.clone(),
            hash: Some(hash.to_owned()),
            attempts: 0,
            scopes,
            doc: None,
            chunked,
            media: None,
            requeued: 0,
        };
        tx.put_node(stored.to_node()?)?;
        match item.placement {
            Placement::Thread(t) => {
                tx.link(ATTACHED_TO, item.id.into(), t.into());
            }
            Placement::Interview(i) => {
                tx.link(ATTACHED_TO, item.id.into(), i.into());
            }
            _ => {}
        }
        tx.commit_at(Cause::Human, "upload file", Vec::new(), now)
            .await?;
        Ok(stored.item)
    }

    pub(crate) async fn find_duplicate(
        &self,
        view: &View,
        hash: &str,
        scopes: &BTreeSet<ScopeId>,
    ) -> Result<Option<Item>, FilesError> {
        for node in view.nodes_of_type(&TypeName::new(ITEM_TYPE)).await? {
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            if stored.hash.as_deref() == Some(hash)
                && &stored.scopes == scopes
                && visible(view.principal(), &stored)
            {
                return Ok(Some(stored.item));
            }
        }
        Ok(None)
    }

    pub(crate) async fn head(&self, system: &TenantCtx) -> Result<CommitId, FilesError> {
        let store = self.graph.system_store(system)?;
        Ok(store.resolve(system, &Ref::main()).await?)
    }

    // ---- extraction --------------------------------------------------------------------

    /// Reads the file's text and writes it as sources. Needs a system ctx. Idempotent: an item
    /// that was already extracted (or failed, or has no text) is returned as it is. A parser
    /// failure or limit is recorded on the item as `Failed` and is not an error here; an
    /// error means the job should be retried (a transcription that may pass).
    ///
    /// The same as [`Files::prepare_extract`] then [`Files::record_extract`]; a caller that
    /// holds a lock for writes (the worker's lane) takes it only for the second.
    pub async fn extract(&self, ctx: &TenantCtx, item: ItemId) -> Result<Extracted, FilesError> {
        let prepared = self.prepare_extract(ctx, item).await?;
        self.record_extract(ctx, &prepared).await
    }

    /// The slow half of [`Files::extract`]: reads, parses or transcribes the file, and writes
    /// nothing to the graph (a video's key frames and its progress are written beside its
    /// chunks, sealed under the item's own key). Needs a system ctx. Spec 0216: the worker runs
    /// this without the tenant's lane.
    pub async fn prepare_extract(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
    ) -> Result<Prepared, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        if !view.principal().system {
            return Err(FilesError::Graph(GraphError::NotSystem));
        }
        let stored = self.stored_in(&view, item).await?;
        if stored.item.extraction != Extraction::Pending {
            return Ok(Prepared {
                item,
                read: None,
                as_it_is: Some(stored.item),
            });
        }
        let tenant = ctx.tenant();
        let read = if stored.item.mime.starts_with("video/") {
            // Read from the stored chunks through a file on disk, never whole in memory.
            self.read_media(ctx, &stored, false).await?
        } else if stored.item.mime.starts_with("audio/") && self.stt_refusal().is_none() {
            // Audio longer than one part is read in parts, as a video's sound is; shorter
            // audio (or audio `ffmpeg` cannot read) goes to speech-to-text whole, as before.
            self.read_media(ctx, &stored, true).await?
        } else {
            None
        };
        let read = match read {
            Some(read) => read,
            None => {
                let Some(bytes) = self.load_bytes(tenant, item).await? else {
                    return Err(FilesError::ContentGone);
                };
                crate::video::MediaRead {
                    outcome: self.read_text(&stored, bytes).await,
                    meta: None,
                    failures: None,
                }
            }
        };
        Ok(Prepared {
            item,
            read: Some(PreparedRead {
                outcome: read.outcome,
                meta: read.meta,
                attempts: read.failures.unwrap_or(stored.attempts + 1),
            }),
            as_it_is: None,
        })
    }

    /// The quick half of [`Files::extract`]: writes what [`Files::prepare_extract`] read, in
    /// one commit pinned at the head, after reading the item again at that head. An item that
    /// was erased (or already recorded) meanwhile gets nothing: `UnknownItem` for an erased
    /// one, `written: false` for one another job recorded. `Transcription` when the read should
    /// be tried again (its attempt is counted on the item first).
    pub async fn record_extract(
        &self,
        ctx: &TenantCtx,
        prepared: &Prepared,
    ) -> Result<Extracted, FilesError> {
        let item = prepared.item;
        let Some(read) = &prepared.read else {
            let Some(as_it_is) = &prepared.as_it_is else {
                return Err(FilesError::UnknownItem(item));
            };
            return Ok(Extracted {
                item: as_it_is.clone(),
                written: false,
            });
        };
        let media = read.meta.as_ref();
        let extracted = match &read.outcome {
            Outcome::Retry => {
                let attempts = read.attempts;
                if attempts >= MAX_TRANSCRIBE_ATTEMPTS {
                    let failed = Outcome::Failed("the transcription failed".to_owned());
                    retry(|| self.record(ctx, item, &failed, media)).await?
                } else {
                    let bump = Outcome::Attempt(attempts);
                    retry(|| self.record(ctx, item, &bump, None)).await?;
                    return Err(FilesError::Transcription);
                }
            }
            outcome => retry(|| self.record(ctx, item, outcome, media)).await?,
        };
        if extracted.written {
            // The result is in the graph: the progress of a read in parts is no longer needed.
            self.chunks
                .delete(ctx.tenant(), item, crate::chunks::Part::Progress)
                .await;
        }
        Ok(extracted)
    }

    // ---- items whose reading stopped (spec 0216) ----------------------------------------

    /// Items still `Pending` that were uploaded before `older_than`: their reading job may have
    /// been lost (a crash between the upload's commit and its job, a job given up on). The
    /// caller (the worker) leaves out those that still have a job. Needs a system ctx.
    pub async fn stuck_items(
        &self,
        ctx: &TenantCtx,
        older_than: DateTime<Utc>,
    ) -> Result<Vec<Stuck>, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        if !view.principal().system {
            return Err(FilesError::Graph(GraphError::NotSystem));
        }
        let mut out = Vec::new();
        for node in view.nodes_of_type(&TypeName::new(ITEM_TYPE)).await? {
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            if stored.item.extraction == Extraction::Pending && stored.item.uploaded_at < older_than
            {
                out.push(Stuck {
                    item: stored.item.id,
                    requeued: stored.requeued,
                });
            }
        }
        Ok(out)
    }

    /// Marks a `Pending` item `Failed` with `why` (plain words), so the Vault stops showing
    /// "Reading…". Whatever an earlier attempt kept of its progress goes. `Ok(false)` when the
    /// item is no longer pending or is gone. Needs a system ctx.
    pub async fn give_up(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        why: &str,
    ) -> Result<bool, FilesError> {
        let failed = Outcome::Failed(why.to_owned());
        match retry(|| self.record(ctx, item, &failed, None)).await {
            Ok(done) => {
                if done.written {
                    self.chunks
                        .delete(ctx.tenant(), item, crate::chunks::Part::Progress)
                        .await;
                }
                Ok(done.written)
            }
            Err(FilesError::UnknownItem(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Counts one more time the sweep queued the item's reading again; returns the new count.
    pub async fn note_requeued(&self, ctx: &TenantCtx, item: ItemId) -> Result<u32, FilesError> {
        retry(|| self.record(ctx, item, &Outcome::Requeued, None)).await?;
        let system = sys(ctx);
        let view = self.graph.view(&system, &Ref::main()).await?;
        Ok(self.stored_in(&view, item).await?.requeued)
    }

    /// Why audio is not sent to speech-to-text here, if it is not.
    pub(crate) fn stt_refusal(&self) -> Option<String> {
        let Some(stt) = &self.stt else {
            return Some(
                "the sound is not transcribed: no speech-to-text provider is set up for your company"
                    .to_owned(),
            );
        };
        let info = stt.info();
        if self.regulated && !(info.self_hosted || info.covered_by_agreement) {
            return Some(
                "the sound is not transcribed: the speech-to-text provider is not covered by your company's agreement"
                    .to_owned(),
            );
        }
        None
    }

    /// Detects, parses (or transcribes) and chunks.
    async fn read_text(&self, stored: &Stored, bytes: Vec<u8>) -> Outcome {
        let limits = self.limits.clone();
        let name = stored.item.title.clone();
        let sample = bytes.clone();
        let kind = if stored.item.mime.starts_with("audio/") {
            Kind::Audio
        } else {
            match guarded(limits.parse_timeout, move || {
                detect(&name, None, &sample).kind
            })
            .await
            {
                Ok(k) => k,
                Err(f) => return Outcome::Failed(f.0),
            }
        };
        if kind == Kind::Audio {
            return self.transcribe(stored, &bytes).await;
        }
        let l = limits.clone();
        let parsed = guarded(limits.parse_timeout, move || {
            parse::extract(kind, &bytes, &l)
        })
        .await;
        match parsed {
            Err(f) => Outcome::Failed(f.0),
            Ok(Err(f)) => Outcome::Failed(f.0),
            Ok(Ok(Parsed::NoText(why))) => Outcome::NoText(why),
            Ok(Ok(Parsed::Text(text))) => Outcome::Text {
                text,
                language: "und".to_owned(),
            },
        }
    }

    async fn transcribe(&self, stored: &Stored, bytes: &[u8]) -> Outcome {
        let Some(stt) = &self.stt else {
            return Outcome::NoText(
                "this is an audio file and no speech-to-text provider is set up for your company"
                    .to_owned(),
            );
        };
        let info = stt.info();
        if self.regulated && !(info.self_hosted || info.covered_by_agreement) {
            return Outcome::NoText(
                "audio is not transcribed: the speech-to-text provider is not covered by your company's agreement"
                    .to_owned(),
            );
        }
        match stt.transcribe(bytes, &stored.item.mime, None).await {
            Ok(t) => {
                let text = parse::tidy(&t.text);
                if text.len() > self.limits.max_text_bytes {
                    Outcome::Failed("the transcript is longer than the limit".to_owned())
                } else if text.is_empty() {
                    Outcome::NoText("nothing could be heard in the recording".to_owned())
                } else {
                    let language = if t.language.trim().is_empty() {
                        "und".to_owned()
                    } else {
                        t.language
                    };
                    Outcome::Text { text, language }
                }
            }
            Err(e) => match permanent_stt_failure(&e) {
                Some(why) => Outcome::Failed(why),
                None => Outcome::Retry,
            },
        }
    }

    /// Writes what extraction came to, in one commit. Reads the item again so two jobs never
    /// write twice.
    async fn record(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        outcome: &Outcome,
        media: Option<&MediaMeta>,
    ) -> Result<Extracted, FilesError> {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let view = self.graph.view(&system, &Ref::Commit(head.clone())).await?;
        let mut stored = self.stored_in(&view, id).await?;
        if stored.item.extraction != Extraction::Pending {
            return Ok(Extracted {
                item: stored.item,
                written: false,
            });
        }
        let mut tx = self
            .graph
            .tx_at(&system, &BranchName::main(), &head)
            .await?;
        let mut derived = Vec::new();
        if let Some(meta) = media {
            stored.media = Some(meta.clone());
        }
        match outcome {
            Outcome::Attempt(n) => stored.attempts = *n,
            Outcome::Requeued => stored.requeued = stored.requeued.saturating_add(1),
            Outcome::Retry => {}
            Outcome::NoText(why) => stored.item.extraction = Extraction::None { why: why.clone() },
            Outcome::Failed(why) => {
                stored.item.extraction = Extraction::Failed { why: why.clone() }
            }
            Outcome::Text { text, language } => {
                let parts = chunk(text, self.limits.chunk_chars);
                for (i, part) in parts.iter().enumerate() {
                    let source = source_id(id, i, part);
                    tx.add_source(Record {
                        value: Source {
                            id: source,
                            kind: SourceKind::Upload,
                            uri: Some(uri_of(id)),
                            content: SourceContent::Inline {
                                text: part.clone(),
                                language: language.clone(),
                            },
                            author: None,
                            captured_at: stored.item.uploaded_at,
                        },
                        labels: stored.item.labels.clone(),
                        scopes: stored.scopes.clone(),
                    })?;
                    tx.link(DERIVED_FROM, source.into(), stored.item.document.into());
                    derived.push(source);
                }
                stored.item.sources = derived.clone();
                stored.item.extraction = Extraction::Done {
                    chars: text.chars().count(),
                    parts: parts.len(),
                };
            }
        }
        tx.put_node(stored.to_node()?)?;
        tx.commit_at(
            Cause::System {
                job: "extract_file".to_owned(),
            },
            "extract file text",
            derived,
            stored.item.uploaded_at,
        )
        .await?;
        Ok(Extracted {
            item: stored.item,
            written: !matches!(
                outcome,
                Outcome::Attempt(_) | Outcome::Retry | Outcome::Requeued
            ),
        })
    }

    // ---- perceptions -------------------------------------------------------------------

    /// Adds the caller's view of an item ("this price list is out of date"). Stored as a
    /// perception claim about the item's document, attributed to the author, in the scope the
    /// author chooses (default: the item's own).
    pub async fn perceive(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        text: &str,
        scope: PerceptionScope,
        now: DateTime<Utc>,
    ) -> Result<ClaimId, FilesError> {
        let person = person_of(ctx)?;
        let text = text.trim();
        if text.is_empty() {
            return Err(FilesError::EmptyPerception);
        }
        let (stored, view) = self.read(ctx, item).await?;
        let principal = view.principal();
        let mut ensure_team = None;
        let scopes: BTreeSet<ScopeId> = match scope {
            PerceptionScope::Item => stored.scopes.clone(),
            PerceptionScope::Personal => {
                let kind = ScopeKind::PersonPrivate(person);
                BTreeSet::from([view.scope_for(&kind).ok_or(FilesError::BadPlacement)?])
            }
            PerceptionScope::Company => BTreeSet::from([view
                .scope_for(&ScopeKind::Tenant)
                .ok_or(FilesError::BadPlacement)?]),
            PerceptionScope::Team(team) => {
                if !(principal.teams.contains(&team) || is_admin(principal)) {
                    return Err(FilesError::BadPlacement);
                }
                let kind = ScopeKind::Team(team);
                match view.scope_for(&kind) {
                    Some(id) => BTreeSet::from([id]),
                    None => {
                        ensure_team = Some(team);
                        BTreeSet::new()
                    }
                }
            }
        };
        let confidential = stored
            .item
            .labels
            .contains(&Label::new(ko_graph::LABEL_CONFIDENTIAL)?);
        let id = ClaimId::new();
        retry(|| async {
            let mut tx = self.graph.tx(ctx, &BranchName::main()).await?;
            let mut scopes = scopes.clone();
            if let Some(team) = ensure_team {
                scopes.insert(tx.ensure_scope(ScopeKind::Team(team), &format!("team:{team}"))?);
            }
            let source = SourceId::new();
            tx.add_source(Record {
                value: Source {
                    id: source,
                    kind: SourceKind::Other("perception".to_owned()),
                    uri: Some(uri_of(item)),
                    content: SourceContent::Inline {
                        text: text.to_owned(),
                        language: "und".to_owned(),
                    },
                    author: Some(person),
                    captured_at: now,
                },
                labels: stored.item.labels.clone(),
                scopes: scopes.clone(),
            })?;
            let scope_list: Vec<ScopeId> = scopes.iter().copied().collect();
            tx.assert_claim(
                Claim {
                    id,
                    subject: stored.item.document.into(),
                    predicate: "perceived_as".to_owned(),
                    object: ClaimObject::Value(json!(text)),
                    statement: text.to_owned(),
                    kind: ClaimKind::Perception,
                    status: ClaimStatus::Active,
                    belief: LogOdds::ZERO,
                    confidential,
                    asserted_at: now,
                },
                &[source],
                Some(person),
                &scope_list,
            )?;
            tx.commit_at(Cause::Human, "perceive file", vec![source], now)
                .await?;
            Ok(())
        })
        .await?;
        Ok(id)
    }

    /// The perceptions about an item that the caller may read, oldest first.
    pub async fn perceptions(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
    ) -> Result<Vec<Perception>, FilesError> {
        let (stored, view) = self.read(ctx, item).await?;
        let mut out = Vec::new();
        for (_, node) in view.inn(stored.item.document.into(), Some(ABOUT)).await? {
            if node.ty.as_str() != Claim::TYPE {
                continue;
            }
            let claim = Record::<Claim>::from_node(&node)?.value;
            if claim.kind != ClaimKind::Perception || claim.status != ClaimStatus::Active {
                continue;
            }
            let author = view
                .out(claim.id.into(), Some(ASSERTED_BY))
                .await?
                .first()
                .map(|(_, n)| PersonId::from(n.id));
            out.push(Perception {
                claim: claim.id,
                author,
                text: claim.statement,
                at: claim.asserted_at,
            });
        }
        out.sort_by(|a, b| a.at.cmp(&b.at).then(a.claim.cmp(&b.claim)));
        Ok(out)
    }

    // ---- attachments -------------------------------------------------------------------

    /// What a caller must be to attach to `target`, and the target's node and claim sides.
    async fn target_node(
        &self,
        view: &View,
        person: PersonId,
        target: &Target,
    ) -> Result<(NodeId, Vec<NodeId>), FilesError> {
        match target {
            Target::Interview(id) => {
                let rec = view
                    .record::<Interview>((*id).into())
                    .await?
                    .ok_or(FilesError::BadTarget)?;
                if rec.value.interviewee != person {
                    return Err(FilesError::BadTarget);
                }
                Ok(((*id).into(), Vec::new()))
            }
            Target::Thread(id) => {
                let node = view
                    .node((*id).into())
                    .await?
                    .filter(|n| n.ty.as_str() == "Thread")
                    .ok_or(FilesError::BadTarget)?;
                if thread_viewer(view, &node, person).await? {
                    return Err(FilesError::ReadOnly);
                }
                Ok(((*id).into(), Vec::new()))
            }
            Target::Turn(id) => {
                let node = view
                    .node((*id).into())
                    .await?
                    .filter(|n| n.ty.as_str() == "Turn")
                    .ok_or(FilesError::BadTarget)?;
                if node.props.get("asker") != serde_json::to_value(person).ok().as_ref() {
                    return Err(FilesError::BadTarget);
                }
                Ok(((*id).into(), Vec::new()))
            }
            Target::Conflict { conflict, side } => {
                let rec = view
                    .record::<ko_kernel::Conflict>((*conflict).into())
                    .await?
                    .ok_or(FilesError::BadTarget)?;
                let sides: Vec<NodeId> = match side {
                    Some(c) => {
                        if !rec.value.claims.contains(c) || view.node((*c).into()).await?.is_none()
                        {
                            return Err(FilesError::BadTarget);
                        }
                        vec![(*c).into()]
                    }
                    None => Vec::new(),
                };
                Ok(((*conflict).into(), sides))
            }
        }
    }

    /// Attaches an item the caller can read to an interview (the interviewee's own), a chat
    /// thread or turn (the asker's own), or a conflict as evidence, optionally for one side.
    /// Attaching changes nobody's access: the item keeps its own labels and scopes.
    /// Idempotent.
    pub async fn attach(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        target: Target,
    ) -> Result<(), FilesError> {
        let person = person_of(ctx)?;
        let (_, view) = self.read(ctx, item).await?;
        let (node, sides) = self.target_node(&view, person, &target).await?;
        let system = sys(ctx);
        let store = self.graph.system_store(&system)?;
        let existing = store
            .edges_from(&system, &Ref::main(), item.into(), Some(ATTACHED_TO))
            .await?
            .iter()
            .any(|e| e.to == node);
        let side_missing = {
            let mut missing = false;
            for side in &sides {
                let has = store
                    .edges_from(&system, &Ref::main(), item.into(), Some(EVIDENCE_FOR))
                    .await?
                    .iter()
                    .any(|e| e.to == *side);
                missing |= !has;
            }
            missing
        };
        if existing && !side_missing {
            return Ok(());
        }
        retry(|| async {
            let mut tx = self
                .graph
                .tx_on_behalf(&system, &BranchName::main(), Actor::Person(person))
                .await?;
            if !existing {
                tx.link(ATTACHED_TO, item.into(), node);
            }
            for side in &sides {
                tx.link(EVIDENCE_FOR, item.into(), *side);
            }
            tx.commit_at(Cause::Human, "attach file", Vec::new(), Utc::now())
                .await?;
            Ok(())
        })
        .await
    }

    /// Removes an attachment. Idempotent.
    pub async fn detach(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        target: Target,
    ) -> Result<(), FilesError> {
        let person = person_of(ctx)?;
        let (_, view) = self.read(ctx, item).await?;
        let (node, sides) = self.target_node(&view, person, &target).await?;
        let system = sys(ctx);
        let store = self.graph.system_store(&system)?;
        let at = Ref::main();
        let mut edges = Vec::new();
        match &target {
            // One side's evidence goes; the attachment to the conflict stays.
            Target::Conflict { side: Some(_), .. } => {
                for e in store
                    .edges_from(&system, &at, item.into(), Some(EVIDENCE_FOR))
                    .await?
                {
                    if sides.contains(&e.to) {
                        edges.push(e.id);
                    }
                }
            }
            _ => {
                for e in store
                    .edges_from(&system, &at, item.into(), Some(ATTACHED_TO))
                    .await?
                {
                    if e.to == node {
                        edges.push(e.id);
                    }
                }
                // Evidence links go with the attachment to a conflict.
                if let Target::Conflict { conflict, .. } = &target {
                    let claims: BTreeSet<NodeId> = view
                        .record::<ko_kernel::Conflict>((*conflict).into())
                        .await?
                        .map(|c| c.value.claims.iter().map(|c| NodeId::from(*c)).collect())
                        .unwrap_or_default();
                    for e in store
                        .edges_from(&system, &at, item.into(), Some(EVIDENCE_FOR))
                        .await?
                    {
                        if claims.contains(&e.to) {
                            edges.push(e.id);
                        }
                    }
                }
            }
        }
        if edges.is_empty() {
            return Ok(());
        }
        retry(|| async {
            let mut tx = self
                .graph
                .tx_on_behalf(&system, &BranchName::main(), Actor::Person(person))
                .await?;
            for id in &edges {
                tx.unlink(*id);
            }
            tx.commit_at(Cause::Human, "detach file", Vec::new(), Utc::now())
                .await?;
            Ok(())
        })
        .await
    }

    /// The items attached to `target` that the caller may read, and how many more are
    /// attached that they may not. For a conflict side, only the evidence for that claim.
    pub async fn attachments(
        &self,
        ctx: &TenantCtx,
        target: Target,
    ) -> Result<Attachments, FilesError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let node: NodeId = match &target {
            Target::Interview(id) => (*id).into(),
            Target::Thread(id) => (*id).into(),
            Target::Turn(id) => (*id).into(),
            Target::Conflict { conflict, .. } => (*conflict).into(),
        };
        // The target itself must be readable: an unreadable target is "not found".
        if view.node(node).await?.is_none() {
            return Err(FilesError::BadTarget);
        }
        let system = sys(ctx);
        let store = self.graph.system_store(&system)?;
        let at = Ref::main();
        let side: Option<NodeId> = match &target {
            Target::Conflict { side: Some(c), .. } => Some((*c).into()),
            _ => None,
        };
        let mut seen = BTreeSet::new();
        let mut out = Attachments::default();
        for e in store
            .edges_to(&system, &at, node, Some(ATTACHED_TO))
            .await?
        {
            if !seen.insert(e.from) {
                continue;
            }
            if let Some(side) = side
                && !store
                    .edges_from(&system, &at, e.from, Some(EVIDENCE_FOR))
                    .await?
                    .iter()
                    .any(|x| x.to == side)
            {
                continue;
            }
            let Some(raw) = store.get_node(&system, &at, e.from).await? else {
                continue;
            };
            if raw.ty.as_str() != ITEM_TYPE || Stored::from_node(&raw)?.is_none() {
                continue;
            }
            let readable = match view.node(e.from).await? {
                Some(n) => Stored::from_node(&n)?.filter(|s| visible(view.principal(), s)),
                None => None,
            };
            match readable {
                Some(stored) => out.items.push(stored.item),
                None => out.hidden += 1,
            }
        }
        out.items
            .sort_by(|a, b| a.uploaded_at.cmp(&b.uploaded_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    // ---- sharing and labels ------------------------------------------------------------

    /// Widens who sees an item: personal or thread item to a team or the company, a team's
    /// item to the company. Never narrows, and never changes anything else. Only the uploader
    /// (or an admin who can read the item) may share. Returns the item and the commit; the
    /// caller queues ingest of the item's sources when the new placement is ingested.
    pub async fn share(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        to: Placement,
    ) -> Result<Changed, FilesError> {
        let person = person_of(ctx)?;
        let (stored, view) = self.read(ctx, item).await?;
        if stored.item.uploader != person && !is_admin(view.principal()) {
            return Err(FilesError::NotUploader);
        }
        let from = stored.item.placement;
        let rank = |p: &Placement| match p {
            Placement::Personal | Placement::Thread(_) => 0,
            Placement::Team(_) => 1,
            Placement::Company | Placement::Interview(_) => 2,
        };
        match to {
            Placement::Team(_) | Placement::Company => {}
            _ => {
                return Err(FilesError::NotWider(
                    "only a team or the company can be shared with",
                ));
            }
        }
        if rank(&to) <= rank(&from) {
            return Err(FilesError::NotWider(
                "the file is already visible to that audience or wider",
            ));
        }
        let uploader = stored.item.uploader;
        let plan = self.plan(&view, uploader, &to).await?;
        self.check_write(view.principal(), &plan)?;
        let labels = stored.item.labels.clone();
        let commit =
            retry(|| self.rewrite(ctx, person, item, Some((&plan, to)), &labels, "share file"))
                .await?;
        let item = self.get_system(ctx, item).await?;
        Ok(Changed { item, commit })
    }

    /// Replaces the item's sensitivity labels. Only the uploader (or an admin) may, and adding
    /// or removing a label needs clearance for it ([`FilesError::LabelNotHeld`] for an added
    /// one, [`FilesError::NotCleared`] for a removed one). Sources, the document and the claims drawn
    /// from the item follow. `commit` is `None` when nothing changed.
    pub async fn relabel(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        labels: LabelSet,
    ) -> Result<Changed, FilesError> {
        let person = person_of(ctx)?;
        let (stored, view) = self.read(ctx, item).await?;
        if stored.item.uploader != person && !is_admin(view.principal()) {
            return Err(FilesError::NotUploader);
        }
        // A label would hide the entry from some readers without the change list saying so.
        if stored.item.entry.is_some() && labels != stored.item.labels {
            return Err(FilesError::EntryLabels);
        }
        if labels == stored.item.labels {
            return Ok(Changed {
                item: stored.item,
                commit: None,
            });
        }
        let added: Vec<Label> = labels
            .iter()
            .filter(|l| !stored.item.labels.contains(l))
            .cloned()
            .collect();
        self.require_labels_held(view.principal(), &LabelSet::from_labels(added))?;
        for removed in stored.item.labels.iter().filter(|l| !labels.contains(l)) {
            let one = LabelSet::from_labels([removed.clone()]);
            if !self.graph.authorizer().cleared_for(view.principal(), &one) {
                return Err(FilesError::NotCleared(removed.as_str().to_owned()));
            }
        }
        let commit =
            retry(|| self.rewrite(ctx, person, item, None, &labels, "relabel file")).await?;
        let item = self.get_system(ctx, item).await?;
        Ok(Changed { item, commit })
    }

    pub(crate) async fn get_system(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
    ) -> Result<Item, FilesError> {
        let system = sys(ctx);
        let view = self.graph.view(&system, &Ref::main()).await?;
        Ok(self.stored_in(&view, item).await?.item)
    }

    /// One commit that gives the item, its document, its sources and the claims drawn from
    /// them new labels and (optionally) new scopes and placement.
    async fn rewrite(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        id: ItemId,
        to: Option<(&Plan, Placement)>,
        labels: &LabelSet,
        message: &str,
    ) -> Result<Option<CommitId>, FilesError> {
        let system = sys(ctx);
        let head = self.head(&system).await?;
        let at = Ref::Commit(head.clone());
        let store = self.graph.system_store(&system)?;
        let view = self.graph.view(&system, &at).await?;
        let mut stored = self.stored_in(&view, id).await?;
        let mut tx = self
            .graph
            .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(person), &head)
            .await?;
        let mut scopes = stored.scopes.clone();
        if let Some((plan, placement)) = to {
            scopes = plan.ids.clone();
            if let Some(team) = plan.ensure_team {
                scopes.insert(tx.ensure_scope(ScopeKind::Team(team), &format!("team:{team}"))?);
            }
            stored.item.placement = placement;
        }
        stored.item.labels = labels.clone();
        stored.scopes = scopes.clone();
        tx.put_node(stored.to_node()?)?;

        // The document.
        if let Some(mut doc) = store
            .get_node(&system, &at, stored.item.document.into())
            .await?
        {
            doc.labels = labels.clone();
            doc.scopes = scopes.clone();
            tx.put_node(doc)?;
        }

        // The sources (opened so they are sealed again under the same keys).
        let own: BTreeSet<SourceId> = stored.item.sources.iter().copied().collect();
        for source in &stored.item.sources {
            let Some(mut rec) = self.graph.open_source(&system, &at, *source).await? else {
                continue;
            };
            if matches!(rec.value.content, SourceContent::Shredded { .. }) {
                continue;
            }
            rec.labels = labels.clone();
            rec.scopes = scopes.clone();
            tx.add_source(rec)?;
        }

        // The claims drawn from them: labels and scopes are the union over their sources.
        let mut claims: BTreeSet<NodeId> = BTreeSet::new();
        for source in &own {
            for e in store
                .edges_to(&system, &at, (*source).into(), Some(DERIVED_FROM))
                .await?
            {
                claims.insert(e.from);
            }
        }
        let confidential = Label::new(ko_graph::LABEL_CONFIDENTIAL)?;
        for claim_id in claims {
            let Some(mut node) = store.get_node(&system, &at, claim_id).await? else {
                continue;
            };
            if node.ty.as_str() != Claim::TYPE {
                continue;
            }
            let mut claim_labels = LabelSet::empty();
            let mut claim_scopes: BTreeSet<ScopeId> = BTreeSet::new();
            for e in store
                .edges_from(&system, &at, claim_id, Some(DERIVED_FROM))
                .await?
            {
                let source = SourceId::from(e.to);
                if own.contains(&source) {
                    claim_labels = claim_labels.union(labels);
                    claim_scopes.extend(scopes.iter().copied());
                } else if let Some(n) = store.get_node(&system, &at, e.to).await? {
                    claim_labels = claim_labels.union(&n.labels);
                    claim_scopes.extend(n.scopes.iter().copied());
                }
            }
            let rec = Record::<Claim>::from_node(&node)?;
            if rec.value.confidential {
                claim_labels.insert(confidential.clone());
            }
            let old_scopes = node.scopes.clone();
            node.labels = claim_labels;
            node.scopes = claim_scopes.clone();
            tx.put_node(node)?;
            for e in store
                .edges_from(&system, &at, claim_id, Some(IN_SCOPE))
                .await?
            {
                if !claim_scopes.contains(&ScopeId::from(e.to)) {
                    tx.unlink(e.id);
                }
            }
            for s in claim_scopes.difference(&old_scopes) {
                tx.link(IN_SCOPE, claim_id, (*s).into());
            }
        }
        let commit = tx
            .commit_at(Cause::Human, message, Vec::new(), Utc::now())
            .await?;
        Ok(Some(commit.id))
    }

    // ---- erasure -----------------------------------------------------------------------

    /// Erases an item: shreds the bytes, erases every source (retracting the claims left
    /// without one), retracts the perceptions about it and leaves a bare tombstone. Allowed
    /// for the uploader and for whoever holds `Action::Erase` for the item's labels.
    pub async fn erase(
        &self,
        ctx: &TenantCtx,
        item: ItemId,
        now: DateTime<Utc>,
    ) -> Result<Erased, FilesError> {
        let person = person_of(ctx)?;
        let (stored, view) = self.read(ctx, item).await?;
        if stored.item.uploader != person {
            let resource = Resource::of_type(ITEM_TYPE).with_labels(stored.item.labels.clone());
            self.graph
                .authorizer()
                .authorize(view.principal(), Action::Erase, &resource, ())?;
        }
        let system = sys(ctx);
        let tenant = ctx.tenant();
        let mut erased = Erased::default();

        // The bytes first: if anything below fails, a retry finds them gone already.
        self.drop_bytes(tenant, item, now).await?;

        // Perceptions about the item: their own sources go, which retracts the claims.
        let store = self.graph.system_store(&system)?;
        let at = Ref::main();
        let mut doomed: Vec<SourceId> = Vec::new();
        for e in store
            .edges_to(&system, &at, stored.item.document.into(), Some(ABOUT))
            .await?
        {
            // Only perceptions: other claims about the document keep their own sources.
            let Some(claim_node) = store.get_node(&system, &at, e.from).await? else {
                continue;
            };
            if claim_node.ty.as_str() != Claim::TYPE
                || Record::<Claim>::from_node(&claim_node)?.value.kind != ClaimKind::Perception
            {
                continue;
            }
            for d in store
                .edges_from(&system, &at, e.from, Some(DERIVED_FROM))
                .await?
            {
                if let Some(n) = store.get_node(&system, &at, d.to).await?
                    && n.ty.as_str() == Source::TYPE
                {
                    doomed.push(SourceId::from(d.to));
                }
            }
        }
        doomed.extend(stored.item.sources.iter().copied());
        // Every version of a document: the secrets with their exact text, and the sources of
        // versions that were superseded but not yet erased (ADR 0021).
        if let Some(doc) = &stored.doc {
            doomed.extend(doc.retired.iter().copied());
            self.drop_versions(tenant, item, doc.versions.iter().map(|v| v.rev.as_str()))
                .await?;
        }
        for source in doomed {
            let e = self
                .graph
                .erase_source_for(&system, source, now, ErasureOrigin::File(item.into()))
                .await?;
            if !e.already_erased {
                erased.sources_erased += 1;
            }
            erased.retracted_claims.extend(e.retracted_claims);
            erased.commits.extend(e.commit);
        }

        let commit = retry(|| async {
            let head = self.head(&system).await?;
            let at = Ref::Commit(head.clone());
            let mut tx = self
                .graph
                .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(person), &head)
                .await?;
            if let Some(node) = store.get_node(&system, &at, item.into()).await? {
                // An erased entry is a change its readers must hear of (spec 0235).
                let rev = if stored.item.entry.is_some() {
                    let mut revs = Revs::at(&self.graph.view(&system, &at).await?).await?;
                    let rev = revs.next();
                    revs.store(&mut tx)?;
                    Some(rev)
                } else {
                    None
                };
                tx.put_node(tombstone(&node, now, rev))?;
            }
            if let Some(mut doc) = store
                .get_node(&system, &at, stored.item.document.into())
                .await?
            {
                let mut rec = Record::<Document>::from_node(&doc)?;
                rec.value.title = "(erased file)".to_owned();
                rec.value.uri = None;
                rec.value.mime = None;
                doc = rec.to_node()?;
                tx.put_node(doc)?;
            }
            for ty in [ATTACHED_TO, EVIDENCE_FOR] {
                for e in store
                    .edges_from(&system, &at, item.into(), Some(ty))
                    .await?
                {
                    tx.unlink(e.id);
                }
            }
            // The commit's typed marker: the purge rewrites every older stored version of the
            // item and its document (the name, type, hash, uri) to the blank form written here.
            tx.put_node(
                ErasureMark::file(item.into(), vec![item.into(), stored.item.document.into()])
                    .to_node()?,
            )?;
            Ok(tx
                .commit_at(Cause::Human, "erase file", Vec::new(), now)
                .await?
                .id)
        })
        .await?;
        erased.commits.push(commit);
        // This process's catalog and content index forget the item now, not at the next search.
        self.catalog.erased(tenant, item).await;
        Ok(erased)
    }
}

/// The result of `share` and `relabel`.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub item: Item,
    /// The commit on `main` that made the change (`None` when nothing changed). The caller
    /// settles beliefs and packs for it.
    pub commit: Option<CommitId>,
}

/// How many times the stuck-item sweep queues an item's reading again before it gives up on it
/// (spec 0216).
pub const MAX_REQUEUES: u32 = 2;

/// An item whose reading seems to have stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stuck {
    pub item: ItemId,
    /// Times it was queued again already.
    pub requeued: u32,
}

/// A speech-to-text error that trying again cannot fix, as a plain reason: audio that cannot be
/// read (415, 422), too long to decode at once (413) or that took past the time limit (504).
/// Anything else (the provider is down, busy) may pass.
pub(crate) fn permanent_stt_failure(e: &ko_models::ModelError) -> Option<String> {
    match e {
        ko_models::ModelError::Status { status: 415, .. } => {
            Some("this kind of recording cannot be read on this server".to_owned())
        }
        ko_models::ModelError::Status { status: 422, .. } => {
            Some("the sound of the recording could not be read".to_owned())
        }
        ko_models::ModelError::Status { status: 413, .. } => {
            Some("the recording is too long to transcribe in one go".to_owned())
        }
        ko_models::ModelError::Status { status: 504, .. } => {
            Some("transcribing the recording took longer than the time limit".to_owned())
        }
        _ => None,
    }
}

/// What [`Files::prepare_extract`] read, for [`Files::record_extract`]. Holds the text in
/// memory until it is recorded; nothing of it is logged.
pub struct Prepared {
    item: ItemId,
    read: Option<PreparedRead>,
    /// The item as it was when it needed no reading (already extracted).
    as_it_is: Option<Item>,
}

struct PreparedRead {
    outcome: Outcome,
    meta: Option<MediaMeta>,
    /// The item's failed attempts once this one is counted (used when the outcome is a retry).
    attempts: u32,
}

impl Prepared {
    pub fn item(&self) -> ItemId {
        self.item
    }

    /// Whether [`Files::record_extract`] has anything to write.
    pub fn needs_record(&self) -> bool {
        self.read.is_some()
    }
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prepared")
            .field("item", &self.item)
            .field("needs_record", &self.needs_record())
            .finish()
    }
}

pub(crate) enum Outcome {
    Text {
        text: String,
        language: String,
    },
    NoText(String),
    Failed(String),
    /// A transcription failed and may pass: count the attempt and retry the job.
    Retry,
    /// Record the number of failed attempts (the item stays pending).
    Attempt(u32),
    /// The stuck-item sweep queued the reading again: counted (the item stays pending).
    Requeued,
}

/// Whether a person may see an item: a team's item is for the team and admins (and the
/// uploader); the rest is decided by scopes and labels in the view.
pub(crate) fn visible(principal: &Principal, stored: &Stored) -> bool {
    match stored.item.placement {
        Placement::Team(team) => {
            principal.system
                || principal.teams.contains(&team)
                || principal.roles.contains(ROLE_ADMIN)
                || principal.person == Some(stored.item.uploader)
        }
        _ => true,
    }
}

/// Whether `person` only views the thread `node`: listed among its viewers, or, for a side
/// chat (spec 0231, which keeps no people of its own), among its parent's viewers.
async fn thread_viewer(view: &View, node: &Node, person: PersonId) -> Result<bool, FilesError> {
    if prop_has_person(node, "viewers", person) {
        return Ok(true);
    }
    let Some(origin) = node.props.get("origin").filter(|o| !o.is_null()) else {
        return Ok(false);
    };
    if origin.get("kind").and_then(Value::as_str) != Some("side") {
        return Ok(false);
    }
    let parent = origin
        .get("parent")
        .cloned()
        .and_then(|p| serde_json::from_value::<NodeId>(p).ok());
    let Some(parent) = parent else {
        return Ok(true);
    };
    match view.node(parent).await? {
        Some(p) => Ok(prop_has_person(&p, "viewers", person)),
        None => Ok(true),
    }
}

fn prop_has_person(node: &Node, key: &str, person: PersonId) -> bool {
    let needle = serde_json::to_value(person).unwrap_or(Value::Null);
    node.props
        .get(key)
        .and_then(Value::as_array)
        .is_some_and(|a| a.contains(&needle))
}

/// A file name for display: no path, no control characters, at most 200 characters.
pub(crate) fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(200).collect();
    let cleaned = cleaned.trim().to_owned();
    if cleaned.is_empty() {
        "untitled".to_owned()
    } else {
        cleaned
    }
}

fn source_id(item: ItemId, index: usize, text: &str) -> SourceId {
    let digest = hex::encode(Sha256::digest(text.as_bytes()));
    SourceId::from_uuid(Uuid::new_v5(
        &NodeId::from(item).as_uuid(),
        format!("{index}:{digest}").as_bytes(),
    ))
}

/// Splits text into pieces of at most `max` characters, at paragraph breaks where it can and
/// at whitespace otherwise. Only whitespace is lost.
pub(crate) fn chunk(text: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, out: &mut Vec<String>| {
        let t = current.trim();
        if !t.is_empty() {
            out.push(t.to_owned());
        }
        current.clear();
    };
    for para in text.split("\n\n") {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        let len = para.chars().count();
        if current.chars().count() + len + 2 > max {
            flush(&mut current, &mut out);
        }
        if len <= max {
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(para);
            continue;
        }
        // A paragraph longer than a source: cut it at whitespace.
        let mut rest = para;
        while rest.chars().count() > max {
            let cut_at = rest
                .char_indices()
                .nth(max)
                .map(|(i, _)| i)
                .unwrap_or(rest.len());
            let cut = rest[..cut_at]
                .rfind(char::is_whitespace)
                .filter(|i| *i > cut_at / 4)
                .unwrap_or(cut_at);
            out.push(rest[..cut].trim().to_owned());
            rest = rest[cut..].trim_start();
        }
        current.push_str(rest);
    }
    flush(&mut current, &mut out);
    out.retain(|p| !p.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_respect_the_limit_and_lose_only_whitespace() {
        let text = format!("{}\n\n{}\n\nshort", "a ".repeat(30), "b".repeat(25));
        let parts = chunk(&text, 40);
        assert!(parts.iter().all(|p| p.chars().count() <= 40), "{parts:?}");
        let joined: String = parts.join(" ").split_whitespace().collect();
        let original: String = text.split_whitespace().collect();
        assert_eq!(joined, original);
    }

    #[test]
    fn names_lose_paths_and_control_characters() {
        assert_eq!(clean_name("..\\..\\evil/../a\nb.pdf"), "ab.pdf");
        assert_eq!(clean_name("   "), "untitled");
    }

    #[test]
    fn source_ids_are_stable_per_item_position_and_text() {
        let item = ItemId::new();
        assert_eq!(source_id(item, 0, "x"), source_id(item, 0, "x"));
        assert_ne!(source_id(item, 0, "x"), source_id(item, 1, "x"));
        assert_ne!(source_id(item, 0, "x"), source_id(ItemId::new(), 0, "x"));
    }
}
