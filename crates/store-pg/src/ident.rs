//! Commit ids and search words: the same rules as `MemoryStore`, so ids are equal across
//! backends.

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{CommitId, CommitMeta, Props, TenantId};
use ko_store::{Change, StoreError};
use sha2::{Digest, Sha256};

use crate::error::be;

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
    let value = serde_json::json!([
        serde_json::to_value(tenant).map_err(be)?,
        serde_json::to_value(parents).map_err(be)?,
        serde_json::to_value(meta).map_err(be)?,
        serde_json::to_value(changes).map_err(be)?,
    ]);
    let mut text = String::new();
    canonical(&value, &mut text);
    Ok(CommitId::new(hex::encode(Sha256::digest(text.as_bytes()))))
}

/// Lower-cased alphanumeric words of `text`.
pub(crate) fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn collect_strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => out.extend(tokens(s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// The search words of a node's props, space-separated (words never contain spaces).
pub(crate) fn node_token_text(props: &Props) -> String {
    let mut words = BTreeSet::new();
    props.values().for_each(|v| collect_strings(v, &mut words));
    words.into_iter().collect::<Vec<_>>().join(" ")
}
