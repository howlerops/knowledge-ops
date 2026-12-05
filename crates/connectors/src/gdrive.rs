//! Google Drive files: Google Docs exported as plain text, `text/plain` and `text/markdown`
//! downloaded as they are. Unverified against the real service until run with a real access
//! token (spec 0022).

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use ko_kernel::SourceKind;
use serde::{Deserialize, Serialize};

use crate::http;
use crate::item::{Connector, ConnectorError, ExternalItem, Page};

const PAGE_SIZE: &str = "50";
const DEFAULT_BASE: &str = "https://www.googleapis.com";
const FIELDS: &str =
    "nextPageToken,files(id,name,mimeType,modifiedTime,webViewLink,trashed,owners(emailAddress))";
const DOC_MIME: &str = "application/vnd.google-apps.document";
const PLAIN_MIME: &str = "text/plain";
const MARKDOWN_MIME: &str = "text/markdown";

/// Pulls Google Docs, plain text and markdown files from Drive.
pub struct GDriveConnector {
    token: String,
    base_url: String,
    restricted: bool,
    client: reqwest::Client,
}

impl fmt::Debug for GDriveConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GDriveConnector")
            .field("token", &"[redacted]")
            .field("base_url", &self.base_url)
            .field("restricted", &self.restricted)
            .finish()
    }
}

impl GDriveConnector {
    /// `access_token` is an OAuth 2.0 access token with a Drive read scope.
    pub fn new(access_token: impl Into<String>) -> Self {
        Self {
            token: access_token.into(),
            base_url: DEFAULT_BASE.to_owned(),
            restricted: true,
            client: http::client(),
        }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Marks every item restricted. Defaults to `true` (fail-closed).
    pub fn restricted(mut self, yes: bool) -> Self {
        self.restricted = yes;
        self
    }
}

/// Cursor state. `watermark` is the `modifiedTime` below which a pass is already complete;
/// `page` is the Drive `nextPageToken` of the pass in progress; `max` is the newest
/// `modifiedTime` seen so far in that pass.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Cursor {
    watermark: Option<String>,
    page: Option<String>,
    max: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    next_page_token: Option<String>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: String,
    name: Option<String>,
    mime_type: String,
    modified_time: String,
    web_view_link: Option<String>,
    #[serde(default)]
    trashed: bool,
    #[serde(default)]
    owners: Vec<Owner>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    email_address: Option<String>,
}

/// Renders a timestamp in the canonical form stored in the cursor and sent in `q`.
fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_time(s: &str) -> Result<DateTime<Utc>, ConnectorError> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| ConnectorError::InvalidResponse(format!("bad timestamp {s:?}: {e}")))
}

fn read_cursor(cursor: Option<&str>) -> Result<Cursor, ConnectorError> {
    match cursor {
        None => Ok(Cursor::default()),
        Some(c) => serde_json::from_str(c)
            .map_err(|e| ConnectorError::InvalidResponse(format!("bad cursor: {e}"))),
    }
}

fn is_supported(mime: &str) -> bool {
    mime == DOC_MIME || mime == PLAIN_MIME || mime == MARKDOWN_MIME
}

/// Drive file ids are URL-safe; anything else is refused before it reaches a path.
fn check_id(id: &str) -> Result<(), ConnectorError> {
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(())
    } else {
        Err(ConnectorError::InvalidResponse(format!(
            "unexpected file id {id:?}"
        )))
    }
}

impl GDriveConnector {
    /// Fetches the text of one supported, non-trashed file. `Ok(None)` means the file is
    /// skipped: a 403 or 404 without rate-limit signals.
    async fn content(
        &self,
        file: &File,
        secret: Option<&str>,
    ) -> Result<Option<String>, ConnectorError> {
        let url = if file.mime_type == DOC_MIME {
            http::join(
                &self.base_url,
                &format!("/drive/v3/files/{}/export", file.id),
            )
        } else {
            http::join(&self.base_url, &format!("/drive/v3/files/{}", file.id))
        };
        let req = if file.mime_type == DOC_MIME {
            self.client.get(url).query(&[("mimeType", PLAIN_MIME)])
        } else {
            self.client.get(url).query(&[("alt", "media")])
        };
        let req = req.bearer_auth(&self.token);
        let reply = http::send(req, secret).await?;
        if reply.is_success() {
            return Ok(Some(reply.body));
        }
        if let Some(err) = reply.rate_limited() {
            return Err(err);
        }
        if reply.status == 403 || reply.status == 404 {
            return Ok(None);
        }
        Err(reply.status_error(secret))
    }
}

#[async_trait::async_trait]
impl Connector for GDriveConnector {
    fn name(&self) -> &'static str {
        "gdrive"
    }

    async fn pull(&self, cursor: Option<&str>) -> Result<Page, ConnectorError> {
        let secret = Some(self.token.as_str());
        let state = read_cursor(cursor)?;
        let watermark = state.watermark.as_deref().map(parse_time).transpose()?;
        let mut max = state.max.as_deref().map(parse_time).transpose()?;

        let mut query: Vec<(&str, String)> = vec![
            ("orderBy", "modifiedTime".to_owned()),
            ("pageSize", PAGE_SIZE.to_owned()),
            ("fields", FIELDS.to_owned()),
        ];
        if let Some(w) = watermark {
            query.push(("q", format!("modifiedTime > '{}'", rfc3339(w))));
        }
        if let Some(token) = &state.page {
            query.push(("pageToken", token.clone()));
        }
        let url = http::join(&self.base_url, "/drive/v3/files");
        let req = self.client.get(url).query(&query).bearer_auth(&self.token);
        let reply = http::send(req, secret).await?;
        if !reply.is_success() {
            return Err(reply
                .rate_limited()
                .unwrap_or_else(|| reply.status_error(secret)));
        }
        let listing: Listing = serde_json::from_str(&reply.body).map_err(|e| {
            ConnectorError::InvalidResponse(http::redact(
                &format!("body is not a file listing: {e}"),
                secret,
            ))
        })?;

        let mut items = Vec::with_capacity(listing.files.len());
        for file in listing.files {
            let modified = parse_time(&file.modified_time)?;
            // Every listed file moves the watermark, including skipped ones, so that a
            // skipped file does not make the pass repeat forever.
            max = Some(max.map_or(modified, |m| m.max(modified)));
            if !is_supported(&file.mime_type) {
                continue;
            }
            check_id(&file.id)?;
            // Trashed files are tombstones: no content is fetched, the item is kept so the
            // sync engine can delete it.
            let text = if file.trashed {
                String::new()
            } else {
                match self.content(&file, secret).await? {
                    Some(text) if !text.trim().is_empty() => text,
                    _ => continue,
                }
            };
            let author_email = file.owners.first().and_then(|o| o.email_address.clone());
            items.push(ExternalItem {
                external_id: file.id,
                kind: SourceKind::DocumentChunk,
                title: file.name,
                uri: file.web_view_link,
                text,
                language: "und".to_owned(),
                author_email,
                updated_at: modified,
                container: None,
                restricted: self.restricted,
                deleted: file.trashed,
            });
        }
        items.sort_by_key(|i| i.updated_at);

        let next = match listing.next_page_token {
            // More pages of this pass: keep the watermark, carry the token and the running max.
            Some(token) => Cursor {
                watermark: state.watermark,
                page: Some(token),
                max: max.map(rfc3339),
            },
            // The pass is complete: the newest modifiedTime seen becomes the watermark.
            None => Cursor {
                watermark: max.or(watermark).map(rfc3339),
                page: None,
                max: None,
            },
        };
        let done = next.page.is_none();
        let next_cursor = serde_json::to_string(&next)
            .map_err(|e| ConnectorError::InvalidResponse(format!("cursor: {e}")))?;
        Ok(Page {
            items,
            next_cursor: Some(next_cursor),
            done,
        })
    }
}
