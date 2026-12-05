//! Content-hash commit ids (spec 0004 rule 5), mirrored from `ko-store`'s `MemoryStore`.
//!
//! The id is the lowercase hex SHA-256 of a canonical JSON encoding of
//! `(tenant id, parents, meta, changes)`. A test compares these ids with `MemoryStore`'s.

use std::collections::BTreeMap;

use ko_kernel::{CommitId, CommitMeta, TenantId};
use ko_store::{Change, StoreError};
use sha2::{Digest, Sha256};

/// Canonical JSON: object keys sorted, no whitespace.
fn canonical(v: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            out.push('{');
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub(crate) fn commit_id(
    tenant: TenantId,
    parents: &[CommitId],
    meta: &CommitMeta,
    changes: &[Change],
) -> Result<CommitId, StoreError> {
    let enc = |e: serde_json::Error| StoreError::Backend(format!("encode commit: {e}"));
    let value = serde_json::json!([
        serde_json::to_value(tenant).map_err(enc)?,
        serde_json::to_value(parents).map_err(enc)?,
        serde_json::to_value(meta).map_err(enc)?,
        serde_json::to_value(changes).map_err(enc)?,
    ]);
    let mut text = String::new();
    canonical(&value, &mut text);
    Ok(CommitId::new(hex::encode(Sha256::digest(text.as_bytes()))))
}
