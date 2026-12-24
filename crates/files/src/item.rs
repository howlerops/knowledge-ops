//! How an item is stored: one `FileItem` node beside its `Document`.
//!
//! The node holds metadata only (name, type, who, where, how extraction went). The bytes are
//! in the vault, and the text is in sealed `Source` nodes. Labels and scopes of the node are
//! the item's labels and scopes, so every read of it goes through the normal authorizer.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{DocumentId, Node, PersonId, Props, ScopeId, SourceId, TypeName};
use serde::{Deserialize, Serialize};

use crate::docs::DocBody;
use crate::entries::EntryInfo;
use crate::error::FilesError;
use crate::types::{Extraction, Item, ItemId, Placement};

pub(crate) const ITEM_TYPE: &str = "FileItem";
/// Edge from an item to the interview, thread, turn or conflict it is attached to.
pub(crate) const ATTACHED_TO: &str = "attached_to";
/// Edge from an item to the claim (a side of a conflict) it is evidence for.
pub(crate) const EVIDENCE_FOR: &str = "evidence_for";
/// `true` on the node of a shared entry (spec 0235), and on what an erased one leaves behind, so
/// one by-property read finds them all.
pub(crate) const ENTRY_PROP: &str = "shared_entry";
/// On the tombstone of an erased entry: the change number of the erase.
pub(crate) const ENTRY_REV_PROP: &str = "entry_rev";

#[derive(Serialize, Deserialize)]
struct Body {
    name: String,
    mime: String,
    size: u64,
    uploader: PersonId,
    placement: Placement,
    extraction: Extraction,
    document: DocumentId,
    #[serde(default)]
    sources: Vec<SourceId>,
    uploaded_at: DateTime<Utc>,
    /// Keyed hash of the bytes, for duplicate detection. Removed on erasure.
    #[serde(default)]
    hash: Option<String>,
    /// Failed transcription attempts so far.
    #[serde(default)]
    attempts: u32,
    /// Versions of a document written or edited in the app (spec 0205, ADR 0021).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doc: Option<DocBody>,
    /// The bytes are sealed chunks on the media volume, not one vault secret (spec 0214).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    chunked: bool,
    /// What reading a video found: its length and key frames (spec 0214).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media: Option<MediaMeta>,
    /// Times the stuck-item sweep queued the reading of this item again (spec 0216).
    #[serde(default, skip_serializing_if = "is_zero")]
    requeued: u32,
    /// Shared entries (spec 0235).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry: Option<EntryInfo>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// An item as stored: the public view plus what only this crate needs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stored {
    pub item: Item,
    pub hash: Option<String>,
    pub attempts: u32,
    pub scopes: BTreeSet<ScopeId>,
    pub doc: Option<DocBody>,
    pub chunked: bool,
    pub media: Option<MediaMeta>,
    /// Times the stuck-item sweep queued the reading again (spec 0216).
    pub requeued: u32,
}

/// What reading a video found. Times only: what was said and shown is in the item's sources
/// and its sealed frames, which erasure removes; a tombstone keeps none of this.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct MediaMeta {
    pub duration_ms: u64,
    pub has_audio: bool,
    /// When each key frame was taken, in order (frame `n` is `frames[n]`).
    #[serde(default)]
    pub frames: Vec<u64>,
    /// The frames were described (the workspace had "describe what's on screen" on).
    #[serde(default)]
    pub described: bool,
}

impl Stored {
    pub(crate) fn to_node(&self) -> Result<Node, FilesError> {
        let i = &self.item;
        let body = Body {
            name: i.title.clone(),
            mime: i.mime.clone(),
            size: i.size,
            uploader: i.uploader,
            placement: i.placement,
            extraction: i.extraction.clone(),
            document: i.document,
            sources: i.sources.clone(),
            uploaded_at: i.uploaded_at,
            hash: self.hash.clone(),
            attempts: self.attempts,
            doc: self.doc.clone(),
            chunked: self.chunked,
            media: self.media.clone(),
            requeued: self.requeued,
            entry: i.entry.clone(),
        };
        let serde_json::Value::Object(mut map) =
            serde_json::to_value(body).map_err(|e| FilesError::Corrupt(e.to_string()))?
        else {
            return Err(FilesError::Corrupt("item did not serialise".to_owned()));
        };
        if i.entry.is_some() {
            map.insert(ENTRY_PROP.to_owned(), serde_json::Value::Bool(true));
        }
        let props: Props = map.into_iter().collect();
        Ok(Node {
            id: i.id.into(),
            ty: TypeName::new(ITEM_TYPE),
            props,
            labels: i.labels.clone(),
            scopes: self.scopes.clone(),
        })
    }

    /// `Ok(None)` for an erased item (a tombstone with no metadata left).
    pub(crate) fn from_node(node: &Node) -> Result<Option<Self>, FilesError> {
        if node.ty.as_str() != ITEM_TYPE {
            return Err(FilesError::Corrupt("not a file item".to_owned()));
        }
        if node.props.contains_key("erased_at") {
            return Ok(None);
        }
        let map: serde_json::Map<String, serde_json::Value> =
            node.props.clone().into_iter().collect();
        let body: Body = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| FilesError::Corrupt(e.to_string()))?;
        Ok(Some(Stored {
            item: Item {
                id: ItemId::from(node.id),
                document: body.document,
                title: body.name,
                mime: body.mime,
                size: body.size,
                uploader: body.uploader,
                placement: body.placement,
                labels: node.labels.clone(),
                extraction: body.extraction,
                sources: body.sources,
                uploaded_at: body.uploaded_at,
                entry: body.entry,
            },
            hash: body.hash,
            attempts: body.attempts,
            scopes: node.scopes.clone(),
            doc: body.doc,
            chunked: body.chunked,
            media: body.media,
            requeued: body.requeued,
        }))
    }
}

/// The node an erased item leaves behind: its id, labels and scopes (so access stays as
/// restricted as before) and the time. No name, type, size, hash or source list. An erased entry
/// also keeps that it was one and the number of this change, for the change list.
pub(crate) fn tombstone(node: &Node, at: DateTime<Utc>, entry_rev: Option<u64>) -> Node {
    let mut props = Props::new();
    props.insert("erased_at".to_owned(), serde_json::json!(at.to_rfc3339()));
    if let Some(rev) = entry_rev {
        props.insert(ENTRY_PROP.to_owned(), serde_json::Value::Bool(true));
        props.insert(ENTRY_REV_PROP.to_owned(), serde_json::json!(rev));
    }
    Node {
        id: node.id,
        ty: node.ty.clone(),
        props,
        labels: node.labels.clone(),
        scopes: node.scopes.clone(),
    }
}
