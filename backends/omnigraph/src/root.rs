//! Where tenant graphs live (spec 0078): a directory, or an `s3://bucket/prefix` URI.

use std::path::Path;

/// `KO_GRAPH_ROOT` was not usable.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GraphRootError {
    /// The value has a URI scheme other than `s3`.
    #[error("KO_GRAPH_ROOT `{0}` is neither a directory path nor an s3://bucket/prefix URI")]
    UnsupportedScheme(String),
    /// An `s3://` value without a bucket name.
    #[error("KO_GRAPH_ROOT `{0}` names no bucket (expected s3://bucket/prefix)")]
    NoBucket(String),
    /// The default root needs a UTF-8 data directory.
    #[error("the data directory is not valid UTF-8")]
    NotUtf8,
}

/// The storage root for tenant graphs. `value` is `KO_GRAPH_ROOT`; unset or blank keeps
/// `<data_dir>/graphs`. An `s3://bucket/prefix` URI is returned without a trailing slash; any
/// other `scheme://` value is refused; everything else is taken as a directory path.
pub fn graph_root(data_dir: &Path, value: Option<&str>) -> Result<String, GraphRootError> {
    let value = value.map(str::trim).filter(|v| !v.is_empty());
    let Some(v) = value else {
        return data_dir
            .join("graphs")
            .to_str()
            .map(str::to_owned)
            .ok_or(GraphRootError::NotUtf8);
    };
    if let Some(rest) = v.strip_prefix("s3://") {
        let bucket = rest.split('/').next().unwrap_or_default();
        if bucket.is_empty() {
            return Err(GraphRootError::NoBucket(v.to_owned()));
        }
        return Ok(v.trim_end_matches('/').to_owned());
    }
    if v.contains("://") {
        return Err(GraphRootError::UnsupportedScheme(v.to_owned()));
    }
    Ok(v.to_owned())
}
