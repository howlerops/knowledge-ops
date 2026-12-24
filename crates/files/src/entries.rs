//! Shared entries (spec 0235, ADR 0025): a decision, plan or idea kept as a company document,
//! with a project, a date, a source link and a state, for another product (Laelaps) to keep a
//! working copy of.
//!
//! An entry is an ordinary written document (`docs.rs`): its text, versions, editing and erasure
//! are a document's. What is new is the [`EntryInfo`] on the item node and one counter per
//! workspace. Every commit that changes an entry, whoever makes it and through whichever door (a
//! route here, an edit in the Vault, a restore, an erase), takes the counter's next number as the
//! entry's `rev` in that same commit. Commits on `main` are serial, so a reader that has seen
//! everything up to `rev` n misses nothing by asking for what is above n.
//!
//! The text of an entry is never ingested ([`crate::Item::is_ingested`]).

use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};
use ko_graph::{Tx, View};
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, Document, KernelType, Label, LabelSet, Node, NodeId,
    PersonId, Props, Record, TenantCtx, TypeName,
};
use ko_store::Ref;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::docs::{Change, DocError, DocKind, NewDocument, Saved, retry_doc};
use crate::error::FilesError;
use crate::files::{Files, person_of, sys, visible};
use crate::item::{ENTRY_PROP, ENTRY_REV_PROP, ITEM_TYPE, Stored};
use crate::types::{Item, ItemId, Placement};

/// The most text one entry holds, in bytes.
pub const MAX_ENTRY_TEXT_BYTES: usize = 64 * 1024;
/// The longest title and project, in characters.
pub const MAX_ENTRY_NAME_CHARS: usize = 200;
/// The most text one page of [`Files::entry_changes`] or [`Files::entries`] carries (a page
/// always holds at least one entry).
pub const MAX_ENTRY_PAGE_BYTES: u64 = 2 * 1024 * 1024;

/// Node type of the workspace's counter: one node, fixed id, label `internal`.
const COUNTER_TYPE: &str = "EntryCounter";
const COUNTER_ID: Uuid = Uuid::from_u128(0x6b6f_2d65_6e74_7279_2d63_6e74_0000_0001);

macro_rules! words {
    ($(#[$m:meta])* $name:ident { $($var:ident = $word:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($var),* }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$var => $word),* }
            }
            pub fn parse(word: &str) -> Option<Self> {
                match word { $($word => Some($name::$var),)* _ => None }
            }
        }
    };
}
words!(
    /// What an entry holds.
    EntryKind { Decision = "decision", Plan = "plan", Idea = "idea" }
);
words!(
    /// Whether an entry still stands.
    EntryState { Active = "active", Retired = "retired", Replaced = "replaced" }
);

/// What makes a document an entry, as stored on its item node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryInfo {
    /// The workspace's change number of the last change to this entry.
    pub rev: u64,
    pub kind: EntryKind,
    pub state: EntryState,
    pub project: String,
    /// The day it was agreed.
    pub date: NaiveDate,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub replaces: Option<ItemId>,
    #[serde(default)]
    pub replaced_by: Option<ItemId>,
    pub changed_at: DateTime<Utc>,
    /// Who made the last change; `None` once that person is erased.
    #[serde(default)]
    pub changed_by: Option<PersonId>,
}

/// An entry to save. The caller has checked lengths and the link (`ko-api`); the author is the
/// person of the context, never a field.
#[derive(Debug, Clone)]
pub struct NewEntry {
    /// The caller's own id, so that a save sent twice is stored once.
    pub id: Option<ItemId>,
    pub kind: EntryKind,
    pub project: String,
    pub title: String,
    pub text: String,
    pub date: NaiveDate,
    pub source_url: Option<String>,
    /// An active entry this one takes the place of, in the same commit.
    pub replaces: Option<ItemId>,
    pub now: DateTime<Utc>,
}

/// What to change on an entry; `None` leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct EntryChange {
    pub kind: Option<EntryKind>,
    pub project: Option<String>,
    pub title: Option<String>,
    pub text: Option<String>,
    pub date: Option<NaiveDate>,
    /// `Some(None)` removes the link.
    pub source_url: Option<Option<String>>,
}

/// An entry as a reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryView {
    pub item: Item,
    pub info: EntryInfo,
    pub text: String,
    /// The document's current version number.
    pub version: u32,
    /// The caller may change it: its author or an admin.
    pub editable: bool,
}

/// One row of the change list.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryRow {
    Live(Box<EntryView>),
    /// The document was erased: nothing of it is left but the id.
    Erased {
        id: ItemId,
        rev: u64,
    },
}

impl EntryRow {
    fn rev(&self) -> u64 {
        match self {
            EntryRow::Live(v) => v.info.rev,
            EntryRow::Erased { rev, .. } => *rev,
        }
    }
}

/// A page of [`Files::entry_changes`].
#[derive(Debug, Clone, PartialEq)]
pub struct EntryChanges {
    /// Oldest change first.
    pub rows: Vec<EntryRow>,
    /// What to pass as `since` next time.
    pub next: u64,
    pub more: bool,
}

/// Which entries [`Files::entries`] lists. The default is every entry.
#[derive(Debug, Clone, Default)]
pub struct EntryFilter {
    pub project: Option<String>,
    pub kind: Option<EntryKind>,
    pub state: Option<EntryState>,
    /// Only entries last changed before this number (paging).
    pub before: Option<u64>,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq)]
pub enum EntrySaved {
    Created(Box<Saved>),
    /// The caller already saved an entry under this id; nothing was written.
    Already(ItemId),
}

/// The change an update makes inside a document's own save, checked on the pinned head.
pub(crate) struct Edit {
    base_rev: u64,
    change: EntryChange,
}

/// The rev counter at a pinned head, for the changes of one commit.
pub(crate) struct Revs {
    last: u64,
}

impl Revs {
    pub(crate) async fn at(system: &View) -> Result<Self, FilesError> {
        let last = match system.node(NodeId::from_uuid(COUNTER_ID)).await? {
            Some(n) => n
                .props
                .get("last")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| FilesError::Corrupt("the entry counter".to_owned()))?,
            None => 0,
        };
        Ok(Self { last })
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// Marks the entry (when `item` is one) as changed by this commit.
    pub(crate) fn bump(&mut self, item: &mut Item, by: Option<PersonId>, at: DateTime<Utc>) {
        if let Some(info) = item.entry.as_mut() {
            info.rev = self.next();
            info.changed_at = at;
            info.changed_by = by;
        }
    }

    /// The counter goes in the commit that used it.
    pub(crate) fn store(&self, tx: &mut Tx) -> Result<(), FilesError> {
        let mut props = Props::new();
        props.insert("last".to_owned(), serde_json::json!(self.last));
        tx.put_node(Node {
            id: NodeId::from_uuid(COUNTER_ID),
            ty: TypeName::new(COUNTER_TYPE),
            props,
            labels: LabelSet::from_labels([Label::new("internal")?]),
            scopes: BTreeSet::new(),
        })?;
        Ok(())
    }
}

fn info_of(stored: &Stored) -> Result<&EntryInfo, DocError> {
    stored.item.entry.as_ref().ok_or(DocError::NotAnEntry)
}

/// The caller saw `base_rev`; the entry must still be there and still stand.
fn check_base(stored: &Stored, base_rev: u64) -> Result<(), DocError> {
    let info = info_of(stored)?;
    if info.state != EntryState::Active {
        return Err(DocError::EntryNotActive);
    }
    if info.rev != base_rev {
        return Err(DocError::RevConflict);
    }
    Ok(())
}

fn apply(item: &mut Item, change: &EntryChange) {
    if let Some(t) = &change.title {
        item.title.clone_from(t);
    }
    let Some(info) = item.entry.as_mut() else {
        return;
    };
    if let Some(k) = change.kind {
        info.kind = k;
    }
    if let Some(p) = &change.project {
        info.project.clone_from(p);
    }
    if let Some(d) = change.date {
        info.date = d;
    }
    if let Some(u) = &change.source_url {
        info.source_url.clone_from(u);
    }
}

impl Edit {
    /// Checks and applies the change to the entry read at the pinned head.
    pub(crate) fn apply_to(&self, stored: &mut Stored) -> Result<(), DocError> {
        check_base(stored, self.base_rev)?;
        apply(&mut stored.item, &self.change);
        Ok(())
    }
}

impl Files {
    // ---- writing -----------------------------------------------------------------------

    /// Saves an entry as a company document, with its first `rev`. With `id`, a second save of the
    /// same id by the same person changes nothing and answers [`EntrySaved::Already`]; an id that
    /// is anything else is [`DocError::IdTaken`]. With `replaces`, that entry (which the caller
    /// may change, and which must be active) becomes `replaced` in the same commit.
    pub async fn create_entry(
        &self,
        ctx: &TenantCtx,
        new: NewEntry,
    ) -> Result<EntrySaved, DocError> {
        let person = person_of(ctx)?;
        if new.text.len() > MAX_ENTRY_TEXT_BYTES {
            return Err(entry_too_long(new.text.len()));
        }
        if let Some(id) = new.id
            && self.already_saved(ctx, person, id).await?
        {
            return Ok(EntrySaved::Already(id));
        }
        if let Some(old) = new.replaces {
            let (stored, view) = self.read(ctx, old).await?;
            if info_of(&stored)?.state != EntryState::Active {
                return Err(DocError::EntryNotActive);
            }
            if !Self::may_edit(&view, &stored) {
                return Err(FilesError::NotUploader.into());
            }
        }
        let id = new.id.unwrap_or_default();
        let info = EntryInfo {
            // Given its number in the commit.
            rev: 0,
            kind: new.kind,
            state: EntryState::Active,
            project: new.project,
            date: new.date,
            source_url: new.source_url,
            replaces: new.replaces,
            replaced_by: None,
            changed_at: new.now,
            changed_by: Some(person),
        };
        let document = NewDocument {
            name: new.title,
            kind: DocKind::Markdown,
            text: new.text,
            placement: Placement::Company,
            labels: LabelSet::empty(),
            note: None,
            origin: None,
            now: new.now,
        };
        match self.create_as(ctx, document, id, Some(info)).await {
            Ok(saved) => Ok(EntrySaved::Created(Box::new(saved))),
            // The same save, sent twice at once: the other one landed first.
            Err(DocError::IdTaken) if self.already_saved(ctx, person, id).await? => {
                Ok(EntrySaved::Already(id))
            }
            Err(e) => Err(e),
        }
    }

    /// Whether `person` already saved an entry under `id`; [`DocError::IdTaken`] when the id is
    /// anything else.
    async fn already_saved(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        id: ItemId,
    ) -> Result<bool, DocError> {
        let view = self.graph.view(&sys(ctx), &Ref::main()).await?;
        let Some(node) = view.node(id.into()).await? else {
            return Ok(false);
        };
        if node.ty.as_str() == ITEM_TYPE
            && let Some(stored) = Stored::from_node(&node)?
            && stored.item.entry.is_some()
            && stored.item.uploader == person
        {
            return Ok(true);
        }
        Err(DocError::IdTaken)
    }

    /// Changes an active entry the caller may change. `base_rev` must be its current `rev`, else
    /// [`DocError::RevConflict`] and nothing is written. A new text is the document's next
    /// version; the other fields are not versioned. `None` when nothing would change.
    pub async fn update_entry(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        base_rev: u64,
        change: EntryChange,
        now: DateTime<Utc>,
    ) -> Result<Option<Saved>, DocError> {
        let person = person_of(ctx)?;
        let (stored, view) = self.read(ctx, id).await?;
        info_of(&stored)?;
        if !Self::may_edit(&view, &stored) {
            return Err(FilesError::NotUploader.into());
        }
        check_base(&stored, base_rev)?;
        let version = stored.doc.as_ref().map_or(1, |d| d.version);
        let text = match &change.text {
            Some(t) if self.current_doc_text(ctx.tenant(), &stored).await?.as_ref() != Some(t) => {
                Some(t.clone())
            }
            _ => None,
        };
        let edit = Edit { base_rev, change };
        if let Some(text) = text {
            let saved = self
                .save(ctx, id, Change::Text(text), version, None, now, Some(&edit))
                .await;
            return match saved {
                Ok(s) => Ok(Some(s)),
                Err(DocError::Conflict { .. }) => Err(DocError::RevConflict),
                Err(e) => Err(e),
            };
        }
        let mut wanted = stored.item.clone();
        apply(&mut wanted, &edit.change);
        if wanted == stored.item {
            return Ok(None);
        }
        self.rewrite_entry(ctx, person, id, "update entry", now, |s| edit.apply_to(s))
            .await
            .map(Some)
    }

    /// Retires an entry: it stays readable and no longer stands. Already retired: `None`, nothing
    /// written, whatever `base_rev` says (a retire sent twice). Replaced: `EntryNotActive`.
    pub async fn retire_entry(
        &self,
        ctx: &TenantCtx,
        id: ItemId,
        base_rev: u64,
        now: DateTime<Utc>,
    ) -> Result<Option<Saved>, DocError> {
        let person = person_of(ctx)?;
        let (stored, view) = self.read(ctx, id).await?;
        let info = info_of(&stored)?;
        if !Self::may_edit(&view, &stored) {
            return Err(FilesError::NotUploader.into());
        }
        if info.state == EntryState::Retired {
            return Ok(None);
        }
        check_base(&stored, base_rev)?;
        self.rewrite_entry(ctx, person, id, "retire entry", now, |s| {
            check_base(s, base_rev)?;
            if let Some(info) = s.item.entry.as_mut() {
                info.state = EntryState::Retired;
            }
            Ok(())
        })
        .await
        .map(Some)
    }

    /// One commit that changes an entry's own fields (never its text). `change` runs on the entry
    /// as it is at the head the commit is pinned to, and again when the head moved.
    async fn rewrite_entry(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        id: ItemId,
        message: &str,
        now: DateTime<Utc>,
        change: impl Fn(&mut Stored) -> Result<(), DocError>,
    ) -> Result<Saved, DocError> {
        let system = sys(ctx);
        retry_doc(|| async {
            let head = self.head(&system).await?;
            let view = self.graph.view(&system, &Ref::Commit(head.clone())).await?;
            let mut stored = self.stored_in(&view, id).await?;
            let title = stored.item.title.clone();
            change(&mut stored)?;
            let mut revs = Revs::at(&view).await?;
            revs.bump(&mut stored.item, Some(person), now);
            let mut tx = self
                .graph
                .tx_on_behalf_at(&system, &BranchName::main(), Actor::Person(person), &head)
                .await?;
            if stored.item.title != title {
                rename_document(&view, &mut tx, &stored.item).await?;
            }
            tx.put_node(stored.to_node()?)?;
            revs.store(&mut tx)?;
            let commit: CommitId = tx
                .commit_at(Cause::Human, message, Vec::new(), now)
                .await?
                .id;
            Ok(Saved {
                version: stored.doc.as_ref().map_or(1, |d| d.version),
                ingest: stored.item.is_ingested(),
                item: stored.item,
                commit,
                new_sources: Vec::new(),
                erased: crate::types::Erased::default(),
            })
        })
        .await
    }

    // ---- reading -----------------------------------------------------------------------

    /// One entry the caller may read. A document that is not an entry is [`DocError::NotAnEntry`].
    pub async fn entry(&self, ctx: &TenantCtx, id: ItemId) -> Result<EntryView, DocError> {
        let (stored, view) = self.read(ctx, id).await?;
        info_of(&stored)?;
        self.entry_view(ctx, &view, stored)
            .await?
            .ok_or(DocError::VersionGone)
    }

    /// The entries the caller may read that match `filter`, last changed first, at most `limit`,
    /// and what to pass as `before` for the next page.
    pub async fn entries(
        &self,
        ctx: &TenantCtx,
        filter: &EntryFilter,
        limit: usize,
    ) -> Result<(Vec<EntryView>, Option<u64>), DocError> {
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let mut found: Vec<Stored> = Vec::new();
        for node in self.entry_nodes(&view).await? {
            let Some(stored) = Stored::from_node(&node)? else {
                continue;
            };
            let Some(info) = &stored.item.entry else {
                continue;
            };
            if visible(view.principal(), &stored)
                && filter.project.as_ref().is_none_or(|p| *p == info.project)
                && filter.kind.is_none_or(|k| k == info.kind)
                && filter.state.is_none_or(|s| s == info.state)
                && filter.before.is_none_or(|b| info.rev < b)
            {
                found.push(stored);
            }
        }
        found.sort_by_key(|s| std::cmp::Reverse(s.item.entry.as_ref().map_or(0, |i| i.rev)));
        let mut out: Vec<EntryView> = Vec::new();
        let mut bytes = 0u64;
        for stored in found {
            if out.len() >= limit
                || (!out.is_empty() && bytes + stored.item.size > MAX_ENTRY_PAGE_BYTES)
            {
                let next = out.last().map(|v| v.info.rev);
                return Ok((out, next));
            }
            let Some(entry) = self.entry_view(ctx, &view, stored).await? else {
                continue;
            };
            bytes += entry.item.size;
            out.push(entry);
        }
        Ok((out, None))
    }

    /// What changed after `since`, oldest change first, every state, each entry once as it is
    /// now, at most `limit`. `since` 0 is everything. A `since` above the workspace's counter is
    /// [`DocError::CursorAhead`]: it came from another workspace.
    pub async fn entry_changes(
        &self,
        ctx: &TenantCtx,
        since: u64,
        limit: usize,
    ) -> Result<EntryChanges, DocError> {
        // The counter and the entries at one commit, so nothing falls between the two.
        let system = sys(ctx);
        let head = Ref::Commit(self.head(&system).await?);
        let last = Revs::at(&self.graph.view(&system, &head).await?)
            .await?
            .last;
        if since > last {
            return Err(DocError::CursorAhead);
        }
        let view = self.graph.view(ctx, &head).await?;
        let mut changed: Vec<(u64, ItemId, Option<Stored>)> = Vec::new();
        for node in self.entry_nodes(&view).await? {
            match Stored::from_node(&node)? {
                Some(stored) => {
                    if let Some(rev) = stored.item.entry.as_ref().map(|i| i.rev)
                        && rev > since
                        && visible(view.principal(), &stored)
                    {
                        changed.push((rev, stored.item.id, Some(stored)));
                    }
                }
                None => {
                    if let Some(rev) = node.props.get(ENTRY_REV_PROP).and_then(|v| v.as_u64())
                        && rev > since
                    {
                        changed.push((rev, node.id.into(), None));
                    }
                }
            }
        }
        changed.sort_by_key(|(rev, _, _)| *rev);
        let mut rows: Vec<EntryRow> = Vec::new();
        let mut bytes = 0u64;
        for (rev, id, stored) in changed {
            let size = stored.as_ref().map_or(0, |s| s.item.size);
            if rows.len() >= limit || (!rows.is_empty() && bytes + size > MAX_ENTRY_PAGE_BYTES) {
                return Ok(EntryChanges {
                    next: rows.last().map_or(since, EntryRow::rev),
                    rows,
                    more: true,
                });
            }
            match stored {
                None => rows.push(EntryRow::Erased { id, rev }),
                // Being erased right now: its text is gone and its last change is still to come.
                Some(stored) => {
                    if let Some(v) = self.entry_view(ctx, &view, stored).await? {
                        bytes += size;
                        rows.push(EntryRow::Live(Box::new(v)));
                    }
                }
            }
        }
        Ok(EntryChanges {
            rows,
            next: last,
            more: false,
        })
    }

    async fn entry_nodes(
        &self,
        view: &View,
    ) -> Result<Vec<ko_policy::Authorized<Node>>, FilesError> {
        Ok(view
            .nodes_by_prop(
                &TypeName::new(ITEM_TYPE),
                ENTRY_PROP,
                &serde_json::Value::Bool(true),
            )
            .await?)
    }

    /// `None` when the entry's text is gone (it is being erased).
    async fn entry_view(
        &self,
        ctx: &TenantCtx,
        view: &View,
        stored: Stored,
    ) -> Result<Option<EntryView>, FilesError> {
        let Some(info) = stored.item.entry.clone() else {
            return Ok(None);
        };
        let Some(text) = self.current_doc_text(ctx.tenant(), &stored).await? else {
            return Ok(None);
        };
        Ok(Some(EntryView {
            info,
            text,
            version: stored.doc.as_ref().map_or(1, |d| d.version),
            editable: Self::may_edit(view, &stored),
            item: stored.item,
        }))
    }
}

pub(crate) fn entry_too_long(size: usize) -> DocError {
    FilesError::TooLarge {
        size,
        limit: MAX_ENTRY_TEXT_BYTES,
    }
    .into()
}

/// Gives the item's `Document` the item's title (what citations and search show).
pub(crate) async fn rename_document(
    system: &View,
    tx: &mut Tx,
    item: &Item,
) -> Result<(), FilesError> {
    if let Some(node) = system
        .node(item.document.into())
        .await?
        .filter(|n| n.ty.as_str() == Document::TYPE)
    {
        let mut rec = Record::<Document>::from_node(&node)?;
        rec.value.title.clone_from(&item.title);
        tx.put(rec)?;
    }
    Ok(())
}
