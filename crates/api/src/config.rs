//! Assembling a runtime from the process environment (spec 0048), shared by `ko-server` and
//! `ko-server-omnigraph` so the two read the same variables and behave the same.
//!
//! - `KO_DATABASE_URL`: Postgres for the tenant registry, the usage meter, cookie sessions and
//!   the job queue; migrations run at start. Unset: the backend's own registry (a file or
//!   memory), an in-memory meter, memory sessions and a memory queue.
//! - `KO_VAULT_DIR` and `KO_MASTER_KEY` (base64 of 32 bytes): a directory vault under a local
//!   key. Both or neither. Neither, with no dev token, is an error: production never keeps
//!   secrets in memory.
//! - `KO_EMBEDDINGS_BASE_URL`, `KO_EMBEDDINGS_MODEL`, `KO_EMBEDDINGS_DIMENSIONS`, and the key as
//!   `KO_EMBEDDINGS_KEY_NAME` (the name of the variable that holds it) or `KO_EMBEDDINGS_API_KEY`:
//!   turn the semantic index on.
//! - `KO_INDEX_DIR`: a directory for the text search index (ADR 0017), one subdirectory per tenant,
//!   created if missing and rebuilt from the graph when absent. Unset: the index lives in memory
//!   and is rebuilt after a restart. Search is always served through the text index at the head
//!   of `main`; the directory only decides where it lives.
//! - `KO_STT_BASE_URL`, `KO_STT_MODEL`, `KO_TTS_BASE_URL`, `KO_TTS_MODEL` (each pair together),
//!   their keys as `KO_STT_KEY_NAME` / `KO_STT_API_KEY` and `KO_TTS_KEY_NAME` / `KO_TTS_API_KEY`,
//!   `KO_TTS_VOICE` (default `alloy`) and `KO_STT_SELF_HOSTED` / `KO_TTS_SELF_HOSTED` (`1`):
//!   speech for voice interviews.
//! - `KO_QUOTA_QUESTIONS_PER_DAY`, `KO_QUOTA_TOKENS_PER_DAY`, `KO_QUOTA_STORAGE_BYTES`: see
//!   [`crate::Quotas`].
//! - `KO_SLACK_SIGNING_SECRET`, `KO_SLACK_BOT_TOKEN`, optional `KO_SLACK_API_BASE`: mount the
//!   Slack routes.
//! - `KO_MAX_RUNS_PER_PERSON` (1 to 20, default 3): answers one person may have running at once
//!   (spec 0229); see [`crate::max_runs_from`].
//! - `KO_ERASURE_PURGE_DAYS` (1 to 365, default 30): days within which the text of an erased item
//!   is purged from stored history and every older backup must have expired (ADR 0014).
//! - `KO_DEV_ACCESS` (`tenant-slug:email,...`), `KO_DEV_REPO` (`owner/name`), `KO_DEV_WORKFLOW`
//!   (default `dev-request.yml`), `KO_DEV_REF` (default `main`), `KO_DEV_GITHUB_API` (default
//!   `https://api.github.com`) and `KO_DEV_APP_ID` with `KO_DEV_APP_PRIVATE_KEY` (a GitHub App)
//!   or `KO_DEV_DISPATCH_TOKEN`: dev access and change requests (spec 0097); see [`dev_from`]. All unset: no one has dev access. `KO_DEV_CALLBACK_SECRET` (at
//!   least 32 characters; needs `KO_DEV_REPO`) turns on the CI result callback and
//!   `KO_UI_CANARY_DIR` the canary UI bundles (spec 0100).
//! - `KO_MAIL_PROVIDER` (`resend`), `KO_MAIL_API_KEY`, `KO_MAIL_FROM` (the sender) and `KO_PUBLIC_URL`
//!   (the origin of the link): turn on sign-in by emailed link (spec 0208; read by
//!   `SignIn::from_env`). `KO_APP_URL` (an https URL): where the app is served from when that is
//!   not this server (the static front end in docs/DEPLOY-EDGE.md); its cookie requests pass the cross-site
//!   check and mailed links open it. `KO_BOOTSTRAP_ADMIN_EMAIL`: the first admin member (read by `serve_with`).
//!   With `KO_DATABASE_URL` the one-time links are kept in Postgres beside the sessions.
//! - `KO_ALLOW_PRIVATE_MODEL_HOSTS`: see `ko_control::HostPolicy`.
//! - `KO_TENANT_MODEL_EGRESS` (`direct`, the default, or `proxy`): how a tenant's own model URL
//!   leaves the deployment. `proxy` sends it through `HTTPS_PROXY` (honouring `NO_PROXY`), which
//!   looks the name up again, so the address pin does not hold; see `ko_control::TenantEgress`.
//!   `proxy` without `HTTPS_PROXY`/`ALL_PROXY`, or any other value, is a startup error.
//! - `KO_MODEL_MAX_CONCURRENCY` (1 to 32, default 8): most chat calls in flight at once to one
//!   model; a 429 from the provider lowers it for a while (see `ko_models::RateLimiter`).
//! - `KO_MODEL_THINKING` (`on` or `off`, with `KO_PROVIDER=openai` on a server other than
//!   OpenAI's): sent as the provider's `thinking` switch. glm-5.4 with thinking on can spend
//!   its whole output limit on reasoning; `off` is recommended there.
//!
//! Secrets are read here and never logged; error messages name a variable, never its value.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_auth::{MagicTokens, PgMagicTokens, Secret, Session, SessionError, SessionId, SessionStore};
use ko_control::{HostPolicy, MemoryMeter, MemorySecrets, Meter, SecretStore, TenantRegistry};
use ko_control_pg::{JsonJobQueue, PgMeter, PgQueue, PgRegistry, PgSessions, PgTickets};
use ko_index::MemoryIndex;
use ko_kernel::TenantId;
use ko_models::{
    Embedder, ModelSet, OpenAiCompatEmbedder, OpenAiCompatStt, OpenAiCompatTts, RetryPolicy,
};
use ko_policy::PolicySet;
use ko_skills::ActionRegistry;
use ko_slack::{SlackConfig, SlackPost, SlackSurface};
use ko_store::Store;
use ko_vault::{DirBlobs, LocalKms, Vault};
use ko_worker::{
    ChatRetry, Enqueued, FixedModels, Job, JobQueue, MemoryQueue, NoConnectors, QueueError,
    QueuedJob, Runtime, RuntimeParts, TenantModels, VaultSecrets,
};

use crate::ApiExtras;
use crate::download::{MemoryTickets, PgTicketStore, TicketStore};
use crate::quota::Quotas;

/// A configuration problem, as a message that names a variable and never a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

fn err(message: impl Into<String>) -> ConfigError {
    ConfigError(message.into())
}

/// A lookup of variables that treats blank as unset.
fn lookup<'a>(get: &'a dyn Fn(&str) -> Option<String>) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| get(name).filter(|v| !v.trim().is_empty())
}

/// The process environment as a lookup.
pub fn env_lookup(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

// ---------------------------------------------------------------- vault

/// The vault the environment asks for.
///
/// `KO_VAULT_DIR` and `KO_MASTER_KEY` together give a durable vault. With neither: a start with
/// a dev token (`dev_token`) gets an in-memory vault when the graphs are in memory too
/// (`persistent` false, so nothing outlives the process) and no vault when they are persistent
/// (a throwaway key would make every sealed source unreadable after a restart); a start
/// without a dev token is an error.
pub fn vault_from(
    get: &dyn Fn(&str) -> Option<String>,
    dev_token: bool,
    persistent: bool,
) -> Result<Option<Arc<Vault>>, ConfigError> {
    let get = lookup(get);
    match (get("KO_VAULT_DIR"), get("KO_MASTER_KEY")) {
        (Some(dir), Some(key)) => {
            let kms = LocalKms::from_base64(key.trim()).map_err(|_| {
                err("KO_MASTER_KEY is not valid: it must be the base64 of 32 random bytes")
            })?;
            let blobs = DirBlobs::open(&dir)
                .map_err(|_| err("KO_VAULT_DIR cannot be opened as a vault directory"))?;
            Ok(Some(Arc::new(Vault::new(Arc::new(kms), Arc::new(blobs)))))
        }
        (Some(_), None) => Err(err("KO_VAULT_DIR is set but KO_MASTER_KEY is not")),
        (None, Some(_)) => Err(err("KO_MASTER_KEY is set but KO_VAULT_DIR is not")),
        (None, None) if !dev_token => Err(err(
            "KO_VAULT_DIR and KO_MASTER_KEY are not set: without a dev token the server will not \
             keep secrets and sealed sources in memory; set both",
        )),
        (None, None) if persistent => {
            tracing::warn!(
                "no vault configured (dev start): sources are stored unsealed and erasure is \
                 unavailable; set KO_VAULT_DIR and KO_MASTER_KEY"
            );
            Ok(None)
        }
        (None, None) => {
            tracing::warn!("no vault configured (dev start): using an in-memory vault");
            Ok(Some(Arc::new(Vault::in_memory())))
        }
    }
}

// ---------------------------------------------------------------- queue over Postgres

/// The worker's [`JobQueue`] over a [`JsonJobQueue`] (the Postgres queue): jobs are stored as
/// JSON next to their tenant.
///
/// A queue that cannot take a job says so (`QueueError`, which the API turns into a 503) with a
/// fixed message; the backend's error is only logged. Reads that fail are logged and look like
/// an empty queue: the worker simply finds nothing to do until the database is back.
#[derive(Clone)]
pub struct PgJobQueue {
    inner: Arc<dyn JsonJobQueue>,
}

impl PgJobQueue {
    pub fn new(inner: Arc<dyn JsonJobQueue>) -> Self {
        Self { inner }
    }
}

impl std::fmt::Debug for PgJobQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PgJobQueue")
    }
}

fn to_job(value: &ko_control_pg::QueuedValue) -> Option<QueuedJob> {
    let job: Job = serde_json::from_value(value.job.clone()).ok()?;
    Some(QueuedJob {
        id: value.id,
        job,
        attempts: value.attempts,
    })
}

#[async_trait]
impl JobQueue for PgJobQueue {
    async fn enqueue(&self, job: Job) -> Result<u64, QueueError> {
        let tenant = job.tenant();
        let value = serde_json::to_value(&job)
            .map_err(|_| QueueError::Unavailable("the job could not be encoded".to_owned()))?;
        // A job with a time (spec 0164) is stored with it; every other job goes the way it
        // always did.
        let queued = match job.not_before() {
            Some(due) => {
                self.inner
                    .enqueue_at(tenant, job.kind(), value, Some(due))
                    .await
            }
            None => self.inner.enqueue(tenant, value).await,
        };
        queued.map_err(|e| {
            tracing::error!(error = %e, "job queue enqueue failed");
            QueueError::Unavailable("the job queue is not reachable".to_owned())
        })
    }

    async fn enqueue_once(&self, job: Job) -> Result<Enqueued, QueueError> {
        let tenant = job.tenant();
        let value = serde_json::to_value(&job)
            .map_err(|_| QueueError::Unavailable("the job could not be encoded".to_owned()))?;
        match self
            .inner
            .enqueue_once(tenant, job.kind(), value, job.not_before())
            .await
        {
            Ok((id, true)) => Ok(Enqueued::Added(id)),
            Ok((id, false)) => Ok(Enqueued::AlreadyWaiting(id)),
            Err(e) => {
                tracing::error!(error = %e, "job queue enqueue failed");
                Err(QueueError::Unavailable(
                    "the job queue is not reachable".to_owned(),
                ))
            }
        }
    }

    /// [`JobQueue::next_for`] at the worker's clock: a job with a time that has not come is
    /// passed over (spec 0164).
    async fn next_for_at(&self, tenants: &[TenantId], now: DateTime<Utc>) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next_for_at(tenants, now).await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = to_job(&leased) {
                return Some(job);
            }
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    /// The lane's lease with the refresh rules of the Postgres queue (spec 0180), decoded as
    /// `next_for_at` decodes.
    async fn next_lane_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next_lane_for_at(tenants, now).await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = to_job(&leased) {
                return Some(job);
            }
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    /// A due pack refresh, leased whatever the tenant's lane is doing, under the Postgres
    /// queue's one-refresh and erasure rules (spec 0180).
    async fn next_refresh_for_at(
        &self,
        tenants: &[TenantId],
        now: DateTime<Utc>,
    ) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next_refresh_for_at(tenants, now).await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = to_job(&leased) {
                return Some(job);
            }
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    async fn has_unfinished_due(&self, tenant: TenantId, now: DateTime<Utc>) -> bool {
        self.inner
            .has_unfinished_due(tenant, now)
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, "job queue unfinished check failed");
                false
            })
    }

    async fn next(&self) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next().await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = to_job(&leased) {
                return Some(job);
            }
            // A payload this build cannot read (written by another version): fail it so it
            // is dead-lettered after its attempts instead of blocking the queue.
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    /// Only the jobs of tenants the caller serves (spec 0075); see `SharedJobQueue`, which
    /// this replaces as the queue the servers use so that `take_waiting` and `abandon` reach
    /// the Postgres queue (spec 0111).
    async fn next_for(&self, tenants: &[TenantId]) -> Option<QueuedJob> {
        loop {
            let leased = match self.inner.next_for(tenants).await {
                Ok(Some(v)) => v,
                Ok(None) => return None,
                Err(e) => {
                    tracing::error!(error = %e, "job queue lease failed");
                    return None;
                }
            };
            if let Some(job) = to_job(&leased) {
                return Some(job);
            }
            tracing::error!(job = leased.id, "undecodable job payload");
            if let Err(e) = self
                .inner
                .failed(leased.id, "undecodable job".to_owned())
                .await
            {
                tracing::error!(error = %e, "job queue fail failed");
                return None;
            }
        }
    }

    async fn waiting_outside(&self, tenants: &[TenantId]) -> Vec<QueuedJob> {
        match self.inner.waiting_outside(tenants).await {
            Ok(rows) => rows.iter().filter_map(to_job).collect(),
            Err(e) => {
                tracing::error!(error = %e, "job queue waiting list failed");
                Vec::new()
            }
        }
    }

    async fn take_waiting(
        &self,
        tenant: TenantId,
        max: usize,
        pick: &(dyn for<'j> Fn(&'j Job) -> bool + Send + Sync),
    ) -> Vec<QueuedJob> {
        // A payload this build cannot read is never picked: it is left for `next_for`, which
        // dead-letters it.
        let on_value = |value: &serde_json::Value| {
            serde_json::from_value::<Job>(value.clone())
                .map(|job| pick(&job))
                .unwrap_or(false)
        };
        match self.inner.take_waiting(tenant, max, &on_value).await {
            Ok(rows) => rows.iter().filter_map(to_job).collect(),
            Err(e) => {
                tracing::error!(error = %e, "job queue take_waiting failed");
                Vec::new()
            }
        }
    }

    fn abandon(&self, id: u64) {
        self.inner.abandon(id);
    }

    async fn heartbeat(&self, id: u64) {
        if let Err(e) = self.inner.heartbeat(id).await {
            tracing::warn!(job = id, error = %e, "job lease heartbeat failed");
        }
    }

    fn heartbeat_every(&self) -> Option<Duration> {
        self.inner.heartbeat_every()
    }

    async fn done(&self, id: u64) {
        if let Err(e) = self.inner.done(id).await {
            tracing::error!(error = %e, "job queue done failed");
        }
    }

    async fn failed(&self, id: u64, error: String) {
        if let Err(e) = self.inner.failed(id, error).await {
            tracing::error!(error = %e, "job queue fail failed");
        }
    }

    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        match self.inner.dead().await {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|(v, e)| to_job(&v).map(|j| (j, e)))
                .collect(),
            Err(e) => {
                tracing::error!(error = %e, "job queue dead list failed");
                Vec::new()
            }
        }
    }

    async fn pending(&self) -> usize {
        self.inner.pending().await.unwrap_or_else(|e| {
            tracing::error!(error = %e, "job queue pending count failed");
            0
        })
    }

    async fn unfinished(&self) -> Vec<QueuedJob> {
        match self.inner.unfinished().await {
            Ok(rows) => rows.iter().filter_map(to_job).collect(),
            Err(e) => {
                tracing::error!(error = %e, "job queue unfinished list failed");
                Vec::new()
            }
        }
    }

    async fn has_unfinished(&self, tenant: TenantId) -> bool {
        self.inner.has_unfinished(tenant).await.unwrap_or_else(|e| {
            tracing::error!(error = %e, "job queue unfinished check failed");
            false
        })
    }
}

// ---------------------------------------------------------------- speech, embeddings, slack

fn key_of(get: &dyn Fn(&str) -> Option<String>, prefix: &str) -> Option<String> {
    match get(&format!("{prefix}_KEY_NAME")) {
        Some(name) => get(name.trim()),
        None => get(&format!("{prefix}_API_KEY")),
    }
}

/// Adds speech providers from `KO_STT_*` and `KO_TTS_*` to `models`. A provider needs both its
/// base URL and its model; with neither it is off; with one only, that is an error.
/// `KO_STT_LOCAL_MODEL` (a whisper.cpp model file, spec 0213) takes precedence over the `KO_STT_*`
/// pair when this server can use it (see `crate::speech::local_stt`).
pub fn with_speech(
    get: &dyn Fn(&str) -> Option<String>,
    mut models: ModelSet,
) -> Result<ModelSet, ConfigError> {
    let get = lookup(get);
    let local = get("KO_STT_LOCAL_MODEL").and_then(|p| crate::speech::local_stt(&p));
    for (prefix, label) in [("KO_STT", "speech-to-text"), ("KO_TTS", "text-to-speech")] {
        if prefix == "KO_STT"
            && let Some(local) = &local
        {
            models.stt = Some(local.clone());
            continue;
        }
        let base = get(&format!("{prefix}_BASE_URL"));
        let model = get(&format!("{prefix}_MODEL"));
        let (base, model) = match (base, model) {
            (None, None) => continue,
            (Some(b), Some(m)) => (b, m),
            _ => {
                return Err(err(format!(
                    "{prefix}_BASE_URL and {prefix}_MODEL must be set together ({label})"
                )));
            }
        };
        let key = key_of(&get, prefix);
        let self_hosted = get(&format!("{prefix}_SELF_HOSTED")).as_deref() == Some("1");
        if prefix == "KO_STT" {
            models.stt = Some(Arc::new(
                OpenAiCompatStt::new(base, key, model).self_hosted(self_hosted),
            ));
        } else {
            let mut tts = OpenAiCompatTts::new(base, key, model).self_hosted(self_hosted);
            if let Some(voice) = get("KO_TTS_VOICE") {
                tts = tts.with_voice(voice.trim().to_owned());
            }
            models.tts = Some(Arc::new(tts));
        }
    }
    Ok(models)
}

/// The semantic index and the embedder that fills it.
pub type IndexParts = (Arc<MemoryIndex>, Arc<dyn Embedder>);

/// The text index from `KO_INDEX_DIR`: on disk under that directory (a subdirectory per tenant),
/// or in memory when it is unset or empty. The flag says whether it is on disk. The path is never
/// logged or put in an error.
pub fn text_index_from(
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<(Arc<dyn ko_index::TextIndex>, bool), ConfigError> {
    match get("KO_INDEX_DIR").map(|d| d.trim().to_owned()) {
        Some(dir) if !dir.is_empty() => {
            let index = ko_index::TantivyTextIndex::open(std::path::Path::new(&dir))
                .map_err(|_| err("KO_INDEX_DIR cannot be created or opened"))?;
            Ok((Arc::new(index), true))
        }
        _ => Ok((Arc::new(ko_index::TantivyTextIndex::in_memory()), false)),
    }
}

/// The embedding index and its embedder from `KO_EMBEDDINGS_*`, or `None` when unset.
pub fn index_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<IndexParts>, ConfigError> {
    let get = lookup(get);
    let base = get("KO_EMBEDDINGS_BASE_URL");
    let model = get("KO_EMBEDDINGS_MODEL");
    let (base, model) = match (base, model) {
        (None, None) => return Ok(None),
        (Some(b), Some(m)) => (b, m),
        _ => {
            return Err(err(
                "KO_EMBEDDINGS_BASE_URL and KO_EMBEDDINGS_MODEL must be set together",
            ));
        }
    };
    let dimensions = get("KO_EMBEDDINGS_DIMENSIONS")
        .ok_or_else(|| err("KO_EMBEDDINGS_DIMENSIONS is not set: the index needs the vector size"))?
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|d| (1..=16_384).contains(d))
        .ok_or_else(|| err("KO_EMBEDDINGS_DIMENSIONS must be a whole number from 1 to 16384"))?;
    let key = key_of(&get, "KO_EMBEDDINGS");
    let self_hosted = get("KO_EMBEDDINGS_SELF_HOSTED").as_deref() == Some("1");
    let embedder: Arc<dyn Embedder> =
        Arc::new(OpenAiCompatEmbedder::new(base, key, model, dimensions).self_hosted(self_hosted));
    Ok(Some((Arc::new(MemoryIndex::new()), embedder)))
}

/// `KO_TENANT_MODEL_EGRESS` with the proxy variables, checked at startup. The calls read the
/// same variables themselves (`TenantEgress::from_env`), so a value refused here never runs.
pub fn tenant_egress_from(
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<ko_control::TenantEgress, ConfigError> {
    let get = lookup(get);
    ko_control::TenantEgress::from_values(
        get("KO_TENANT_MODEL_EGRESS").as_deref(),
        get("HTTPS_PROXY")
            .or_else(|| get("https_proxy"))
            .or_else(|| get("ALL_PROXY"))
            .or_else(|| get("all_proxy"))
            .as_deref(),
        get("NO_PROXY").or_else(|| get("no_proxy")).as_deref(),
    )
    .map_err(|e| err(e.to_string()))
}

/// Dev access and CI dispatch from the environment (specs 0097, 0220 to 0223), checked at
/// startup.
///
/// `KO_DEV_ACCESS` is the operator's list of engineers (blank or unset: nobody) and
/// `KO_DEV_OPERATORS` the list of who edits the in-app access list. `KO_DEV_REPO` turns dispatch
/// on and then needs either `KO_DEV_APP_ID` with `KO_DEV_APP_PRIVATE_KEY` (a GitHub App installed
/// on the repository with Actions write; preferred) or `KO_DEV_DISPATCH_TOKEN`, a token that can
/// only dispatch that workflow.
/// Without `KO_DEV_REPO`, approved requests stay saved and nobody builds them. Limits:
/// `KO_DEV_MAX_RUNNING` (1 to 5, default 1), `KO_DEV_RUNS_PER_PERSON_MONTH` (0 to 1000, default
/// 10), `KO_DEV_RUNS_PER_MONTH` (0 to 10000, default 40), `KO_DEV_RUN_STALE_MINUTES` (10 to
/// 1440, default 240), `KO_DEV_SHAPES_PER_PERSON_DAY` (0 to 1000, default 30),
/// `KO_DEV_CANARY_KEEP` (1 to 100, default 10), `KO_MIN_FREE_MB` (default 300).
/// `KO_DEV_SHAPING` is `off` (the default here) or `on`; the model is attached in [`assemble`].
/// Dev notifications are mailed when the sign-in mailer (`KO_MAIL_*`) and `KO_PUBLIC_URL` are
/// set. Errors name a variable or an entry's position, never a value.
pub fn dev_from(get: &dyn Fn(&str) -> Option<String>) -> Result<crate::DevSettings, ConfigError> {
    let get = lookup(get);
    let access = match get("KO_DEV_ACCESS") {
        Some(raw) => crate::DevAccess::parse(&raw).map_err(|e| err(e.to_string()))?,
        None => crate::DevAccess::none(),
    };
    let operators = match get("KO_DEV_OPERATORS") {
        Some(raw) => crate::DevAccess::parse_named(&raw, "KO_DEV_OPERATORS")
            .map_err(|e| err(e.to_string()))?,
        None => crate::DevAccess::none(),
    };
    // A member whose address was changed by the operator keeps what the lists give them (0237).
    let (access, operators) = match crate::WorkspaceSettings::from_lookup(&get) {
        Ok(Some(crate::WorkspaceSettings {
            bootstrap_slug: slug,
            admin_email: from,
            move_to: Some(to),
            ..
        })) => (
            access.with_moved(&slug, &from, &to),
            operators.with_moved(&slug, &from, &to),
        ),
        _ => (access, operators),
    };
    let number = |name: &str, min: u64, max: u64, default: u64| -> Result<u64, ConfigError> {
        match get(name) {
            None => Ok(default),
            Some(raw) => raw
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| err(format!("{name} must be a whole number from {min} to {max}"))),
        }
    };
    let as_u32 = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    let limits = crate::DevLimits {
        max_running: as_u32(number("KO_DEV_MAX_RUNNING", 1, 5, 1)?),
        runs_per_person: as_u32(number("KO_DEV_RUNS_PER_PERSON_MONTH", 0, 1_000, 10)?),
        runs_per_month: as_u32(number("KO_DEV_RUNS_PER_MONTH", 0, 10_000, 40)?),
        stale_minutes: i64::try_from(number("KO_DEV_RUN_STALE_MINUTES", 10, 1_440, 240)?)
            .unwrap_or(240),
        shapes_per_day: as_u32(number("KO_DEV_SHAPES_PER_PERSON_DAY", 0, 1_000, 30)?),
        canary_keep: usize::try_from(number("KO_DEV_CANARY_KEEP", 1, 100, 10)?).unwrap_or(10),
        min_free_mb: number("KO_MIN_FREE_MB", 0, 1_000_000, 300)?,
    };
    match get("KO_DEV_SHAPING").as_deref().map(str::trim) {
        None | Some("off" | "on") => {}
        Some(_) => return Err(err("KO_DEV_SHAPING must be on or off")),
    }
    let mut settings = crate::DevSettings::new(access)
        .with_operators(operators)
        .with_limits(limits);
    if let Some(dir) = get("KO_UI_CANARY_DIR") {
        let dir = crate::CanaryDir::open(std::path::Path::new(dir.trim()))
            .map_err(|e| err(e.to_string()))?;
        settings = settings.with_canary_dir(dir);
    }
    if let Some((mailer, origin)) = dev_mailer(&get) {
        settings = settings.with_mailer(mailer, &origin);
    }
    let Some(repo) = get("KO_DEV_REPO") else {
        if get("KO_DEV_CALLBACK_SECRET").is_some() {
            return Err(err(crate::CallbackConfigError::Repo.to_string()));
        }
        return Ok(settings);
    };
    if let Some(secret) = get("KO_DEV_CALLBACK_SECRET") {
        let callback = crate::CallbackConfig::new(Secret::new(secret), repo.trim())
            .map_err(|e| err(e.to_string()))?;
        settings = settings.with_callback(callback);
    }
    let workflow = get("KO_DEV_WORKFLOW").unwrap_or_else(|| "dev-request.yml".to_owned());
    let git_ref = get("KO_DEV_REF").unwrap_or_else(|| "main".to_owned());
    let api = get("KO_DEV_GITHUB_API").unwrap_or_else(|| "https://api.github.com".to_owned());
    // A GitHub App when both of its values are set; else the fixed token. Half an App is an
    // error, so a typo does not quietly fall back to an old token.
    let dispatcher = match (get("KO_DEV_APP_ID"), get("KO_DEV_APP_PRIVATE_KEY")) {
        (Some(id), Some(key)) => {
            let app =
                crate::GithubApp::new(&id, &Secret::new(key)).map_err(|e| err(e.to_string()))?;
            crate::GithubWorkflowDispatcher::new_with_app(
                repo.trim(),
                workflow.trim(),
                git_ref.trim(),
                api.trim(),
                app,
            )
        }
        (Some(_), None) => return Err(err(crate::DispatchConfigError::AppKey.to_string())),
        (None, Some(_)) => return Err(err(crate::DispatchConfigError::AppId.to_string())),
        (None, None) => {
            let token = get("KO_DEV_DISPATCH_TOKEN")
                .map(Secret::new)
                .ok_or_else(|| err(crate::DispatchConfigError::Token.to_string()))?;
            crate::GithubWorkflowDispatcher::new(
                repo.trim(),
                workflow.trim(),
                git_ref.trim(),
                api.trim(),
                &token,
            )
        }
    }
    .map_err(|e| err(e.to_string()))?;
    Ok(settings.with_dispatcher(Arc::new(dispatcher)))
}

/// The sign-in mailer for dev notifications, when `KO_MAIL_PROVIDER=resend`, its key and
/// sender, and `KO_PUBLIC_URL` (an http(s) origin) are all set. The sign-in settings check
/// these values at start; here a missing one only means no dev mail.
fn dev_mailer(get: &dyn Fn(&str) -> Option<String>) -> Option<(Arc<dyn ko_auth::Mailer>, String)> {
    if !get("KO_MAIL_PROVIDER")?
        .trim()
        .eq_ignore_ascii_case("resend")
    {
        return None;
    }
    let key = get("KO_MAIL_API_KEY")?;
    let from = get("KO_MAIL_FROM")
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty() && f.len() <= 200 && !f.chars().any(char::is_control))?;
    let url = url::Url::parse(get("KO_PUBLIC_URL")?.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    let mailer = ko_auth::ResendMailer::new(Secret::new(key.trim()), from).ok()?;
    Some((Arc::new(mailer), origin))
}

/// How chat calls are retried and limited, from `KO_MODEL_MAX_CONCURRENCY` (1 to 32).
fn chat_retry_from(get: &dyn Fn(&str) -> Option<String>) -> Result<ChatRetry, ConfigError> {
    let mut retry = ChatRetry::default();
    if let Some(raw) = lookup(get)("KO_MODEL_MAX_CONCURRENCY") {
        let n = raw
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=32).contains(n))
            .ok_or_else(|| err("KO_MODEL_MAX_CONCURRENCY must be a whole number from 1 to 32"))?;
        retry.policy = RetryPolicy::default().with_max_concurrency(n);
    }
    Ok(retry)
}

/// Days within which an erasure's purge must have run and every backup taken before it must
/// have expired, from `KO_ERASURE_PURGE_DAYS` (1 to 365, default 30). A value outside that
/// range is an error rather than a quiet default: the number is a promise to the people erased.
pub fn erasure_purge_days_from(get: &dyn Fn(&str) -> Option<String>) -> Result<u32, ConfigError> {
    match lookup(get)("KO_ERASURE_PURGE_DAYS") {
        None => Ok(ko_graph::DEFAULT_PURGE_DAYS),
        Some(raw) => raw
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=365).contains(n))
            .ok_or_else(|| err("KO_ERASURE_PURGE_DAYS must be a whole number from 1 to 365")),
    }
}

/// Slack's configuration from `KO_SLACK_*`, or `None` when no signing secret is set.
pub fn slack_config_from(
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<SlackConfig>, ConfigError> {
    let get = lookup(get);
    let Some(signing) = get("KO_SLACK_SIGNING_SECRET") else {
        return Ok(None);
    };
    let token = get("KO_SLACK_BOT_TOKEN")
        .ok_or_else(|| err("KO_SLACK_BOT_TOKEN is not set: KO_SLACK_SIGNING_SECRET needs it"))?;
    let base = get("KO_SLACK_API_BASE").unwrap_or_else(|| "https://slack.com/api/".to_owned());
    let api_base = url::Url::parse(&base)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| err("KO_SLACK_API_BASE is not a valid http(s) URL"))?;
    Ok(Some(SlackConfig {
        signing_secret: Secret::new(signing),
        bot_token: Secret::new(token),
        api_base,
    }))
}

// ---------------------------------------------------------------- assembling

/// The registry, meter, job queue, cookie sessions and download tickets, from Postgres or from
/// memory.
type ControlPlane = (
    Arc<dyn TenantRegistry>,
    Arc<dyn Meter>,
    Arc<dyn JobQueue>,
    Option<Arc<dyn SessionStore>>,
    Arc<dyn TicketStore>,
);

/// The Postgres sessions, carrying the one-time sign-in links in the same database (spec 0208,
/// ADR 0022): a restart or a second process loses none and spends none twice.
struct SessionsWithLinks {
    sessions: PgSessions,
    links: Arc<PgMagicTokens>,
    /// The daily sign-in counts and personal MCP tokens (spec 0217, control-pg migration 7).
    counts: Arc<ko_control_pg::PgSignInCounts>,
    tokens: Arc<ko_control_pg::PgPersonalTokens>,
}

impl SessionsWithLinks {
    async fn new(pool: &ko_control_pg::PgPool) -> Result<Self, ConfigError> {
        let links = PgMagicTokens::new(pool.clone());
        links
            .ensure_schema()
            .await
            .map_err(|_| err("could not prepare the sign-in link table"))?;
        Ok(Self {
            sessions: PgSessions::new(pool.clone()),
            links: Arc::new(links),
            counts: Arc::new(ko_control_pg::PgSignInCounts::new(pool.clone())),
            tokens: Arc::new(ko_control_pg::PgPersonalTokens::new(pool.clone())),
        })
    }
}

#[async_trait::async_trait]
impl SessionStore for SessionsWithLinks {
    async fn create(
        &self,
        tenant: ko_kernel::TenantId,
        person: ko_kernel::PersonId,
    ) -> Result<SessionId, SessionError> {
        self.sessions.create(tenant, person).await
    }

    async fn get(&self, id: &SessionId) -> Result<Option<Session>, SessionError> {
        self.sessions.get(id).await
    }

    async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError> {
        self.sessions.revoke(id).await
    }

    async fn revoke_all_for(&self, person: ko_kernel::PersonId) -> Result<usize, SessionError> {
        self.sessions.revoke_all_for(person).await
    }

    fn magic_tokens(&self) -> Option<Arc<dyn MagicTokens>> {
        Some(self.links.clone())
    }

    fn sign_in_counts(&self) -> Option<Arc<dyn ko_auth::SignInCounts>> {
        Some(self.counts.clone())
    }

    fn personal_tokens(&self) -> Option<Arc<dyn ko_auth::PersonalTokens>> {
        Some(self.tokens.clone())
    }
}

/// What the host binary brings: where graphs and tenants live by default.
pub struct Backend {
    pub store: Arc<dyn Store>,
    /// The registry used when `KO_DATABASE_URL` is not set.
    pub registry: Arc<dyn TenantRegistry>,
    /// The graphs outlive the process (Omnigraph): decides what an unset vault means.
    pub persistent: bool,
}

/// Everything a host binary needs to serve.
pub struct Assembled {
    pub runtime: Runtime,
    /// Where sign-in keeps its secrets: the vault when there is one.
    pub secrets: Arc<dyn SecretStore>,
    /// Persistent cookie sessions when Postgres is configured.
    pub sessions: Option<Arc<dyn SessionStore>>,
    /// Quotas and the Slack routes, for `router_with` / `serve_with`.
    pub extras: ApiExtras,
    /// The embedding index is on.
    pub indexed: bool,
    /// Where the text index lives: on disk (`KO_INDEX_DIR`) or in memory. Search always goes
    /// through it; this is for the start-up log, which never names the path.
    pub text_index_on_disk: bool,
}

/// Builds the runtime from the environment (see the module docs). `dev_token` says whether a
/// dev bearer token is configured; `models` is the environment's default model set (speech
/// providers from `KO_STT_*` and `KO_TTS_*` are added to it).
pub async fn assemble(
    get: &dyn Fn(&str) -> Option<String>,
    backend: Backend,
    models: ModelSet,
    dev_token: bool,
) -> Result<Assembled, ConfigError> {
    let get_ = lookup(get);
    let vault = vault_from(get, dev_token, backend.persistent)?;
    let models = with_speech(get, models)?;
    let index = index_from(get)?;
    let (text_index, text_index_on_disk) = text_index_from(get)?;
    let quotas = Quotas::from_lookup(&get_).map_err(ConfigError)?;
    let slack_config = slack_config_from(get)?;
    let chat_retry = chat_retry_from(get)?;
    tenant_egress_from(get)?;
    let purge_days = erasure_purge_days_from(get)?;
    let max_runs = crate::runs::max_runs_from(&get_).map_err(err)?;
    let job_lease = crate::job_lease_from(get).map_err(err)?;
    let coalesce = crate::serve::ingest_coalesce_from(get).map_err(err)?;
    let pack_delay = crate::serve::pack_refresh_delay_from(get).map_err(err)?;
    let mut dev = dev_from(get)?;
    // The assistant of the shape step (spec 0221): the environment's own chat model, never a
    // tenant's, with the usual retries. Off unless `KO_DEV_SHAPING=on` (it costs model use).
    if get_("KO_DEV_SHAPING").as_deref().map(str::trim) == Some("on") {
        dev = dev.with_shaper(Arc::new(ko_models::ResilientChat::new(
            models.chat.clone(),
            chat_retry.policy,
        )));
    }

    let (registry, meter, queue, sessions, tickets): ControlPlane = match get_("KO_DATABASE_URL") {
        Some(url) => {
            let pool = ko_control_pg::connect(&url)
                .await
                .map_err(|_| err("cannot connect to KO_DATABASE_URL"))?;
            ko_control_pg::migrate(&pool)
                .await
                .map_err(|e| err(format!("database migrations failed: {e}")))?;
            tracing::info!(
                "control plane on Postgres: registry, meter, sessions, download tickets, job queue and change requests"
            );
            dev = dev.with_requests(Arc::new(crate::PgChangeRequests::new(
                ko_control_pg::PgDevRequests::new(pool.clone()),
            )));
            (
                Arc::new(PgRegistry::new(pool.clone())),
                Arc::new(PgMeter::new(pool.clone())),
                // Leases only jobs of tenants this process can serve (spec 0075).
                // `PgJobQueue` filters by tenant like `SharedJobQueue` and also coalesces,
                // gives jobs back and keeps leases alive.
                Arc::new(PgJobQueue::new(Arc::new(PgQueue::with_lease(
                    pool.clone(),
                    job_lease,
                )))),
                Some(Arc::new(SessionsWithLinks::new(&pool).await?)),
                Arc::new(PgTicketStore::new(PgTickets::new(pool))),
            )
        }
        None => (
            backend.registry,
            Arc::new(MemoryMeter::new()),
            Arc::new(MemoryQueue::new()),
            None,
            Arc::new(MemoryTickets::new()),
        ),
    };

    let secrets: Arc<dyn SecretStore> = match &vault {
        Some(v) => Arc::new(VaultSecrets::new(v.clone())),
        None => Arc::new(MemorySecrets::new()),
    };
    let policy = HostPolicy {
        allow_private: matches!(
            get_("KO_ALLOW_PRIVATE_MODEL_HOSTS")
                .as_deref()
                .map(str::trim),
            Some("1" | "true" | "TRUE" | "True")
        ),
    };
    let tenant_models = TenantModels::new(
        Arc::new(FixedModels(models)),
        registry.clone(),
        secrets.clone(),
    )
    .with_host_policy(policy);

    let mut actions = ActionRegistry::new();
    if let Some(config) = &slack_config {
        actions.register(Arc::new(SlackPost::new(config)));
    }
    let indexed = index.is_some();
    let runtime = Runtime::new(RuntimeParts {
        store: backend.store,
        registry,
        meter,
        models: Arc::new(tenant_models),
        queue,
        policies: PolicySet::default_policies(),
        connectors: Arc::new(NoConnectors),
        actions,
        allowed_actions: BTreeSet::new(),
        vault,
        index: index.map(|(i, e)| (i as Arc<dyn ko_index::EmbeddingIndex>, e)),
    })
    .with_text_index(text_index)
    .with_chat_retry(chat_retry)
    .with_erasure_purge_days(purge_days)
    // Waiting saves of one tenant, scope and label set are ingested together (spec 0111).
    .with_ingest_coalescing(coalesce)
    // Packs are rebuilt a short delay after a save, not inside its job (spec 0164, ADR 0018).
    .with_pack_refresh_delay(pack_delay);

    let slack = slack_config
        .map(|c| SlackSurface::new(c, runtime.clone(), crate::slack::directory(runtime.clone())));
    Ok(Assembled {
        runtime,
        secrets,
        sessions,
        extras: ApiExtras {
            quotas,
            slack,
            tickets,
            dev,
            runs: crate::Runs::new(max_runs),
        },
        indexed,
        text_index_on_disk,
    })
}

/// After a start, rebuilds the embedding index of every active tenant (the index lives in
/// memory, so it is empty after a restart). Does nothing without an index. Failures are
/// logged; the server serves regardless and `POST /v1/admin/reindex` can retry.
pub async fn reindex_all(runtime: &Runtime) {
    if runtime.index().is_none() {
        return;
    }
    let tenants: Vec<TenantId> = match runtime.registry().list().await {
        Ok(list) => list
            .into_iter()
            .filter(|t| t.status == ko_control::TenantStatus::Active)
            .map(|t| t.id)
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot list tenants to reindex");
            return;
        }
    };
    for tenant in tenants {
        if let Err(e) = runtime.queue().enqueue(Job::Reindex { tenant }).await {
            tracing::warn!(%tenant, error = %e, "cannot queue a reindex");
        }
    }
    crate::routes::server_worker(runtime.clone())
        .run_until_idle(chrono::Utc::now())
        .await;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use ko_control_pg::{PgError, QueuedValue};
    use serde_json::Value;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    /// An in-memory `JsonJobQueue` that can be told to fail.
    #[derive(Default)]
    struct Fake {
        jobs: Mutex<Vec<QueuedValue>>,
        fail: Mutex<bool>,
        failed: Mutex<Vec<u64>>,
    }

    #[async_trait]
    impl JsonJobQueue for Fake {
        async fn enqueue(&self, tenant: TenantId, job: Value) -> Result<u64, PgError> {
            if *self.fail.lock().unwrap() {
                return Err(PgError::Corrupt(
                    "password=hunter2 in the message".to_owned(),
                ));
            }
            let mut jobs = self.jobs.lock().unwrap();
            let id = jobs.len() as u64 + 1;
            jobs.push(QueuedValue {
                id,
                tenant,
                job,
                attempts: 0,
            });
            Ok(id)
        }
        async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
            let mut jobs = self.jobs.lock().unwrap();
            Ok((!jobs.is_empty()).then(|| jobs.remove(0)))
        }
        async fn done(&self, _id: u64) -> Result<(), PgError> {
            Ok(())
        }
        async fn failed(&self, id: u64, _error: String) -> Result<(), PgError> {
            self.failed.lock().unwrap().push(id);
            Ok(())
        }
        async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError> {
            Ok(Vec::new())
        }
        async fn pending(&self) -> Result<usize, PgError> {
            Ok(self.jobs.lock().unwrap().len())
        }
        async fn unfinished(&self) -> Result<Vec<QueuedValue>, PgError> {
            if *self.fail.lock().unwrap() {
                return Err(PgError::Corrupt("unreachable".to_owned()));
            }
            Ok(self.jobs.lock().unwrap().clone())
        }
    }

    /// A backend that answers `has_unfinished` itself and counts the lists it is asked for.
    #[derive(Default)]
    struct Counting {
        lists: std::sync::atomic::AtomicUsize,
        asked: Mutex<Vec<TenantId>>,
        busy: Mutex<Option<TenantId>>,
        broken: Mutex<bool>,
    }

    #[async_trait]
    impl JsonJobQueue for Counting {
        async fn enqueue(&self, _t: TenantId, _j: Value) -> Result<u64, PgError> {
            Ok(0)
        }
        async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
            Ok(None)
        }
        async fn done(&self, _id: u64) -> Result<(), PgError> {
            Ok(())
        }
        async fn failed(&self, _id: u64, _e: String) -> Result<(), PgError> {
            Ok(())
        }
        async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError> {
            Ok(Vec::new())
        }
        async fn pending(&self) -> Result<usize, PgError> {
            Ok(0)
        }
        async fn unfinished(&self) -> Result<Vec<QueuedValue>, PgError> {
            self.lists.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        }
        async fn has_unfinished(&self, tenant: TenantId) -> Result<bool, PgError> {
            self.asked.lock().unwrap().push(tenant);
            if *self.broken.lock().unwrap() {
                return Err(PgError::Corrupt("unreachable".to_owned()));
            }
            Ok(*self.busy.lock().unwrap() == Some(tenant))
        }
    }

    /// Spec 0136: the adapter hands the question to the backend (a wrapper that left it to
    /// the default would list every tenant's jobs), and a backend that cannot answer says no.
    #[tokio::test]
    async fn the_queue_adapter_forwards_has_unfinished_without_listing() {
        let backend = Arc::new(Counting::default());
        let queue = PgJobQueue::new(backend.clone());
        let (mine, other) = (TenantId::new(), TenantId::new());
        *backend.busy.lock().unwrap() = Some(mine);
        assert!(queue.has_unfinished(mine).await);
        assert!(!queue.has_unfinished(other).await);
        assert_eq!(*backend.asked.lock().unwrap(), vec![mine, other]);
        *backend.broken.lock().unwrap() = true;
        assert!(!queue.has_unfinished(mine).await);
        assert_eq!(backend.lists.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_queue_adapter_lists_unfinished_jobs_and_skips_unreadable_ones() {
        let fake = Arc::new(Fake::default());
        let queue = PgJobQueue::new(fake.clone());
        let tenant = TenantId::new();
        assert!(queue.unfinished().await.is_empty());
        let id = queue.enqueue(Job::PurgeErased { tenant }).await.unwrap();
        fake.jobs.lock().unwrap().push(QueuedValue {
            id: 99,
            tenant,
            job: serde_json::json!({ "NoSuchJob": {} }),
            attempts: 0,
        });
        let listed = queue.unfinished().await;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].id, &listed[0].job),
            (id, &Job::PurgeErased { tenant })
        );
        // A backend that cannot answer looks like an empty list (and is logged).
        *fake.fail.lock().unwrap() = true;
        assert!(queue.unfinished().await.is_empty());
    }

    #[tokio::test]
    async fn the_queue_adapter_round_trips_jobs_and_hides_backend_errors() {
        let fake = Arc::new(Fake::default());
        let queue = PgJobQueue::new(fake.clone());
        let tenant = TenantId::new();
        let id = queue.enqueue(Job::Reindex { tenant }).await.unwrap();
        assert_eq!(queue.pending().await, 1);
        let leased = queue.next().await.unwrap();
        assert_eq!(leased.id, id);
        assert_eq!(leased.job, Job::Reindex { tenant });

        // A payload this build cannot read is failed, not returned.
        fake.jobs.lock().unwrap().push(QueuedValue {
            id: 99,
            tenant,
            job: serde_json::json!({ "NoSuchJob": {} }),
            attempts: 0,
        });
        assert!(queue.next().await.is_none());
        assert_eq!(*fake.failed.lock().unwrap(), vec![99]);

        // An enqueue failure is typed and says nothing about the backend.
        *fake.fail.lock().unwrap() = true;
        let e = queue.enqueue(Job::Reindex { tenant }).await.unwrap_err();
        assert!(!e.to_string().contains("hunter2"), "{e}");
    }

    /// Records what the adapter hands the backend for spec 0111.
    #[derive(Default)]
    struct Spy {
        jobs: Mutex<Vec<QueuedValue>>,
        abandoned: Mutex<Vec<u64>>,
        beats: Mutex<Vec<u64>>,
    }

    #[async_trait]
    impl JsonJobQueue for Spy {
        async fn enqueue(&self, _t: TenantId, _j: serde_json::Value) -> Result<u64, PgError> {
            Ok(0)
        }
        async fn next(&self) -> Result<Option<QueuedValue>, PgError> {
            Ok(None)
        }
        async fn done(&self, _id: u64) -> Result<(), PgError> {
            Ok(())
        }
        async fn failed(&self, _id: u64, _e: String) -> Result<(), PgError> {
            Ok(())
        }
        async fn dead(&self) -> Result<Vec<(QueuedValue, String)>, PgError> {
            Ok(Vec::new())
        }
        async fn pending(&self) -> Result<usize, PgError> {
            Ok(0)
        }
        async fn take_waiting(
            &self,
            tenant: TenantId,
            max: usize,
            pick: &(dyn for<'v> Fn(&'v serde_json::Value) -> bool + Send + Sync),
        ) -> Result<Vec<QueuedValue>, PgError> {
            let jobs = self.jobs.lock().unwrap();
            Ok(jobs
                .iter()
                .filter(|j| j.tenant == tenant && pick(&j.job))
                .take(max)
                .cloned()
                .collect())
        }
        fn abandon(&self, id: u64) {
            self.abandoned.lock().unwrap().push(id);
        }
        async fn heartbeat(&self, id: u64) -> Result<(), PgError> {
            self.beats.lock().unwrap().push(id);
            Ok(())
        }
        fn heartbeat_every(&self) -> Option<Duration> {
            Some(Duration::from_secs(10))
        }
    }

    #[tokio::test]
    async fn the_queue_adapter_passes_take_waiting_abandon_and_heartbeat_on() {
        let spy = Arc::new(Spy::default());
        let queue = PgJobQueue::new(spy.clone());
        let tenant = TenantId::new();
        let ingest = |n: u64| QueuedValue {
            id: n,
            tenant,
            job: serde_json::to_value(Job::Ingest {
                tenant,
                sources: vec![ko_kernel::SourceId::new()],
                cause: ko_kernel::Cause::Human,
            })
            .unwrap(),
            attempts: 0,
        };
        *spy.jobs.lock().unwrap() = vec![
            ingest(1),
            QueuedValue {
                id: 2,
                tenant,
                job: serde_json::json!({ "NoSuchJob": {} }),
                attempts: 0,
            },
            ingest(3),
            ingest(4),
        ];
        // `pick` sees decoded jobs; an unreadable payload is never offered to it; `max` holds.
        let seen = std::sync::atomic::AtomicUsize::new(0);
        let taken = queue
            .take_waiting(tenant, 2, &|j| {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                matches!(j, Job::Ingest { .. })
            })
            .await;
        assert_eq!(taken.iter().map(|j| j.id).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(
            queue
                .take_waiting(TenantId::new(), 5, &|_| true)
                .await
                .is_empty()
        );

        queue.abandon(7);
        queue.heartbeat(8).await;
        assert_eq!(*spy.abandoned.lock().unwrap(), vec![7]);
        assert_eq!(*spy.beats.lock().unwrap(), vec![8]);
        assert_eq!(queue.heartbeat_every(), Some(Duration::from_secs(10)));
    }

    #[test]
    fn pack_refresh_delay_defaults_to_thirty_seconds_and_the_setting_is_checked() {
        let get = |v: &[(&str, &str)]| crate::serve::pack_refresh_delay_from(&env(v));
        let secs = std::time::Duration::from_secs;
        assert_eq!(get(&[]).unwrap(), secs(30));
        assert_eq!(
            get(&[("KO_PACK_REFRESH_DELAY_SECS", "")]).unwrap(),
            secs(30)
        );
        assert_eq!(
            get(&[("KO_PACK_REFRESH_DELAY_SECS", " 0 ")]).unwrap(),
            secs(0)
        );
        assert_eq!(
            get(&[("KO_PACK_REFRESH_DELAY_SECS", "3600")]).unwrap(),
            secs(3600)
        );
        for bad in ["3601", "-1", "soon", "1.5"] {
            let e = get(&[("KO_PACK_REFRESH_DELAY_SECS", bad)]).unwrap_err();
            assert!(e.contains("KO_PACK_REFRESH_DELAY_SECS"), "{e}");
        }
    }

    #[test]
    fn ingest_coalescing_is_on_by_default_and_the_setting_is_checked() {
        let on = |v: &[(&str, &str)]| crate::serve::ingest_coalesce_from(&env(v));
        assert_eq!(on(&[]).unwrap(), ko_worker::MAX_COALESCED_SOURCES);
        assert_eq!(on(&[("KO_INGEST_COALESCE", " 7 ")]).unwrap(), 7);
        assert_eq!(on(&[("KO_INGEST_COALESCE", "1")]).unwrap(), 1);
        assert_eq!(on(&[("KO_INGEST_COALESCE", "100")]).unwrap(), 100);
        assert_eq!(on(&[("KO_INGEST_COALESCE", "")]).unwrap(), 20);
        for bad in ["0", "101", "-1", "many", "2.5"] {
            let e = on(&[("KO_INGEST_COALESCE", bad)]).unwrap_err();
            assert!(e.contains("KO_INGEST_COALESCE"), "{e}");
        }
    }

    #[test]
    fn vault_from_needs_both_variables_or_a_dev_token() {
        // No vault, no dev token: refused.
        assert!(vault_from(&env(&[]), false, false).is_err());
        assert!(vault_from(&env(&[]), false, true).is_err());
        // Dev: memory graphs get an in-memory vault, persistent graphs none.
        assert!(vault_from(&env(&[]), true, false).unwrap().is_some());
        assert!(vault_from(&env(&[]), true, true).unwrap().is_none());
        // Half a configuration is an error even in dev.
        assert!(vault_from(&env(&[("KO_VAULT_DIR", "/tmp/x")]), true, false).is_err());
        assert!(vault_from(&env(&[("KO_MASTER_KEY", "AAAA")]), true, false).is_err());
        // A bad key is refused and the message does not echo it.
        let e = vault_from(
            &env(&[
                ("KO_VAULT_DIR", "/tmp/x"),
                ("KO_MASTER_KEY", "not-a-key-zzz"),
            ]),
            true,
            false,
        )
        .unwrap_err();
        assert!(!e.0.contains("not-a-key-zzz"));
    }

    #[test]
    fn the_text_index_is_in_memory_unless_a_directory_is_given() {
        let (_, on_disk) = text_index_from(&env(&[])).unwrap();
        assert!(!on_disk);
        let (_, on_disk) = text_index_from(&env(&[("KO_INDEX_DIR", "  ")])).unwrap();
        assert!(!on_disk);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("idx");
        let (_, on_disk) =
            text_index_from(&env(&[("KO_INDEX_DIR", path.to_str().unwrap())])).unwrap();
        assert!(on_disk);
        assert!(path.is_dir(), "created if missing");
    }

    #[test]
    fn embeddings_and_speech_need_their_pairs() {
        assert!(index_from(&env(&[])).unwrap().is_none());
        assert!(index_from(&env(&[("KO_EMBEDDINGS_BASE_URL", "http://x")])).is_err());
        assert!(
            index_from(&env(&[
                ("KO_EMBEDDINGS_BASE_URL", "http://x"),
                ("KO_EMBEDDINGS_MODEL", "m"),
            ]))
            .is_err(),
            "dimensions are required"
        );
        assert!(
            index_from(&env(&[
                ("KO_EMBEDDINGS_BASE_URL", "http://x"),
                ("KO_EMBEDDINGS_MODEL", "m"),
                ("KO_EMBEDDINGS_DIMENSIONS", "256"),
            ]))
            .unwrap()
            .is_some()
        );
        let offline = || ModelSet::offline(Arc::new(ko_models::MockChat::new()));
        let m = with_speech(&env(&[]), offline()).unwrap();
        assert!(m.stt.is_none() && m.tts.is_none());
        assert!(with_speech(&env(&[("KO_STT_BASE_URL", "http://x")]), offline()).is_err());
        let m = with_speech(
            &env(&[
                ("KO_STT_BASE_URL", "http://x"),
                ("KO_STT_MODEL", "whisper-1"),
            ]),
            offline(),
        )
        .unwrap();
        assert!(m.stt.is_some() && m.tts.is_none());
    }

    #[test]
    fn model_concurrency_is_read_and_bounded() {
        let none = chat_retry_from(&env(&[])).unwrap();
        assert_eq!(none.policy, RetryPolicy::default());
        let set = |v: &str| chat_retry_from(&env(&[("KO_MODEL_MAX_CONCURRENCY", v)]));
        assert_eq!(set("4").unwrap().policy.max_concurrency, 4);
        assert_eq!(set(" 32 ").unwrap().policy.max_concurrency, 32);
        assert_eq!(set("1").unwrap().policy.max_concurrency, 1);
        for bad in ["0", "33", "-1", "many", "2.5"] {
            let e = set(bad).err().unwrap();
            assert!(e.0.contains("KO_MODEL_MAX_CONCURRENCY"), "{bad}");
        }
    }

    #[test]
    fn tenant_model_egress_is_validated_at_startup() {
        let set = |pairs: &[(&str, &str)]| tenant_egress_from(&env(pairs));
        assert!(set(&[]).is_ok());
        assert!(set(&[("KO_TENANT_MODEL_EGRESS", "direct")]).is_ok());
        assert!(
            set(&[
                ("KO_TENANT_MODEL_EGRESS", "proxy"),
                ("HTTPS_PROXY", "http://proxy:3128")
            ])
            .is_ok()
        );
        let missing = set(&[("KO_TENANT_MODEL_EGRESS", "proxy")]).err().unwrap();
        assert!(missing.0.contains("HTTPS_PROXY"), "{}", missing.0);
        let bad = set(&[("KO_TENANT_MODEL_EGRESS", "tunnel")]).err().unwrap();
        assert!(bad.0.contains("KO_TENANT_MODEL_EGRESS"), "{}", bad.0);
    }

    #[test]
    fn erasure_purge_days_default_to_thirty_and_must_be_one_to_365() {
        assert_eq!(erasure_purge_days_from(&env(&[])).unwrap(), 30);
        // Blank is unset, like every other setting.
        assert_eq!(
            erasure_purge_days_from(&env(&[("KO_ERASURE_PURGE_DAYS", "  ")])).unwrap(),
            30
        );
        let set = |v: &str| erasure_purge_days_from(&env(&[("KO_ERASURE_PURGE_DAYS", v)]));
        assert_eq!(set("1").unwrap(), 1);
        assert_eq!(set(" 14 ").unwrap(), 14);
        assert_eq!(set("365").unwrap(), 365);
        for bad in ["0", "366", "-1", "soon", "1.5", "30d"] {
            let e = set(bad).err().unwrap();
            assert!(e.0.contains("KO_ERASURE_PURGE_DAYS"), "{bad}");
        }
    }

    #[test]
    fn slack_is_off_without_a_signing_secret_and_needs_a_token_with_one() {
        assert!(slack_config_from(&env(&[])).unwrap().is_none());
        assert!(slack_config_from(&env(&[("KO_SLACK_SIGNING_SECRET", "s")])).is_err());
        assert!(
            slack_config_from(&env(&[
                ("KO_SLACK_SIGNING_SECRET", "s"),
                ("KO_SLACK_BOT_TOKEN", "xoxb-1"),
            ]))
            .unwrap()
            .is_some()
        );
    }
}
