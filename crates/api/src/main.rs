//! `ko-server`: the server for development and for deployments on Postgres. Configuration comes
//! from the environment; the token and the API key are never logged.
//!
//! - `KO_STORE` where the graphs live: `memory` (the default for now; everything is lost at exit)
//!   or `postgres` (spec 0121). With `postgres` the graphs are in `ko_store_pg::PgStore` on
//!   `KO_STORE_DATABASE_URL`, or on `KO_DATABASE_URL` when that is unset (a Secret value, never
//!   logged); `KO_DATABASE_URL` must be set in any case, because the tenant registry, the job
//!   queue and the sessions have to outlive the process like the graphs do. Tables are created
//!   at start (safe with several processes starting together). Any other value is a start error.
//! - `KO_BIND` (default `127.0.0.1:8080`)
//! - `KO_DEV_TENANT` slug (default `dev`)
//! - `KO_DEV_TENANT_NAME` display name (default: the slug, capitalised)
//! - `KO_DEV_ADMIN_EMAIL` (default `admin@dev.example`)
//! - `KO_DEV_TOKEN` bearer token for the admin. Dev tokens exist only when this is set; without
//!   it the ways in are OpenID Connect and emailed links (`KO_MAIL_PROVIDER`). One of the three
//!   is required (spec 0217). The sign-in page offers a box for the token only with
//!   `KO_DEV_TOKEN_SIGNIN=on` (unset: only when there is no other way in).
//! - `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID`, `KO_OIDC_CLIENT_SECRET`, `KO_OIDC_NAME` (button
//!   label), `KO_OIDC_ALLOWED_DOMAINS` (optional, comma separated) and `KO_PUBLIC_URL` (the
//!   server's public URL, for the redirect URI and the same-origin check) turn on sign-in.
//!   `KO_INSECURE_COOKIES=1` drops `Secure` from the session cookie (local http only).
//! - `KO_ALLOW_PRIVATE_MODEL_HOSTS` `1`: let a tenant admin point a self-hosted provider at a
//!   loopback or private address (link-local, including the cloud metadata address, is never allowed)
//! - `KO_DATABASE_URL` (Postgres control plane), `KO_VAULT_DIR` and `KO_MASTER_KEY` (vault; required
//!   without a dev token), `KO_EMBEDDINGS_*` (semantic index), `KO_STT_*` and `KO_TTS_*` (voice),
//!   `KO_QUOTA_QUESTIONS_PER_DAY`, `KO_QUOTA_TOKENS_PER_DAY`, `KO_SLACK_SIGNING_SECRET`,
//!   `KO_SLACK_BOT_TOKEN`: see the `config` module of `ko-api` and `docs/DEPLOY.md`
//! - `KO_SHUTDOWN_GRACE_SECONDS` (default 25): how long SIGTERM or ctrl-c waits for requests and
//!   jobs in flight before exiting 0. `KO_EXIT_WHEN_IDLE_SECONDS` and `KO_WAKE_INTERVAL_SECONDS`
//!   (idle exit) are refused with `KO_STORE=memory`: the graphs are in memory, so exiting loses
//!   them. With `KO_STORE=postgres` they are accepted (everything that must outlive the process
//!   is in the database; the embedding index is rebuilt at start). The other idle-exit server is
//!   `ko-server-omnigraph` (see `docs/DEPLOY-FLY.md`).
//! - `KO_TICK_SECS` (default 900; 0 turns it off): how often a scheduled tick is queued for each
//!   tenant (scheduled skills, connector syncs, purge retry, popular pack refresh). A tick with
//!   nothing due makes no model call.
//! - `KO_PROVIDER` `anthropic` (default) or `openai`
//! - anthropic: `ANTHROPIC_API_KEY` (required) and `KO_MODEL` (default `claude-fable-5-2`)
//! - openai (any OpenAI-compatible endpoint): `KO_MODEL` (required), `KO_OPENAI_BASE_URL`
//!   (default `https://api.openai.com`), `OPENAI_API_KEY` (optional: a placeholder is used
//!   when the credential is injected by the network)

mod scrub;

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ko_api::{
    ApiError, ApiState, Backend, DevBootstrap, DevTokens, SignIn, assemble, dev_bootstrap,
    dev_bootstrap_in_memory, env_lookup, models_from_env, reindex_all, serve_with, ui_dir_from_env,
};
use ko_control::{MemoryRegistry, TenantStatus};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TypeName,
};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_worker::Runtime;

fn var(name: &str) -> Option<String> {
    env_lookup(name)
}

/// A lookup of variables that treats blank as unset.
type Lookup<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

fn set(get: Lookup<'_>, name: &str) -> Option<String> {
    get(name).filter(|v| !v.trim().is_empty())
}

// ------------------------------------------------------------------------------- the store

/// Where the graphs live (`KO_STORE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreKind {
    /// In this process's memory: lost at exit. What an unset `KO_STORE` means, for now.
    Memory,
    /// `ko_store_pg::PgStore`: survives the process.
    Postgres,
}

impl StoreKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreKind::Memory => "memory",
            StoreKind::Postgres => "postgres",
        }
    }
}

/// `KO_STORE`: `memory` (also when unset or blank) or `postgres`; anything else is an error that
/// names the two values.
pub fn store_kind_from(get: Lookup<'_>) -> Result<StoreKind, String> {
    match set(get, "KO_STORE").as_deref().map(str::trim) {
        None | Some("memory") => Ok(StoreKind::Memory),
        Some("postgres") => Ok(StoreKind::Postgres),
        Some(_) => Err("KO_STORE must be `memory` or `postgres`".to_owned()),
    }
}

/// The database of the Postgres store: `KO_STORE_DATABASE_URL`, else `KO_DATABASE_URL`. Returns
/// the URL and the name of the variable it came from (for messages: never the URL).
pub fn store_url_from(get: Lookup<'_>) -> Result<(String, &'static str), String> {
    let (url, name) = match (
        set(get, "KO_STORE_DATABASE_URL"),
        set(get, "KO_DATABASE_URL"),
    ) {
        (Some(url), _) => (url, "KO_STORE_DATABASE_URL"),
        (None, Some(url)) => (url, "KO_DATABASE_URL"),
        (None, None) => {
            return Err(
                "KO_STORE=postgres needs KO_STORE_DATABASE_URL (or KO_DATABASE_URL, which the \
                 store then shares with the control plane)"
                    .to_owned(),
            );
        }
    };
    // The control plane (tenant registry, job queue, sessions) must outlive the process too:
    // with a registry in memory every start would register the tenant again under a new id and
    // leave its graph in the database, unreachable.
    if set(get, "KO_DATABASE_URL").is_none() {
        return Err(
            "KO_STORE=postgres also needs KO_DATABASE_URL: the tenant registry, the job queue and \
             the sessions must survive a restart as the graphs do"
                .to_owned(),
        );
    }
    Ok((url, name))
}

/// What a purge does when its scrub cannot finish: [`ScrubbingStore`].
const SCRUB_RETRY_WAITS: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(1)];

/// `ko_store_pg::PgStore` with the scrub of an erasure made part of the purge, in bounded steps
/// (spec 0193), so that a scrub that is not finished keeps the erasure *pending* instead of
/// failing the purge job.
///
/// The store runs with `with_auto_scrub(false)`; this wrapper steps the scrub itself
/// (`PgStore::scrub_step`: copy the live rows of the tenant's text partition into a new table
/// while reads and commits go on, swap it in for a few milliseconds, drop the old files). A
/// purge job spends at most `budget` (3 s) stepping, which holds the tenant's job lane but not
/// its database locks. If the scrub is done by then the purge returns normally. If not (a big
/// tenant), a background task of this process goes on stepping, and the purge answers
/// [`StoreError::Unsupported`], the answer `ko-graph` treats as "this purge did not happen
/// yet": the job completes, the erasure stays `pending` (never `done`), and
/// `TenantRuntime::purge_tick` queues the purge again once the erasure is more than an hour old
/// (every tick, 15 minutes by default, after that); the retry rewrites no rows and finds the scrub
/// finished. A scrub kept waiting by an older snapshot (another session, a prepared transaction,
/// a replication slot, a replica) is retried after a short wait and then answers the same way,
/// with the counts logged (never text). A process that dies mid-scrub loses nothing but the
/// batch it was copying: the state is in the database, and the next purge resumes it.
pub struct ScrubbingStore {
    inner: ko_store_pg::PgStore,
    waits: Vec<Duration>,
    budget: Duration,
    background: scrub::Background,
}

impl ScrubbingStore {
    pub fn new(inner: ko_store_pg::PgStore) -> Self {
        Self {
            inner: inner.with_auto_scrub(false),
            waits: SCRUB_RETRY_WAITS.to_vec(),
            budget: scrub::JOB_BUDGET,
            background: scrub::Background::default(),
        }
    }

    /// How long one purge job steps the scrub itself before it leaves the rest to the background
    /// task (the erasure is pending until the scrub has finished).
    pub fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    /// Whether a background task of this process is stepping the tenant's scrub.
    pub fn scrub_running(&self, tenant: ko_kernel::TenantId) -> bool {
        self.background.is_running(tenant)
    }

    /// No waiting between scrub tries (tests).
    #[cfg(test)]
    pub fn without_waits(mut self) -> Self {
        self.waits = vec![Duration::ZERO];
        self
    }
}

#[async_trait::async_trait]
impl Store for ScrubbingStore {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.inner.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.inner.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.inner.branches(c).await
    }
    async fn create_branch(
        &self,
        c: &TenantCtx,
        n: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.inner.create_branch(c, n, from).await
    }
    async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
        self.inner.delete_branch(c, n).await
    }
    async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.inner.resolve(c, at).await
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.inner.commit(c, b, h, ch, m).await
    }
    async fn merge(
        &self,
        c: &TenantCtx,
        s: &BranchName,
        t: &BranchName,
        r: &[MergeResolution],
        m: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.inner.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.inner.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.inner.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.inner.get_node(c, at, id).await
    }
    // Forwarded, not left to the trait default (one `get_node` per id): the inner store reads
    // many ids in one statement (spec 0148).
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        self.inner.get_nodes(c, at, ids).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.inner.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.inner.nodes_by_type(c, at, ty).await
    }
    // Forwarded, not left to the trait default: the default lists the whole type and filters in
    // memory, which hides the inner store's index (tests/store_wrapper_forwards.rs).
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.inner.nodes_by_prop(c, at, ty, key, value).await
    }
    // Forwarded for the same reason as `nodes_by_prop`: the default lists the whole type.
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.inner.nodes_by_prop_path(c, at, ty, path, value).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_to(c, at, n, ty).await
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(
        &self,
        c: &TenantCtx,
        p: &ko_store::Purge,
    ) -> Result<ko_store::Purged, StoreError> {
        let done = self.inner.purge_history(c, p).await?;
        let started = std::time::Instant::now();
        let mut tries = 0;
        loop {
            // A step that errors (lock timeout, database trouble) is a real failure: the job
            // fails and the queue retries it; the run is stored and goes on where it was.
            let left = self.budget.saturating_sub(started.elapsed());
            match self
                .inner
                .scrub_step(c, left.min(scrub::STEP_BUDGET))
                .await?
            {
                ko_store_pg::ScrubStep::Done(_) => return Ok(done),
                ko_store_pg::ScrubStep::More(_) => {
                    if started.elapsed() >= self.budget {
                        // A tenant too big to copy within a job: the rest goes on in a task
                        // that does not hold the tenant's lane. The erasure stays pending; the
                        // purge check queues the purge again and it finishes quickly.
                        self.background.start(self.inner.clone(), c.clone());
                        tracing::info!(
                            tenant = %c.tenant(),
                            "erasure: the rows are rewritten and the scrub continues in the \
                             background; the erasure stays pending until it has finished"
                        );
                        return Err(StoreError::Unsupported);
                    }
                }
                ko_store_pg::ScrubStep::Held(report) => match self.waits.get(tries) {
                    Some(wait) => {
                        tries += 1;
                        tokio::time::sleep(*wait).await;
                    }
                    None => {
                        tracing::warn!(
                            tenant = %c.tenant(),
                            sessions = report.sessions_holding_old_snapshots,
                            prepared_transactions = report.prepared_transactions,
                            replication_slots = report.replication_slots,
                            replicas = report.replicas,
                            "erasure: the rows are rewritten but the scrub cannot finish while older \
                             snapshots exist; the erasure stays pending and the purge check retries"
                        );
                        return Err(StoreError::Unsupported);
                    }
                },
            }
        }
    }
    async fn node_versions(
        &self,
        c: &TenantCtx,
        ids: &[ko_kernel::NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        self.inner.node_versions(c, ids).await
    }
    async fn node_versions_mentioning(
        &self,
        c: &TenantCtx,
        ids: &[ko_kernel::NodeId],
    ) -> Result<Vec<ko_store::NodeVersion>, StoreError> {
        self.inner.node_versions_mentioning(c, ids).await
    }
    async fn edges_to_ever(
        &self,
        c: &TenantCtx,
        to: &[ko_kernel::NodeId],
        ty: &str,
    ) -> Result<Vec<ko_kernel::Edge>, StoreError> {
        self.inner.edges_to_ever(c, to, ty).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
    async fn purge_blocked(
        &self,
        c: &TenantCtx,
    ) -> Result<Option<ko_store::PurgeBlock>, StoreError> {
        self.inner.purge_blocked(c).await
    }
}

/// Connects the Postgres store (group commit on), creates its tables, and wraps it. The URL is
/// never put in a message or a log.
pub async fn open_pg_store(get: Lookup<'_>) -> Result<Arc<dyn Store>, String> {
    let (url, name) = store_url_from(get)?;
    let store = ko_store_pg::PgStore::connect(&url)
        .await
        .map_err(|_| format!("cannot connect the store to {name}"))?
        .with_group_commit(true);
    store
        .migrate()
        .await
        .map_err(|e| format!("store migrations failed: {e}"))?;
    tracing::info!(
        store = "postgres",
        database_from = name,
        "knowledge store on Postgres: group commit on, tables up to date"
    );
    Ok(Arc::new(ScrubbingStore::new(store)))
}

/// The store and registry the server starts with.
pub async fn backend_from(get: Lookup<'_>, kind: StoreKind) -> Result<Backend, String> {
    match kind {
        StoreKind::Memory => {
            tracing::info!(
                store = "memory",
                "knowledge store in memory: everything is lost at exit"
            );
            Ok(Backend {
                store: Arc::new(MemoryStore::new()),
                registry: Arc::new(MemoryRegistry::new()),
                persistent: false,
            })
        }
        StoreKind::Postgres => Ok(Backend {
            store: open_pg_store(get).await?,
            // Never used: `store_url_from` made `KO_DATABASE_URL` a requirement, and with it
            // `assemble` puts the registry in Postgres.
            registry: Arc::new(MemoryRegistry::new()),
            persistent: true,
        }),
    }
}

// ----------------------------------------------------------------------------- bootstrap

/// How long a server that finds the dev tenant being created by another process waits for it.
const BOOTSTRAP_POLL: Duration = Duration::from_millis(250);
const BOOTSTRAP_TRIES: u32 = 240;

/// [`dev_bootstrap`] for graphs that outlive the process, which may be shared with other
/// processes starting at the same moment.
///
/// A restart finds the tenant and its graph and reuses them (no second tenant, admin or seed).
/// Two processes on a fresh database both see no tenant: one registers it, the other is refused
/// (slug taken) or finds it still `Provisioning`; either waits (up to `tries` polls) for the
/// first to finish and then reuses the tenant. A tenant that stays `Provisioning` (a crash
/// between registering and bootstrapping) is the same error `dev_bootstrap` gives, after the wait.
pub async fn dev_bootstrap_shared(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
    poll: Duration,
    tries: u32,
) -> Result<DevTokens, ApiError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let before = runtime
            .registry()
            .by_slug(&cfg.tenant_slug)
            .await
            .ok()
            .flatten();
        if attempt < tries && matches!(&before, Some(t) if t.status == TenantStatus::Provisioning) {
            tokio::time::sleep(poll).await;
            continue;
        }
        match dev_bootstrap(runtime, cfg, now).await {
            Ok(tokens) => return Ok(tokens),
            Err(e) => {
                // Lost the race to register it: the winner is on its way, look again.
                let lost_race = attempt < tries
                    && before.is_none()
                    && runtime
                        .registry()
                        .by_slug(&cfg.tenant_slug)
                        .await
                        .ok()
                        .flatten()
                        .is_some();
                if !lost_race {
                    return Err(e);
                }
                tokio::time::sleep(poll).await;
            }
        }
    }
}

/// The server needs at least one way in (spec 0217): a dev token, OpenID Connect, or sign-in by
/// emailed link. The message names the variables, never a value.
pub fn way_in(get: Lookup<'_>) -> Result<(), String> {
    if ["KO_DEV_TOKEN", "KO_OIDC_ISSUER", "KO_MAIL_PROVIDER"]
        .iter()
        .any(|name| set(get, name).is_some())
    {
        Ok(())
    } else {
        Err(
            "no way to sign in: set KO_MAIL_PROVIDER (sign-in by emailed link), KO_OIDC_ISSUER \
             (OpenID Connect) or KO_DEV_TOKEN (a bearer token for the dev admin)"
                .to_owned(),
        )
    }
}

async fn run() -> Result<(), String> {
    ko_api::startup::mark("process started");
    ko_worker::set_start_step_hook(ko_api::startup::mark);
    let bind = var("KO_BIND").unwrap_or_else(|| "127.0.0.1:8080".to_owned());
    let slug = var("KO_DEV_TENANT").unwrap_or_else(|| "dev".to_owned());
    let email = var("KO_DEV_ADMIN_EMAIL").unwrap_or_else(|| "admin@dev.example".to_owned());
    let dev_token = var("KO_DEV_TOKEN");
    way_in(&env_lookup)?;
    if dev_token.as_deref().is_some_and(|t| t.trim().len() < 32) {
        tracing::warn!(
            "KO_DEV_TOKEN is shorter than 32 characters: use a long random value, or unset it and \
             sign in by email"
        );
    }
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("KO_BIND is not a socket address: {bind}"))?;
    let store_kind = store_kind_from(&env_lookup)?;
    // A server that exits when idle must not forget anything it knows: with the graphs in memory
    // it would. With the Postgres store the graphs, the registry, the queue, the sessions and the
    // tickets are in the database, and the embedding index is rebuilt at the next start.
    if store_kind == StoreKind::Memory && var("KO_EXIT_WHEN_IDLE_SECONDS").is_some() {
        return Err(
            "KO_EXIT_WHEN_IDLE_SECONDS is set, but ko-server keeps all knowledge in memory and \
             would lose it at exit; set KO_STORE=postgres, or run ko-server-omnigraph, to scale \
             to zero"
                .to_owned(),
        );
    }
    let models = models_from_env().map_err(|e| e.message)?;
    // Bind the port now, before the store and the tenant are ready, and serve the UI files from
    // it: after an idle stop the browser downloads and compiles the app during the start
    // instead of after it. Everything else waits for the full server (see `ko_api::early`).
    ko_api::early::start(addr, ui_dir_from_env().as_deref())
        .await
        .map_err(|e| format!("cannot listen on {bind}: {e}"))?;
    let info = models.chat.info();
    let (provider, model) = (info.name, info.model);
    // Everything else the environment configures (database, vault, index, speech, quotas,
    // Slack) is read in one place, shared with `ko-server-omnigraph`. Tenants choose their own
    // provider in Settings; this environment's is their default.
    let backend = backend_from(&env_lookup, store_kind).await?;
    ko_api::startup::mark("knowledge store ready");
    let assembled = assemble(&env_lookup, backend, models, dev_token.is_some())
        .await
        .map_err(|e| e.0)?;
    ko_api::startup::mark("control plane ready");
    let runtime = assembled.runtime.clone();
    // A tenant's crash repair (sources a crash left un-ingested) runs beside the start and the
    // first request instead of before them: on Fly it took about a second of every wake.
    runtime.repair_in_background();

    // Without a dev token the tenant is still created; the unused token is random and never
    // registered with the server.
    let cfg = DevBootstrap {
        tenant_slug: slug.clone(),
        admin_email: email,
        token: match &dev_token {
            Some(t) => t.clone(),
            None => ko_auth::random_token(32).ok_or("no source of randomness")?,
        },
    };
    let tokens = match store_kind {
        // The registry may name a tenant whose graph this process lacks (a restart, or a second
        // process): the graph is made again, empty.
        StoreKind::Memory => dev_bootstrap_in_memory(&runtime, &cfg, Utc::now()).await,
        // The graph is in the database with the tenant: nothing is made again, and a registered
        // tenant without a graph is an error, not something to paper over.
        StoreKind::Postgres => {
            dev_bootstrap_shared(&runtime, &cfg, Utc::now(), BOOTSTRAP_POLL, BOOTSTRAP_TRIES).await
        }
    }
    .map_err(|e| format!("could not bootstrap tenant `{slug}`: {e}"))?;
    ko_api::startup::mark("tenant ready");

    tracing::info!(
        tenant = %slug,
        %provider,
        %model,
        store = store_kind.as_str(),
        text_index = if assembled.text_index_on_disk { "disk" } else { "memory" },
        "ko-server starting"
    );
    // Dev tokens only when KO_DEV_TOKEN is set; sign-in and SCIM are always available.
    let bearer: Option<Arc<dyn ko_api::Authenticator>> =
        dev_token.is_some().then(|| Arc::new(tokens) as _);
    let mut sign_in = SignIn::from_env(
        runtime.clone(),
        assembled.secrets.clone(),
        dev_token.is_some(),
    )
    .map_err(|e| e.message)?;
    if let Some(sessions) = assembled.sessions.clone() {
        sign_in = sign_in.with_sessions(sessions);
    }
    // Refused sign-ins that name no workspace (a bad link, a bad token) are audited in this one.
    if let Ok(Some(tenant)) = runtime.registry().by_slug(&slug).await {
        sign_in = sign_in.with_audit_tenant(tenant.id);
    }
    // The embedding index lives in memory, whichever store holds the graphs: refill it for every
    // tenant after a start.
    let indexing = runtime.clone();
    // Held from here, not from when the task first runs, so no look can fall in between.
    let busy = ko_api::background_work();
    tokio::spawn(async move {
        let _busy = busy;
        reindex_all(&indexing).await
    });
    serve_with(
        ApiState {
            runtime,
            auth: sign_in.wrap(bearer),
            worker_inline: true,
        },
        assembled.extras,
        addr,
        ui_dir_from_env(),
    )
    .await
    .map_err(|e| format!("server error on {bind}: {e}"))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ko-server: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run());
    // A stop must not hang on a blocking task that never ends: the grace period already passed.
    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ko-server: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod way_in_tests {
    use super::way_in;

    fn env(
        pairs: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Option<String> + Sync {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn mail_alone_is_a_way_in() {
        assert!(way_in(&env(&[("KO_MAIL_PROVIDER", "resend")])).is_ok());
        assert!(way_in(&env(&[("KO_OIDC_ISSUER", "https://id.example")])).is_ok());
        assert!(way_in(&env(&[("KO_DEV_TOKEN", "x")])).is_ok());
        let none = way_in(&env(&[("KO_DEV_TOKEN", "  ")])).unwrap_err();
        assert!(none.contains("KO_MAIL_PROVIDER") && none.contains("KO_DEV_TOKEN"));
        assert!(way_in(&env(&[])).is_err());
    }
}
