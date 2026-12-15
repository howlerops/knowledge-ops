//! Starting the dev-request workflow with a GitHub App instead of a fixed token.
//!
//! With `KO_DEV_APP_ID` and `KO_DEV_APP_PRIVATE_KEY` set, the server signs a short JWT (RS256,
//! ten minutes) as the App, looks up the App's installation on the one repository, and asks for
//! an installation token limited to that repository and to `actions: write`. That token can
//! start the workflow and nothing else: the server still never holds a token that can write
//! code or merge. It lasts an hour; the server keeps it until five minutes before it ends, and
//! drops it at once when GitHub answers a dispatch with 401.
//!
//! The same two values, set as repository secrets, let the workflow push the branch and open
//! the pull request as the App (`scripts/dev/app_token.sh`), so CI runs on it.
//!
//! Nothing here logs or returns the key, the JWT, the token or a response body.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use ko_auth::Secret;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use url::Url;

use super::dispatch::{DispatchConfigError, DispatchError};

/// Responses from the token endpoints are small; anything bigger is refused unread.
const MAX_BODY: usize = 64 * 1024;
/// Renew this long before GitHub says the token ends.
const RENEW_EARLY: Duration = Duration::from_secs(5 * 60);
/// Never keep a token longer than this, whatever GitHub says.
const KEEP_AT_MOST: Duration = Duration::from_secs(55 * 60);
/// When the answer has no readable end time.
const KEEP_DEFAULT: Duration = Duration::from_secs(30 * 60);

/// The App's id and private key, checked once from operator configuration.
pub struct GithubApp {
    app_id: u64,
    key: EncodingKey,
}

impl std::fmt::Debug for GithubApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubApp")
            .field("app_id", &self.app_id)
            .field("key", &Secret::new(""))
            .finish()
    }
}

impl GithubApp {
    /// `app_id` is the App's numeric id. `private_key` is the PEM file GitHub gives (PKCS#1 or
    /// PKCS#8). A key pasted on one line with `\n` in place of line breaks is accepted too,
    /// since some secret stores flatten it.
    pub fn new(app_id: &str, private_key: &Secret) -> Result<Self, DispatchConfigError> {
        let app_id = app_id
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or(DispatchConfigError::AppId)?;
        let raw = private_key.expose().trim();
        let pem = if !raw.contains('\n') && raw.contains("\\n") {
            raw.replace("\\n", "\n")
        } else {
            raw.to_owned()
        };
        let key =
            EncodingKey::from_rsa_pem(pem.as_bytes()).map_err(|_| DispatchConfigError::AppKey)?;
        let app = Self { app_id, key };
        // Sign once now, so a key that parses but cannot sign fails at startup, not on the
        // first request.
        app.jwt(SystemTime::now())
            .map_err(|_| DispatchConfigError::AppKey)?;
        Ok(app)
    }

    /// A JWT for the App: issued a minute in the past for clock drift, ending nine minutes
    /// ahead (GitHub allows ten at most).
    fn jwt(&self, now: SystemTime) -> Result<String, DispatchError> {
        #[derive(Serialize)]
        struct Claims {
            iat: u64,
            exp: u64,
            iss: String,
        }
        let now = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| DispatchError::Failed)?
            .as_secs();
        let claims = Claims {
            iat: now.saturating_sub(60),
            exp: now + 540,
            iss: self.app_id.to_string(),
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map_err(|_| DispatchError::Failed)
    }
}

struct Cached {
    header: HeaderValue,
    renew_at: Instant,
}

/// Installation tokens for one repository, made when needed and kept until near their end.
pub(super) struct AppTokens {
    app: GithubApp,
    /// `{api}/repos/{owner}/{name}/installation`
    installation_url: Url,
    /// `{api}`, for `/app/installations/{id}/access_tokens`.
    api: Url,
    repo_name: String,
    cached: Mutex<Option<Cached>>,
}

impl std::fmt::Debug for AppTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppTokens")
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

impl AppTokens {
    /// `api` is already checked; `owner` and `name` are checked repository parts.
    pub(super) fn new(
        app: GithubApp,
        api: &Url,
        owner: &str,
        name: &str,
    ) -> Result<Self, DispatchConfigError> {
        let mut installation_url = api.clone();
        installation_url
            .path_segments_mut()
            .map_err(|_| DispatchConfigError::Api)?
            .pop_if_empty()
            .extend(["repos", owner, name, "installation"]);
        Ok(Self {
            app,
            installation_url,
            api: api.clone(),
            repo_name: name.to_owned(),
            cached: Mutex::new(None),
        })
    }

    /// The `Authorization` header for a dispatch: a kept token, or a new one.
    pub(super) async fn header(
        &self,
        client: &reqwest::Client,
    ) -> Result<HeaderValue, DispatchError> {
        let mut cached = self.cached.lock().await;
        if let Some(c) = cached.as_ref()
            && Instant::now() < c.renew_at
        {
            return Ok(c.header.clone());
        }
        *cached = None;
        let (header, keep) = self.mint(client).await?;
        *cached = Some(Cached {
            header: header.clone(),
            renew_at: Instant::now() + keep,
        });
        Ok(header)
    }

    /// Drop the kept token (GitHub refused it).
    pub(super) async fn forget(&self) {
        *self.cached.lock().await = None;
    }

    async fn mint(
        &self,
        client: &reqwest::Client,
    ) -> Result<(HeaderValue, Duration), DispatchError> {
        let jwt = self.app.jwt(SystemTime::now())?;
        let mut app_auth =
            HeaderValue::from_str(&format!("Bearer {jwt}")).map_err(|_| DispatchError::Failed)?;
        app_auth.set_sensitive(true);

        #[derive(Deserialize)]
        struct Installation {
            id: u64,
        }
        let installation: Installation =
            read_json(get_or_post(client, self.installation_url.clone(), &app_auth, None).await?)
                .await?;

        let mut tokens_url = self.api.clone();
        tokens_url
            .path_segments_mut()
            .map_err(|_| DispatchError::Failed)?
            .pop_if_empty()
            .extend([
                "app",
                "installations",
                &installation.id.to_string(),
                "access_tokens",
            ]);
        // Only this repository, and only what starting a workflow needs.
        let body = json!({
            "repositories": [self.repo_name],
            "permissions": { "actions": "write" },
        });
        #[derive(Deserialize)]
        struct AccessToken {
            token: String,
            expires_at: Option<String>,
        }
        let access: AccessToken =
            read_json(get_or_post(client, tokens_url, &app_auth, Some(body)).await?).await?;
        if access.token.trim().is_empty() {
            return Err(DispatchError::Failed);
        }
        let mut header = HeaderValue::from_str(&format!("Bearer {}", access.token))
            .map_err(|_| DispatchError::Failed)?;
        header.set_sensitive(true);
        Ok((
            header,
            keep_for(access.expires_at.as_deref(), chrono::Utc::now()),
        ))
    }
}

/// How long to keep a token GitHub says ends at `expires_at`.
fn keep_for(expires_at: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Duration {
    let Some(end) = expires_at.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else {
        return KEEP_DEFAULT;
    };
    let left = (end.with_timezone(&chrono::Utc) - now)
        .to_std()
        .unwrap_or(Duration::ZERO);
    left.saturating_sub(RENEW_EARLY).min(KEEP_AT_MOST)
}

async fn get_or_post(
    client: &reqwest::Client,
    url: Url,
    auth: &HeaderValue,
    body: Option<serde_json::Value>,
) -> Result<reqwest::Response, DispatchError> {
    let request = match body {
        None => client.get(url),
        Some(b) => client.post(url).json(&b),
    };
    let sent = request
        .header(AUTHORIZATION, auth.clone())
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header(USER_AGENT, "ko-server")
        .send()
        .await;
    match sent {
        Ok(response) if response.status().is_success() => Ok(response),
        Ok(response) => {
            let status = response.status().as_u16();
            tracing::warn!(status, "GitHub App token request refused");
            Err(DispatchError::Refused(status))
        }
        Err(e) => {
            tracing::warn!(
                timeout = e.is_timeout(),
                connect = e.is_connect(),
                "GitHub App token request failed"
            );
            Err(if e.is_timeout() {
                DispatchError::TimedOut
            } else if e.is_connect() || e.is_request() {
                DispatchError::Unreachable
            } else {
                DispatchError::Failed
            })
        }
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, DispatchError> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err(DispatchError::Failed);
    }
    let bytes = response.bytes().await.map_err(|_| DispatchError::Failed)?;
    if bytes.len() > MAX_BODY {
        return Err(DispatchError::Failed);
    }
    serde_json::from_slice(&bytes).map_err(|_| DispatchError::Failed)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const KEY: &str = include_str!("../../../auth/testdata/rs1.pem");

    #[test]
    fn the_id_and_key_are_checked_and_never_printed() {
        assert!(GithubApp::new("12345", &Secret::new(KEY)).is_ok());
        assert!(GithubApp::new(" 12345 ", &Secret::new(KEY)).is_ok());
        let flat = KEY.trim().replace('\n', "\\n");
        assert!(GithubApp::new("12345", &Secret::new(flat)).is_ok());
        for bad in ["", "0", "-1", "abc", "1.5"] {
            assert_eq!(
                GithubApp::new(bad, &Secret::new(KEY)).map(|_| ()),
                Err(DispatchConfigError::AppId),
                "{bad}"
            );
        }
        for bad in [
            "",
            "not a key",
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
        ] {
            assert_eq!(
                GithubApp::new("1", &Secret::new(bad)).map(|_| ()),
                Err(DispatchConfigError::AppKey),
                "{bad}"
            );
        }
        let app = GithubApp::new("12345", &Secret::new(KEY)).unwrap();
        let shown = format!("{app:?}");
        assert!(
            shown.contains("12345") && !shown.contains("PRIVATE"),
            "{shown}"
        );
    }

    #[test]
    fn the_jwt_names_the_app_and_lasts_ten_minutes() {
        use base64::Engine as _;
        let app = GithubApp::new("777", &Secret::new(KEY)).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let jwt = app.jwt(now).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let decode = |s: &str| -> serde_json::Value {
            serde_json::from_slice(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(s)
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(decode(parts[0])["alg"], "RS256");
        let claims = decode(parts[1]);
        assert_eq!(claims["iss"], "777");
        assert_eq!(claims["iat"], 1_800_000_000 - 60);
        assert_eq!(claims["exp"], 1_800_000_000 + 540);
    }

    #[test]
    fn a_token_is_kept_until_five_minutes_before_it_ends() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-15T20:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            keep_for(Some("2026-12-15T21:00:00Z"), now),
            Duration::from_secs(55 * 60)
        );
        assert_eq!(
            keep_for(Some("2026-12-15T20:30:00Z"), now),
            Duration::from_secs(25 * 60)
        );
        assert_eq!(keep_for(Some("2026-12-15T23:00:00Z"), now), KEEP_AT_MOST);
        assert_eq!(keep_for(Some("2026-12-15T20:02:00Z"), now), Duration::ZERO);
        assert_eq!(keep_for(Some("2026-12-15T19:00:00Z"), now), Duration::ZERO);
        assert_eq!(keep_for(Some("soon"), now), KEEP_DEFAULT);
        assert_eq!(keep_for(None, now), KEEP_DEFAULT);
    }
}
