//! Handing a change request to CI.
//!
//! The server holds one narrowly scoped token that can only dispatch one workflow: a fixed
//! token, or an hour-long GitHub App installation token limited to `actions: write` on the one
//! repository ([`GithubApp`]). It never holds a token that can write code or merge. What CI
//! does with the request is a later spec.

use std::time::Duration;

use async_trait::async_trait;
use ko_auth::Secret;
use ko_kernel::PersonId;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue, USER_AGENT};
use serde_json::json;
use url::{Host, Url};

use super::github_app::{AppTokens, GithubApp};

/// What a dispatcher is given: the request and who filed it, as an id. Never an email and
/// never tenant data. The screenshot is not here (workflow inputs are small; CI fetches it).
///
/// These become the workflow's ten inputs (C10). Title, description, route, plan, follow-up and
/// pointed were typed by a person (the plan possibly by an assistant): all hostile text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRequest {
    pub request_id: String,
    pub title: String,
    pub description: String,
    pub route: Option<String>,
    pub requested_by: PersonId,
    /// `build`, `revise` or `ready` (spec 0220, 0222).
    pub action: DispatchAction,
    /// `ui` or `wide`.
    pub lane: super::store::Lane,
    /// 1 to 99.
    pub iteration: u32,
    /// The approved plan as plain text (at most 6000 characters), empty when none.
    pub plan: String,
    /// The person's "Ask for a change" message (at most 4000), empty when none.
    pub follow_up: String,
    /// One line on what the person pointed at (at most 1000), empty when none.
    pub pointed: String,
}

/// What the workflow is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchAction {
    /// The first build of a request, or a build again when it has no branch.
    Build,
    /// A follow-up on the request's branch.
    Revise,
    /// Take the draft pull request out of draft (not a build).
    Ready,
}

impl DispatchAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Revise => "revise",
            Self::Ready => "ready",
        }
    }
}

/// Why a dispatch did not happen. Every variant prints fixed text (and at most an HTTP status
/// code): the text is shown to the person and stored, so it never carries a response body, a
/// URL or the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DispatchError {
    #[error("dispatch is not configured")]
    NotConfigured,
    #[error("the CI service refused the dispatch (HTTP {0})")]
    Refused(u16),
    #[error("the CI service could not be reached")]
    Unreachable,
    #[error("the CI service did not answer in time")]
    TimedOut,
    #[error("the dispatch failed")]
    Failed,
}

#[async_trait]
pub trait ChangeDispatcher: Send + Sync {
    /// False for a dispatcher that does nothing: requests then stay `queued`.
    fn configured(&self) -> bool {
        true
    }

    async fn dispatch(&self, request: &DispatchRequest) -> Result<(), DispatchError>;
}

/// No CI configured (`KO_DEV_REPO` unset).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDispatcher;

#[async_trait]
impl ChangeDispatcher for NoDispatcher {
    fn configured(&self) -> bool {
        false
    }

    async fn dispatch(&self, _request: &DispatchRequest) -> Result<(), DispatchError> {
        Err(DispatchError::NotConfigured)
    }
}

/// A setting of the GitHub dispatcher that is not usable. Names the variable, never its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DispatchConfigError {
    #[error("KO_DEV_REPO must be owner/name")]
    Repo,
    #[error("KO_DEV_WORKFLOW must be a workflow file name such as dev-request.yml")]
    Workflow,
    #[error("KO_DEV_REF must be a branch or tag name")]
    Ref,
    #[error("KO_DEV_GITHUB_API must be an https URL (http only for loopback), without credentials")]
    Api,
    #[error(
        "KO_DEV_REPO needs KO_DEV_DISPATCH_TOKEN (a header-safe token), or KO_DEV_APP_ID and KO_DEV_APP_PRIVATE_KEY"
    )]
    Token,
    #[error("KO_DEV_APP_ID must be the GitHub App's numeric id, set with KO_DEV_APP_PRIVATE_KEY")]
    AppId,
    #[error(
        "KO_DEV_APP_PRIVATE_KEY must be the GitHub App's RSA private key in PEM form, set with KO_DEV_APP_ID"
    )]
    AppKey,
    #[error("the HTTP client could not be built")]
    Client,
}

const TIMEOUT: Duration = Duration::from_secs(10);

/// `POST {api}/repos/{owner}/{repo}/actions/workflows/{file}/dispatches`.
pub struct GithubWorkflowDispatcher {
    url: Url,
    git_ref: String,
    auth: Auth,
    client: reqwest::Client,
}

/// How a dispatch is authorised.
enum Auth {
    /// A fixed token (`KO_DEV_DISPATCH_TOKEN`).
    Token(HeaderValue),
    /// Installation tokens of a GitHub App, made when needed.
    App(Box<AppTokens>),
}

impl std::fmt::Debug for GithubWorkflowDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubWorkflowDispatcher")
            .field("host", &self.url.host_str())
            .field("git_ref", &self.git_ref)
            .field(
                "auth",
                &match self.auth {
                    Auth::Token(_) => "token",
                    Auth::App(_) => "github app",
                },
            )
            .field("token", &Secret::new(""))
            .finish()
    }
}

impl GithubWorkflowDispatcher {
    /// `repo` is `owner/name`. The pieces that go into the URL are checked here, once, from
    /// operator configuration; nothing a person types ever reaches the URL.
    ///
    /// The client reads the proxy environment (`HTTPS_PROXY`, `NO_PROXY`) like the model
    /// clients do, does not follow redirects (the token must go to the configured host only)
    /// and gives up after ten seconds.
    pub fn new(
        repo: &str,
        workflow: &str,
        git_ref: &str,
        api: &str,
        token: &Secret,
    ) -> Result<Self, DispatchConfigError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| DispatchConfigError::Client)?;
        Self::with_client(client, repo, workflow, git_ref, api, token)
    }

    /// [`Self::new`] over a client the host built (tests use one that skips the proxy).
    pub fn with_client(
        client: reqwest::Client,
        repo: &str,
        workflow: &str,
        git_ref: &str,
        api: &str,
        token: &Secret,
    ) -> Result<Self, DispatchConfigError> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| DispatchConfigError::Token)?;
        auth.set_sensitive(true);
        if token.expose().trim().is_empty() {
            return Err(DispatchConfigError::Token);
        }
        Self::build(client, repo, workflow, git_ref, api, |_, _, _| {
            Ok(Auth::Token(auth))
        })
    }

    /// Like [`Self::new`], but each dispatch uses an installation token of `app`, limited to
    /// this repository and to `actions: write`. The App must be installed on the repository
    /// with Actions write.
    pub fn new_with_app(
        repo: &str,
        workflow: &str,
        git_ref: &str,
        api: &str,
        app: GithubApp,
    ) -> Result<Self, DispatchConfigError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| DispatchConfigError::Client)?;
        Self::with_client_and_app(client, repo, workflow, git_ref, api, app)
    }

    /// [`Self::new_with_app`] over a client the host built.
    pub fn with_client_and_app(
        client: reqwest::Client,
        repo: &str,
        workflow: &str,
        git_ref: &str,
        api: &str,
        app: GithubApp,
    ) -> Result<Self, DispatchConfigError> {
        Self::build(client, repo, workflow, git_ref, api, |base, owner, name| {
            Ok(Auth::App(Box::new(AppTokens::new(app, base, owner, name)?)))
        })
    }

    fn build(
        client: reqwest::Client,
        repo: &str,
        workflow: &str,
        git_ref: &str,
        api: &str,
        auth: impl FnOnce(&Url, &str, &str) -> Result<Auth, DispatchConfigError>,
    ) -> Result<Self, DispatchConfigError> {
        let (owner, name) = repo.split_once('/').ok_or(DispatchConfigError::Repo)?;
        if !name_part(owner) || !name_part(name) {
            return Err(DispatchConfigError::Repo);
        }
        if !workflow_file(workflow) {
            return Err(DispatchConfigError::Workflow);
        }
        if !ref_name(git_ref) {
            return Err(DispatchConfigError::Ref);
        }
        let base = api_base(api)?;
        let mut url = base.clone();
        url.path_segments_mut()
            .map_err(|_| DispatchConfigError::Api)?
            .pop_if_empty()
            .extend([
                "repos",
                owner,
                name,
                "actions",
                "workflows",
                workflow,
                "dispatches",
            ]);
        let auth = auth(&base, owner, name)?;
        Ok(Self {
            url,
            git_ref: git_ref.to_owned(),
            auth,
            client,
        })
    }
}

#[async_trait]
impl ChangeDispatcher for GithubWorkflowDispatcher {
    async fn dispatch(&self, request: &DispatchRequest) -> Result<(), DispatchError> {
        // The title, description and route were typed by a person and will be read by an
        // agent. They travel as JSON string values, byte for byte, and nowhere else: not in
        // the ref, the URL, the workflow file name or a header. The URL and ref come from
        // operator configuration, checked when this dispatcher was built.
        let body = json!({
            "ref": self.git_ref,
            "inputs": {
                "request_id": request.request_id,
                "title": request.title,
                "description": request.description,
                // Workflow inputs are strings: no route is the empty string.
                "route": request.route.as_deref().unwrap_or(""),
                "action": request.action.as_str(),
                "lane": request.lane.as_str(),
                "iteration": request.iteration.to_string(),
                "plan": request.plan,
                "follow_up": request.follow_up,
                "pointed": request.pointed,
            },
        });
        let auth = match &self.auth {
            Auth::Token(header) => header.clone(),
            Auth::App(tokens) => tokens.header(&self.client).await?,
        };
        let sent = self
            .client
            .post(self.url.clone())
            .header(AUTHORIZATION, auth)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header(USER_AGENT, "ko-server")
            .json(&body)
            .send()
            .await;
        match sent {
            // The response body is never read: it could say anything.
            Ok(response) if response.status().is_success() => Ok(()),
            Ok(response) => {
                let status = response.status().as_u16();
                tracing::warn!(status, "change request dispatch refused");
                if status == 401
                    && let Auth::App(tokens) = &self.auth
                {
                    // The kept token is no good: the next dispatch makes a new one.
                    tokens.forget().await;
                }
                Err(DispatchError::Refused(status))
            }
            Err(e) => {
                // The error's text can name the URL; log only what kind of failure it was.
                tracing::warn!(
                    timeout = e.is_timeout(),
                    connect = e.is_connect(),
                    "change request dispatch failed"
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
}

pub(super) fn name_part(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.len() <= 100
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn workflow_file(s: &str) -> bool {
    name_part(s) && (s.ends_with(".yml") || s.ends_with(".yaml"))
}

fn ref_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains("..")
        && !s.contains("//")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/'))
}

fn api_base(api: &str) -> Result<Url, DispatchConfigError> {
    let url = Url::parse(api.trim()).map_err(|_| DispatchConfigError::Api)?;
    let loopback = match url.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(DispatchConfigError::Api),
    };
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback);
    if !scheme_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(DispatchConfigError::Api);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn build(repo: &str, workflow: &str, r: &str, api: &str) -> Result<(), DispatchConfigError> {
        GithubWorkflowDispatcher::new(repo, workflow, r, api, &Secret::new("tok")).map(|_| ())
    }

    #[test]
    fn settings_are_checked() {
        let ok = (
            "acme/app",
            "dev-request.yml",
            "main",
            "https://api.github.com",
        );
        assert_eq!(build(ok.0, ok.1, ok.2, ok.3), Ok(()));
        for bad in [
            "acme",
            "acme/",
            "/app",
            "a/b/c",
            "acme/..",
            "ac me/app",
            "acme/a?b",
        ] {
            assert_eq!(
                build(bad, ok.1, ok.2, ok.3),
                Err(DispatchConfigError::Repo),
                "{bad}"
            );
        }
        for bad in ["dev-request", "../x.yml", "a/b.yml", "x.yml?a=b", ""] {
            assert_eq!(
                build(ok.0, bad, ok.2, ok.3),
                Err(DispatchConfigError::Workflow),
                "{bad}"
            );
        }
        for bad in ["", "a b", "../x", "a..b", "main\n", "/x"] {
            assert_eq!(
                build(ok.0, ok.1, bad, ok.3),
                Err(DispatchConfigError::Ref),
                "{bad:?}"
            );
        }
        for bad in [
            "http://api.github.com",
            "https://user:pw@api.github.com",
            "https://api.github.com/?a=b",
            "ftp://x",
            "not a url",
        ] {
            assert_eq!(
                build(ok.0, ok.1, ok.2, bad),
                Err(DispatchConfigError::Api),
                "{bad}"
            );
        }
        assert_eq!(
            build(ok.0, ok.1, "refs/heads/dev", "http://127.0.0.1:9"),
            Ok(())
        );
        assert_eq!(
            GithubWorkflowDispatcher::new(ok.0, ok.1, ok.2, ok.3, &Secret::new("")).map(|_| ()),
            Err(DispatchConfigError::Token)
        );
        assert_eq!(
            GithubWorkflowDispatcher::new(ok.0, ok.1, ok.2, ok.3, &Secret::new("a\nb")).map(|_| ()),
            Err(DispatchConfigError::Token)
        );
    }

    #[test]
    fn the_url_keeps_an_enterprise_prefix() {
        let d = GithubWorkflowDispatcher::new(
            "acme/app",
            "dev-request.yml",
            "main",
            "https://ghe.example.com/api/v3/",
            &Secret::new("s3cr3t-value"),
        )
        .unwrap();
        assert_eq!(
            d.url.as_str(),
            "https://ghe.example.com/api/v3/repos/acme/app/actions/workflows/dev-request.yml/dispatches"
        );
        assert!(!format!("{d:?}").contains("s3cr3t"));
    }
}
