# Deploying Knowledge Ops

This document covers the deployment artefacts in `deploy/` and `.dockerignore`: two container
images, a local compose file, and a Helm chart. It says what was verified and what was not, and
it lists what a production deployment still needs. Read section 2 before you run anything.

## 1. What is here

| Artefact | Path | What it runs |
|---|---|---|
| In-memory demo image | `deploy/docker/Dockerfile.server` | `ko-server` (`crates/api`). Nothing persists. |
| Persistent image | `deploy/docker/Dockerfile.server-omnigraph` | `ko-server-omnigraph` (`backends/omnigraph`). One writer per data directory. |
| Entrypoint | `deploy/docker/entrypoint.sh` | Sets `KO_UI_DIR` only when the image has a UI. |
| Local stack | `deploy/compose.yaml`, `deploy/.env.example` | The persistent server, Dex for sign-in tries, Postgres (profile `postgres`). |
| Dex config | `deploy/dex/config.yaml` | One static test user, for local tries only. |
| Helm chart | `deploy/helm/knowledge-ops/` | A single-writer StatefulSet with Service, Ingress, NetworkPolicy, PodDisruptionBudget, ServiceAccount, ConfigMap. |
| Build context filter | `.dockerignore` | Keeps the context small (the `backends/*/target` directories alone are about 24 GB). |

## 2. Verification status of this release

Read this before trusting any artefact. "Built" means a container image was built. "Run" means it
was started and answered `/healthz`. The table says which happened for each artefact.

| Artefact | Status | What ran |
|---|---|---|
| `Dockerfile.server` | Built and run once (2026-12-03) | Built with Docker 29.9 from the repository root with unpinned base images (the digests were pinned afterwards). The image is 143 MB. Run with a read-only root filesystem, `/tmp` as tmpfs and user 10001, it answered `/healthz` and passed the 33 core eval checks against glm-5.4. Not checked: the image with the web UI copied in. Rebuilt later the same day at the tree of spec 0071 (144 MB): with `KO_BIND=127.0.0.1:18099`, read-only root and user 10001, Docker reported the container `healthy` through `ko-healthcheck`. That rebuild was not put through the eval checks. |
| `Dockerfile.server-omnigraph` | Built and run by CI (2026-12-04) | `.github/workflows/images.yml` built it from the pinned base images in 34 minutes (158 MB). Started read-only as user 10001 on a non-default port with a named volume, Docker reported it `healthy`, and it came back healthy after a restart on the same volume. Not put through the eval checks: that needs the `KO_EVAL_API_KEY` secret and a manual run with `run_eval`. Two faults were found on the way: `actions/checkout` cannot fetch this SHA-256 repository, and a cargo-chef dependency layer cannot work here because a recipe does not carry the manifests of `crates/`, which the backend depends on by path. |
| `deploy/docker/entrypoint.sh` | Syntax checked | `sh -n`. |
| `deploy/docker/healthcheck.sh` | Tested with `sh`, not in an image | `sh deploy/docker/test_healthcheck.sh` starts a throwaway server on a free port and checks that the script probes the port of `KO_BIND` (a wildcard address through loopback, a specific address as it is, IPv6 when the machine has `::1`), ignores proxy variables, and fails for a server that answers 500, a port nobody listens on and a `KO_BIND` that is not `host:port`. Both Dockerfiles install it as `/usr/local/bin/ko-healthcheck`; **no image was built with it**. |
| `deploy/compose.yaml` | Validated | `docker compose config` (no daemon needed). Renders with `deploy/.env.example`; refuses to render without the required variables. Not started. |
| `deploy/dex/config.yaml` | Parsed; hash checked | YAML parse. The bcrypt hash of the test user verifies against `password`. Sign-in was run against a real Dex in a real browser by `scripts/real/oidc.sh` (specs 0079 and 0083), server and Dex on one host, Dex on https with a private CA (`deploy/dex/config.test-tls.yaml`): sign in and out, a first sign-in that creates a member, deactivation, a rotated signing key, and a session across a server restart with and without Postgres. The compose arrangement itself (server in the Dex container's network) was not run. |
| Helm chart | Linted, rendered, validated; installed on kind by CI (2026-12-05) | Helm 3.17.3 `lint`, `template` with defaults and with all optional features enabled. kubeconform 0.6.7 in strict mode against Kubernetes 1.30.0 schemas: 7 resources valid in each render. Installed on a one-node kind cluster by CI (section 5); not on a managed cluster. |
| `.dockerignore` | Written and reviewed | Not exercised by a build. |

Spec 0048 added the variables of section 6 to the compose file and the chart. They were re-checked
the same way: `docker compose config` renders with `deploy/.env.example`; `helm lint` passes, and
`helm template` with every optional feature enabled and with the defaults gives 7 resources that
kubeconform (strict, Kubernetes 1.30.0) accepts.

The helm and kubeconform binaries were downloaded to scratch space (not installed system-wide) and
checked against the checksums published with the releases.

Before you rely on the images, run these on a machine with a Docker daemon:

    docker build -f deploy/docker/Dockerfile.server \
      --build-arg RUST_IMAGE=rust:1.100-bookworm --build-arg RUNTIME_IMAGE=debian:bookworm-slim \
      -t knowledge-ops/server:dev .
    docker run --rm -d -p 127.0.0.1:8080:8080 -e KO_DEV_TOKEN=dev-secret --name ko-smoke knowledge-ops/server:dev
    curl -fsS http://127.0.0.1:8080/healthz     # expect {"status":"ok"}
    docker rm -f ko-smoke

(The tag names are an example. Pin digests for real use, section 3.)

## 3. Building the images

Both Dockerfiles are built from the **repository root** as the context:

    docker build -f deploy/docker/Dockerfile.server -t knowledge-ops/server:dev .
    docker build -f deploy/docker/Dockerfile.server-omnigraph -t knowledge-ops/server-omnigraph:dev .

**Cold build time.** The persistent image compiles the Omnigraph engine and its dependency tree
(Lance, DataFusion, Arrow, Cedar and the object-store clients). ADR 0003 measured about 44 minutes of
wall time for a release build on 4+ cores, and ADR 0006 measured 37 minutes for the dev profile.
Expect roughly 40 minutes the first time, and the resulting binary is large (245 MiB stripped in
ADR 0003). Later builds on the same machine reuse the cache mounts; a fresh machine (CI) pays the full build. The in-memory image compiles only the server crates and is much faster.

**CI builds both images.** `.github/workflows/images.yml` builds each image from the pinned
base images, starts it read-only as the non-root user on a port other than the default, waits
for Docker to report it healthy, and restarts the persistent one on its volume. Run it by hand
with `run_eval` to put the core eval scenarios through each container; that needs the
repository secret `KO_EVAL_API_KEY` and, for a provider other than OpenAI, the repository
variables `KO_EVAL_BASE_URL` and `KO_EVAL_MODEL`.

**Base images are pinned by digest.** Both Dockerfiles name `rust:1.100-bookworm` and
`debian:bookworm-slim` by the digests the registry served on 2026-12-03 (multi-architecture
indexes). No image has been built from the pinned lines yet. To
refresh a digest:

    docker pull rust:1.100-bookworm
    docker image inspect --format '{{index .RepoDigests 0}}' rust:1.100-bookworm

Put the result into the `ARG RUST_IMAGE=` and `ARG RUNTIME_IMAGE=` lines (both Dockerfiles), or
pass `--build-arg RUST_IMAGE=rust:1.100-bookworm --build-arg RUNTIME_IMAGE=debian:bookworm-slim`
for a quick local build that is not pinned.

**The web UI is a build input, not something the image builds.** The UI (`apps/ui`) is built with
the nsh toolchain, which is not part of these images. Build it first (see `apps/ui/README.md`),
then pass the output directory:

    docker build -f deploy/docker/Dockerfile.server-omnigraph \
      --build-arg UI_DIR=apps/ui/.nsh/out/KnowledgeOps -t knowledge-ops/server-omnigraph:ui .

The directory must be inside the build context (the repository) and must contain `index.html`. Its
contents are copied to `/opt/ko/ui`. At start-up the entrypoint sets `KO_UI_DIR=/opt/ko/ui` only if
`index.html` is there; otherwise the server runs API-only. The default `UI_DIR` is an empty
directory (`deploy/docker/no-ui`).

**Image properties.** Both images run as uid and gid `10001` (no root, no shell login), keep no
secret in a layer, expose port 8080, and check `GET /healthz` every 10 seconds on the port `KO_BIND` names (`ko-healthcheck`: a wildcard address is probed through loopback, no proxy is used). Set `KO_BIND` to another port and the check follows it; `EXPOSE`, the Service and the port mapping are yours to change too. They are built to
run with a read-only root filesystem. `/tmp` must then be a tmpfs. The omnigraph server is meant to write only under `/data`; that was
not tested with a read-only root filesystem. The omnigraph image declares `/data` as a volume.

## 4. Running locally with compose

    cp deploy/.env.example deploy/.env       # then set KO_DEV_TOKEN, ANTHROPIC_API_KEY, POSTGRES_PASSWORD
    docker compose -f deploy/compose.yaml up --build
    curl -fsS http://127.0.0.1:8080/healthz

What runs by default: `ko-server` (the persistent server, port 8080 on 127.0.0.1, data in the named
volume `ko-data`) and `dex` (port 5556 on 127.0.0.1, the test sign-in). The server runs in the Dex container's network so that both it and your browser use the issuer `http://localhost:5556/dex`: the server accepts a plain-http issuer only on loopback, so an issuer such as `http://dex:5556` is refused at start. `postgres` runs only
with `--profile postgres`; the server uses it only when `KO_DATABASE_URL` points at it (see
`deploy/.env.example`). `KO_MASTER_KEY` is required: the server keeps its vault in `/data/vault`.

Compose needs `POSTGRES_PASSWORD` even when the postgres profile is off, because the service
definition interpolates it. Set any value in `deploy/.env`.

The compose file sets the server to `read_only: true`, `cap_drop: ALL` and
`no-new-privileges`. The only writable paths are `/data` (the volume) and `/tmp` (tmpfs).

Compose publishes ports on `127.0.0.1` only. Do not change that without a TLS terminator in front.

## 5. Deploying to Kubernetes with Helm

**Prerequisites.** An image you built and pushed to a registry the cluster can pull from; an
Ingress controller and a TLS certificate for the host; a StorageClass that supports
`ReadWriteOnce`; and a Secret you create yourself (the chart never holds values):

    kubectl create namespace knowledge-ops
    kubectl -n knowledge-ops create secret generic knowledge-ops-secrets \
      --from-literal=KO_DEV_TOKEN="$(openssl rand -hex 32)" \
      --from-literal=ANTHROPIC_API_KEY="$ANTHROPIC_API_KEY"
    # Also add OPENAI_API_KEY (provider openai), KO_OIDC_CLIENT_SECRET, KO_MASTER_KEY,
    # KO_DATABASE_URL, KO_MAIL_API_KEY and KO_BOOTSTRAP_ADMIN_EMAIL, only when the matching
    # feature is enabled in values (section 6).

Create the TLS Secret named by `ingress.tls.secretName` (or let cert-manager issue it).

**Install.** Set the image and the host in a values file, then:

    helm lint deploy/helm/knowledge-ops -f my-values.yaml
    helm upgrade --install ko deploy/helm/knowledge-ops -n knowledge-ops -f my-values.yaml

The chart creates a StatefulSet named `<release>-knowledge-ops` with one pod and one volume
claim (`data`, mounted at `/data`), a ClusterIP Service on port 80, the Ingress, the NetworkPolicy
and the PodDisruptionBudget. A ConfigMap holds the non-secret environment. Every secret is an
environment variable read from `secrets.name`.

**Single writer.** ADR 0006 (decision D6) states that Omnigraph supports one writer process per
graph, and `ko-server-omnigraph` holds the tenant registry in one data directory. So the chart
deploys a StatefulSet with `replicas: 1`, and the rolling update stops the old pod before it starts
the new one, so two writers never open the same volume. **Horizontal scaling of writers is not
supported yet.** Do not raise `replicas`, and do not run two releases on one volume. A Deployment
with a surge would break this guarantee, which is why the chart does not use one.

**Several server processes (spec 0070, 0075).** With `KO_DATABASE_URL` set, what server processes share
is the control plane in Postgres: the tenant registry, the usage meter, cookie sessions (a session
made on one process is honoured by the others, and signing out on one ends it everywhere), one-time
download tickets (a ticket issued by one process redeems, once, on another; only its hash is
stored) and the job queue (a job is leased by one process at a time, so it runs once; a job whose
process died is taken again when its lease ends, and that counts as a failed attempt). The lease is
30 seconds unless `KO_JOB_LEASE_SECS` (30 to 86400) says otherwise; a running job renews its lease
every third of that (spec 0111), so the lease need not outlast the job. Migrations are safe to start together. With the in-memory or the Omnigraph store what is **not**
shared is each tenant's graph, its files and its search index: a tenant's graph is opened by one
process (above), so the processes are not interchangeable replicas of one tenant.

**`ko-server` on Postgres (spec 0121, `KO_STORE=postgres`).** The graphs are in the database too
(`ko-store-pg`), so what a restart keeps is: every graph (chat saves, interviews, uploaded files'
records, the ledger), the tenant registry, the job queue (a job queued before a stop runs after the
start), cookie sessions and download tickets. What it does not keep: the embedding index (it is
rebuilt at every start), the dev bearer token table (made again from `KO_DEV_TOKEN`), and a vault
that is not on a volume (`KO_VAULT_DIR` must survive the restart, or sealed sources cannot be
read). Several `ko-server` processes may serve **one tenant** on one database: writes go through the
store's per-branch lock, so no acknowledged write is lost, and a job is leased by one process at a
time. Residual: each process queues its own scheduled tick for every tenant, so a scheduled skill
can be queued twice in a tick interval, and the start-up crash repair of two processes starting at
once may queue the ingest of the same uningested source twice. Both are idempotent in what they
store, not in what they cost. The store is not the default: set `KO_STORE=postgres`.

**Erasure on Postgres.** The purge rewrites the erased text in the database and scrubs the tenant's
text partition (`VACUUM FULL`) so the old tuples leave the data files; it cannot do that while a
session, prepared transaction, replication slot or replica holds a snapshot older than the purge.
Then the server tries the scrub again after 0.5 s and 1 s, and if it still cannot finish it logs the
counts (never text), leaves the erasure `pending` (never `done`, no dead-lettered job) and the purge
check queues it again every tick once the erasure is more than an hour old. Keep long transactions
away from this database. WAL, backups and replicas keep the text until their retention ends: see
`crates/store-pg/AGENTS.md`, "What the crate cannot do".

A process only leases the jobs of tenants it can serve: the registered tenants whose graph its store
holds (for `ko-server`, the graphs in its own memory; for a persistent host, every tenant whose data
directory it has opened). A job for any other tenant is left in the queue for the process that holds
it, untouched: it is not run, not failed, and its attempt count does not move, so a second process
or a rolling restart cannot dead-letter interview work or a purge. If no running process holds the
tenant (its process is down), the job stays queued. Every drain, each process logs at warn, once
per tenant and kind of job, `queued jobs for a tenant this process does not serve` with the tenant
id, the kind (for example `interview_work`) and a count, never any text; with several processes each
logs the jobs the others hold, so read it as "waiting for someone else", and worry when it keeps
growing for a tenant whose process is up. Queued work is drained in the background, every
`KO_JOB_POLL_SECS` seconds (1 to 3600, default 5), so it does not wait for the next request.

What still prevents several replicas of one tenant: its graph is held by one process, so a request
for that tenant that reaches another replica does not find it (and the in-memory `ko-server`
makes an empty graph for a registered tenant it has none for; it is a dev server, and what one
process knows the other does not). Until a tenant's graph can be opened by several processes, keep
`replicas: 1`. There is no leader election: every process takes the jobs it can serve, and the
repair and purge jobs are idempotent.

**Availability.** A single pod means that restarts, node drains and upgrades cause downtime. The
PodDisruptionBudget uses `maxUnavailable: 1`, which allows drains; `minAvailable: 1` would block
drains indefinitely.

**Egress.** The NetworkPolicy allows DNS and, for each CIDR in `networkPolicy.egress.cidrs`, TCP
to the ports in `networkPolicy.egress.ports` (default 443). Kubernetes NetworkPolicy matches IP
addresses, not names. List the address ranges of your model provider and identity provider, or use
a CNI with FQDN policies (for example Cilium). With no CIDRs the server cannot reach any provider.
A tenant can point a provider at a custom URL in Settings. Private addresses are refused unless
`KO_ALLOW_PRIVATE_MODEL_HOSTS` is set on `ko-server` (not on `ko-server-omnigraph`), and link-local
addresses are never allowed. The egress policy is the outer limit either way.

**Ingress.** TLS is required; the chart has no plain-HTTP option. `ingress.host` must match
`KO_PUBLIC_URL` once sign-in lands.

**Region.** `region` is written to a label (`knowledge-ops/region`). No code reads it. The
bootstrap tenant is created with region `dev` (`crates/api/src/serve.rs`). Plan section 7 wants one
release per region, with each tenant pinned to a region. That enforcement is not built.

**Upgrade and rollback.** `helm upgrade` replaces the pod in place (see the single-writer paragraph). The data
volume is kept across upgrades. Helm does not remove the PersistentVolumeClaim on uninstall, so
delete it deliberately if you want the data gone.

**Verified on one small cluster.** CI installs the chart on a kind cluster with the image it
just built (`.github/workflows/images.yml`, spec 0081): defaults for pod security, NetworkPolicy,
Ingress and PodDisruptionBudget, vault on. The pod becomes ready through its probes, answers
`/healthz`, refuses a request without the token, accepts a write, and after the pod is deleted the
new pod has that write on the same volume. The same job then upgrades the release to a second
image tag (the pod rolls, the write is still there) and moves the control plane to a Postgres
running in the cluster, with the NetworkPolicy opened only for DNS and the cluster's own ranges
on port 5432 (spec 0084). **Not verified:** a real ingress controller and certificate, a cloud
volume class, more than one node, an upgrade between different chart versions, a managed
Postgres, sign-in inside the cluster, and graphs on a bucket inside the cluster.

## 6. Environment variable reference

These are the variables the code reads, taken from `crates/api/src/main.rs`,
`crates/api/src/config.rs`, `crates/api/src/serve.rs`, `crates/api/src/ui.rs`,
`backends/omnigraph/src/bin/ko-server-omnigraph.rs` and `crates/control/src/hosts.rs`. Since spec
0048 `ko-server` and `ko-server-omnigraph` read the same environment through one function
(`ko_api::assemble`); a variable listed as "both" behaves the same in each. The Helm column gives
the value key in `values.yaml`.

| Variable | Read by | Default | Required | Helm key | Meaning |
|---|---|---|---|---|---|
| `KO_BIND` | both | `127.0.0.1:8080` | no | `server.bind` | Address to listen on. Containers set `0.0.0.0:8080`. |
| `KO_DATA_DIR` | omnigraph only | none | **yes** | `server.dataDir` | Data directory. Graphs go in `$KO_DATA_DIR/graphs`, the tenant registry in `$KO_DATA_DIR/tenants.json`. The directory is created if missing. The image sets `/data`. |
| `KO_GRAPH_ROOT` | omnigraph only | `$KO_DATA_DIR/graphs` | no | `objectStorage.root` (with `objectStorage.enabled`; endpoint, region and the two key names beside it) | Where tenant graphs live: a path, or `s3://bucket/prefix` (spec 0078; credentials and endpoint from the `AWS_*` variables). Any other scheme is a start-up error. Run against Garage only, see section 7. |
| `KO_S3_ALLOW_UNCONDITIONAL_POINTER` | omnigraph only | unset | no | `objectStorage.allowUnconditionalPointer` | `1` lets the erasure purge run on an S3 server that does not enforce conditional writes. Only with exactly one server process per bucket. |
| `KO_DEV_TENANT` | both | `dev` | no | `server.devTenant` | Slug of the bootstrap tenant. |
| `KO_DEV_TENANT_NAME` | both | the slug, capitalised | no | not set | Display name of the bootstrap tenant (`serve.rs`). |
| `KO_DEV_ADMIN_EMAIL` | both | `admin@dev.example` | no | `server.devAdminEmail` | Email of the bootstrap admin. |
| `KO_DEV_TOKEN` | both | none | one of this or `KO_OIDC_ISSUER` | `secrets.devToken` (Secret) | Bearer token of the bootstrap admin. Dev tokens exist only while it is set. The server refuses to start with neither this nor `KO_OIDC_ISSUER`. Treat it as a password, and leave it unset in production once sign-in works. |
| `KO_DEV_TOKEN_SIGNIN` | both | `off` when mail or OIDC sign-in is set up, else `on` | no | not set | Spec 0217: whether `/auth/config` offers the dev token box on the sign-in screen. `on` or `off`. Wrong dev token guesses are rate limited per client either way. See docs/DEPLOY-SIGNIN-LIMITS.md. |
| `KO_PROVIDER` | both | `anthropic` | no | `server.provider` | `anthropic` or `openai`, case-insensitive. Sets the environment default model provider. |
| `ANTHROPIC_API_KEY` | both | none | **yes** with `anthropic` | `secrets.anthropicApiKey` (Secret) | Anthropic API key. |
| `KO_MODEL` | both | `claude-fable-5-2` (anthropic) | **yes** with `openai` | `server.model` | Model name. |
| `KO_OPENAI_BASE_URL` | both | `https://api.openai.com` | no | `server.openaiBaseUrl` | Base URL of an OpenAI-compatible endpoint. |
| `OPENAI_API_KEY` | both | a placeholder | no | `secrets.openaiApiKey` (Secret) | Key for the OpenAI-compatible endpoint. The placeholder suits endpoints where the network injects the credential. |
| `KO_UI_DIR` | both (`serve.rs`) | unset | no | not set | Serves the built web UI from this directory on the API's origin. Must contain `index.html`; a missing directory or file is a start-up error. The image sets it through the entrypoint when a UI is present. |
| `KO_ALLOW_PRIVATE_MODEL_HOSTS` | both | unset (refused) | no | `server.allowPrivateModelHosts` | `1` or `true` lets a tenant point a self-hosted provider at a loopback or private address. Link-local addresses, including the cloud metadata address, are never allowed. Both servers read it since spec 0048. A tenant's own model URL is dialled at the address that passed this check (no second lookup) and does not go through `HTTPS_PROXY` unless `KO_TENANT_MODEL_EGRESS=proxy`. |
| `KO_TENANT_MODEL_EGRESS` | both | `direct` | no | `server.tenantModelEgress` | `direct` or `proxy` (spec 0076); anything else, or `proxy` with no `HTTPS_PROXY`/`ALL_PROXY`, is a start-up error. Set `proxy` only where a proxy is the only way out: tenant-supplied model URLs then go through that proxy, honouring `NO_PROXY`. **The pin does not hold through a proxy**: the client puts the host name in `CONNECT` (checked against `reqwest` 0.12.28), so the proxy resolves it again. The address is still checked before every call, but between that check and the proxy's lookup a name can be re-pointed. **The proxy must itself refuse private, loopback and link-local destinations (including the cloud metadata address)**; this deployment cannot enforce it. Plain `http` tenant URLs are refused through a proxy; list in-cluster model hosts in `NO_PROXY` and they are dialled directly at the checked address instead. The server still needs DNS for the name, to run the check. With `direct` and `HTTPS_PROXY` set, a failed connection test says that direct egress is not possible. Embeddings and speech do not use this setting. |
| `HTTPS_PROXY` / `NO_PROXY` | both | unset | no | `server.httpsProxy`, `server.noProxy` | The usual proxy variables. Platform calls (the environment's own provider) always honour them; tenant model calls only with `KO_TENANT_MODEL_EGRESS=proxy`. No credentials in the chart (it is a ConfigMap). |
| `RUST_LOG` | both | `info` | no | `server.logLevel` | Log filter (`tracing` `EnvFilter`). |

Notes:

- Secret values never appear in the chart, the compose file, or the logs. Keys are read from the
  environment and held in memory (see section 7).
- Model settings in Settings are not wired into `ko-server-omnigraph`. It returns HTTP 501 for them
  (`docs/HANDOFF.md`). The environment default above is the only model it uses.
- `/healthz` needs no token. Everything under `/v1` and `/mcp` needs the bearer token.

### Added by spec 0048 (read by both servers)

All of these are optional unless a row says otherwise. A feature whose variables are unset is off,
and the server says nothing is configured (HTTP 501) rather than guessing.

| Variable | Default | Helm key | Meaning |
|---|---|---|---|
| `KO_DATABASE_URL` | unset | `postgres.enabled`, Secret key `postgres.urlKey` | Postgres connection URL. Moves the tenant registry, the usage meter, cookie sessions and the job queue into Postgres; migrations run at start. Unset: the backend's own registry (`tenants.json` on the omnigraph server, memory on `ko-server`), an in-memory meter and queue, memory sessions. A Secret value. Tested against a real Postgres 16: the suite run with `KO_TEST_DATABASE_URL` (204 tests), two server processes sharing one database (spec 0070), a session across a restart (spec 0083), and inside a kind cluster in CI (spec 0084). |
| `KO_STORE` | `memory` (until a later spec changes the default) | not in the chart yet | Where `ko-server` keeps the graphs: `memory` (lost at exit) or `postgres` (spec 0121). Anything else is a start error. `ko-server-omnigraph` does not read it. With `postgres`: `KO_DATABASE_URL` is required (registry, queue, sessions must outlive the process like the graphs), `KO_STORE_DATABASE_URL` is optional, the vault must be durable (`KO_VAULT_DIR` and `KO_MASTER_KEY`) for uploads and erasure, group commit is on, tables are created at start, and `KO_EXIT_WHEN_IDLE_SECONDS` is accepted. The start log says `store="postgres"`, never the URL. |
| `KO_STORE_DATABASE_URL` | the value of `KO_DATABASE_URL` | not in the chart yet | Postgres URL for the graphs when `KO_STORE=postgres`, if they should live in another database than the control plane. A Secret value, never logged. The role needs CREATE on its schema (one partition table is made per tenant) and, for the scrub to see every blocking session, `pg_read_all_stats`. |
| `KO_VAULT_DIR` | unset | `vault.dir` | Directory for sealed blobs and secrets. Must be given together with `KO_MASTER_KEY`. Put it on a persistent volume (the chart's default is `/data/vault`). |
| `KO_MASTER_KEY` | unset | `vault.enabled`, Secret key `vault.masterKeyKey` | Base64 of 32 random bytes (`openssl rand -base64 32`), the local key that wraps every per-source key and secret. A Secret value. Losing it makes stored secrets and sealed sources unreadable. A cloud KMS replaces it in production; that is not built. |
| `KO_OIDC_ISSUER`, `KO_OIDC_CLIENT_ID`, `KO_OIDC_CLIENT_SECRET` | unset | `oidc.*`, Secret key `oidc.clientSecretKey` | OpenID Connect sign-in. All three, plus `KO_PUBLIC_URL`, turn it on. The client secret is a Secret value. An issuer whose certificate comes from a private CA is trusted by setting `SSL_CERT_FILE` to that CA's PEM file for the server (run that way against Dex); plain http is accepted only for a loopback issuer. After the provider rotates its signing key the server fetches the new one on demand, at most once every 30 seconds: a sign-in inside that window is refused with a readable message and works on retry. |
| `KO_OIDC_NAME` | `Sign in` | `oidc.name` | Label of the sign-in button. |
| `KO_OIDC_ALLOWED_DOMAINS` | unset | `oidc.allowedDomains` | Comma-separated email domains allowed to sign in. |
| `KO_PUBLIC_URL` | unset | `oidc.publicUrl` | The site's public URL, for the redirect URI `/auth/callback` and the same-origin check, and the origin of emailed sign-in links (spec 0208, below). Must match `ingress.host`. |
| `KO_INSECURE_COOKIES` | unset | not set | `1` makes session cookies non-`Secure`, for plain-HTTP local development only. Never set it in production. |
| `KO_MODEL_MAX_CONCURRENCY` | `8` | `server.modelMaxConcurrency` | The most model calls in flight at once per provider and model (1 to 32). The limit halves when the provider answers "rate limit reached" and recovers on success; lower it for a provider with a small request allowance. |
| `KO_MAX_RUNS_PER_PERSON` | `3` | none: the chart has no key for it yet | Answers one person may have running at once, across threads (1 to 20; anything else stops the server at start, naming the variable). One more is refused with HTTP 429 `too_many_running`; a second ask in a thread where the person already has one running is 409 `already_asking`. Answers run on the server (spec 0229): closing the page does not stop them. The registry is in memory, so a restart loses answers in flight; one server process (`replicas: 1`) is assumed. |
| `KO_ERASURE_PURGE_DAYS` | `30` | none: the chart has no key for it yet (the compose file passes no value either, so the default applies) | Days within which the text of an erased item must be purged from stored history, **and within which every backup taken before the erasure must have expired** (1 to 365; anything else stops the server at start, naming the variable). An erasure whose purge has not run after this many days is reported "overdue". See "Erasure" below. |
| `KO_MODEL_THINKING` | unset | none | `on` or `off`, only with `KO_PROVIDER=openai` on a server other than OpenAI's (Z.ai): sent as the provider's `thinking` switch. Set `off` for glm-5.4, which can otherwise spend its whole output limit on reasoning. |
| `KO_EMBEDDINGS_BASE_URL`, `KO_EMBEDDINGS_MODEL`, `KO_EMBEDDINGS_DIMENSIONS` | unset | `embeddings.*` | The embedding endpoint (OpenAI-compatible) and the vector size. All three together turn the semantic search index on; `KO_EMBEDDINGS_DIMENSIONS` is required with them (1 to 16384). |
| `KO_INDEX_DIR` | unset (in memory) | `server.textIndexDir` | A directory for the text search index (ADR 0017): one subdirectory per tenant, created if missing, rebuilt from the graph when absent. Search always goes through this index at the head of `main`; the variable only decides where it lives. Unset: in memory, rebuilt after every restart. The directory holds the words of every node (not their text, but the words), so give it the same disk protection as the database; an erasure's purge rewrites its files so no term of the erased text remains, and clears the tenant's index (rebuilt on the next search) if it cannot prove that. |
| `KO_EMBEDDINGS_API_KEY` or `KO_EMBEDDINGS_KEY_NAME` | unset | Secret key `embeddings.apiKeyKey` | The key: either its value, or (`KEY_NAME`) the name of the environment variable that holds it. A Secret value. |
| `KO_EMBEDDINGS_SELF_HOSTED` | unset | `embeddings.selfHosted` | `1` marks the endpoint as self-hosted, which a regulated workspace requires. |
| `KO_STT_BASE_URL`, `KO_STT_MODEL` | unset | `speech.stt.*` | Speech-to-text (OpenAI-compatible `/audio/transcriptions`). Both together turn voice interviews on; without them `POST /v1/interviews/{id}/voice` is HTTP 501. |
| `KO_STT_API_KEY` or `KO_STT_KEY_NAME`, `KO_STT_SELF_HOSTED` | unset | Secret key `speech.stt.apiKeyKey`, `speech.stt.selfHosted` | As for embeddings. |
| `KO_STT_LOCAL_MODEL` | unset | none | Speech-to-text inside the server (spec 0213): the path to a whisper.cpp ggml model file. Takes precedence over `KO_STT_BASE_URL`. Needs a server built with the `local-stt` feature (the Fly and Docker images are). The model loads in the background after the port opens; until then `POST /v1/speech/transcribe` answers 503. The Fly image bundles `ggml-base.en-q5_1.bin` at `/opt/ko/models/`, checked against a pinned SHA-256 at build. |
| `KO_VIDEO_MAX_MB`, `KO_FFMPEG` | 500, `ffmpeg` on `PATH` | none | Video in the vault (spec 0214): the largest video the server keeps, and the ffmpeg it runs to read a video's length, frames and sound. A workspace admin may set a lower cap. |
| `KO_TTS_BASE_URL`, `KO_TTS_MODEL`, `KO_TTS_VOICE` | unset, voice `alloy` | `speech.tts.*` | Text-to-speech, so the interviewer's reply also comes as audio. Optional. |
| `KO_TTS_API_KEY` or `KO_TTS_KEY_NAME`, `KO_TTS_SELF_HOSTED` | unset | Secret key `speech.tts.apiKeyKey`, `speech.tts.selfHosted` | As for embeddings. |
| `KO_QUOTA_QUESTIONS_PER_DAY` | unlimited | `quotas.questionsPerDay` | Questions each workspace may ask per UTC day. Over the limit: HTTP 429 `quota_exceeded`, no model is called. The call that crosses the limit completes; the next is refused. |
| `KO_QUOTA_TOKENS_PER_DAY` | unlimited | `quotas.tokensPerDay` | Model tokens (input plus output) each workspace may use per UTC day; same behaviour. |
| `KO_QUOTA_STORAGE_BYTES` | unlimited | not in the chart yet | Bytes of stored files each workspace may keep, counting unfinished part-uploads (spec 0216). Over the limit: HTTP 429 `quota_exceeded` with a plain message. The Fly app sets about 2 GB on its 3 GB volume. |
| `KO_MIN_FREE_MB` | `300` | not in the chart yet | Free space the data directory must keep (spec 0216). An upload or part that would go below it is refused with HTTP 507 `insufficient_storage`. |
| `KO_SLACK_SIGNING_SECRET` | unset | `slack.enabled`, Secret key `slack.signingSecretKey` | Mounts the Slack routes (`/slack/*`). A Secret value. Needs `KO_SLACK_BOT_TOKEN`. |
| `KO_SLACK_BOT_TOKEN` | unset | Secret key `slack.botTokenKey` | The bot token used to post replies. A Secret value. |
| `KO_SLACK_API_BASE` | `https://slack.com/api/` | `slack.apiBase` | Slack's API address, for a test double. |

**The vault rule.** The vault holds provider keys, the Slack mapping and the keys of sealed
sources, so a throwaway one would make them unreadable after a restart:

- `KO_VAULT_DIR` and `KO_MASTER_KEY` both set: a durable vault.
- Neither set, and no `KO_DEV_TOKEN`: the server refuses to start.
- Neither set, with `KO_DEV_TOKEN`: `ko-server` (memory graphs) gets an in-memory vault, and
  `ko-server-omnigraph` (graphs on disk) gets **no** vault, so erasing a source answers HTTP 501
  `erasure_unavailable` and the Slack mapping cannot be stored. Set both variables to fix that.
- Only one of the two set: the server refuses to start.

**Slack.** After the routes are mounted, a workspace admin ties a Slack team to the workspace with
`PUT /v1/settings/slack/team` (`{"team":"T0123ABC"}`) and each Slack user to a person with
`PUT /v1/settings/slack/users/{slack_user}` (`{"person":"<person id>"}`). Slack reads nothing for a
team or user that is not mapped. Matching users by email is not done.

**Erasure.** Erasing a source, a person's sources or a file (and an item deleted at a connector)
makes its text unreadable at once: the key is shredded and every read shows `[erased]`. The store
is append-only, so the commits written before that still hold the old text; a purge job, queued
when the erasure has settled, rewrites those stored versions in place to the erased form. What you
promise, and what to configure:

- **The period is one number, `KO_ERASURE_PURGE_DAYS` (default 30).** The purge must have run, and
  **every backup taken before the erasure must have expired, within that many days.** Set the
  retention of volume snapshots, database dumps and file copies of `/data` and Postgres **at or
  below it.** A backup older than the period still holds the erased text, and nothing here reaches
  into a backup: if you keep backups longer, you keep the text longer, and an erased person's
  request is not met.
- **See the state:** the erase calls (`DELETE /v1/sources/{id}`, `POST /v1/people/{id}/erase`,
  `DELETE /v1/files/{id}`) answer with `purge: {state, erased_at, purged_at, due_at, reason}`, and
  admins list every erasure with `GET /v1/admin/erasures` or in the web UI under Admin, Erasures.
  `state` is `pending`, `done` or `overdue` (pending past the period). Ids and times only, never
  text.
- **A purge that did not run is queued again** by the scheduled tick (`KO_TICK_SECS`, every 15
  minutes by default) and by a purge check every 30 minutes (an erasure pending for more than an
  hour with no purge job waiting). A store that cannot purge at all is not retried: the
  erasure stays `pending`, then `overdue`, with a `reason`, and the server logs a warning with the
  tenant id once per tick. That is a gap to fix (use a backend that supports the purge), never a
  silent success.
- **What is not removed from history:** backups (above); text a person typed themselves that
  merely quoted the erased text (their own chat messages, a conflict's resolution note,
  interviewer replies, Slack channel context, a chat answer that quoted an attached file); the
  titles of a connector's documents; and anything on a store that cannot purge. `crates/graph/AGENTS.md`
  lists the types and why.

Notes for operators:

- `KO_DEV_TOKEN` is optional when sign-in is configured. Without it the only way in is OpenID Connect.
- The semantic index is held in memory. The server refills it for every workspace in the
  background after a start; **Settings, Search, "Rebuild search index"** (`POST /v1/admin/reindex`)
  queues the same rebuild on demand.
- Every administrative action (erasure, role changes, reindex, Slack mapping, each audit export)
  leaves an entry in the audit ledger; admins export it from Settings or with
  `GET /v1/audit?since=&until=&cursor=` (JSON lines, newest first, the next page's cursor in the
  `X-Next-Cursor` header). Entries hold ids and counts, never content.

### Added by specs 0097, 0100, 0103 and 0104 (read by both servers)

Every row has a key in the Helm chart (`values.yaml`) and an entry in `deploy/compose.yaml`.
Secrets are read from the Secret named in `secrets.name` (a key name in the chart, `deploy/.env`
in compose); the chart and the compose file never hold a value.

| Variable | Default | Helm key | Meaning |
|---|---|---|---|
| `KO_SHUTDOWN_GRACE_SECONDS` | `25` (0 to 600) | `server.shutdownGraceSeconds` | How long a stop (SIGTERM, SIGINT) waits for requests in flight and running jobs, then exits 0. The chart refuses to render unless `terminationGracePeriodSeconds` is at least this plus 10 (default 45 against 25), so Kubernetes does not kill the pod mid-stop. |
| `KO_EXIT_WHEN_IDLE_SECONDS` | unset = never (1 to 86400) | `server.exitWhenIdleSeconds` | Exit 0 after this long with no request, job or due duty. **Leave unset on Kubernetes**: the StatefulSet restarts a pod that exits, so it would only restart. It is for a platform that stops an exited Machine (`docs/DEPLOY-FLY.md`). `ko-server` refuses it with `KO_STORE=memory` (memory graphs would be lost) and accepts it with `KO_STORE=postgres`. |
| `KO_WAKE_INTERVAL_SECONDS` | unset (1 to 604800) | `server.wakeIntervalSeconds` | The period of an outside cron that calls `/healthz` to start a stopped process. Work due sooner keeps the process up; work due later waits for the wake. |
| `KO_TICK_SECS` | `900` (0, or 30 to 86400) | `server.tickSeconds` | Seconds between the scheduled ticks queued for each tenant the process serves: scheduled skills, connector syncs (every tick), the purge retry, the popular pack refresh. `0` is off. A tick with nothing due makes no model call. With connectors, set it at least as high as `KO_WAKE_INTERVAL_SECONDS` if the process should sleep between wakes. Set with `--set-string`, so `0` is not read as unset. |
| `KO_JOB_POLL_SECS` | `5` (1 to 3600) | `server.jobPollSeconds` | Seconds between background drains of the job queue. |
| `KO_JOB_LEASE_SECS` | `30` (30 to 86400) | `server.jobLeaseSeconds` | How long a leased job stays invisible to other processes on the Postgres queue without a heartbeat. A running job renews it every third of this. Read by `ko_api::assemble`. |
| `KO_INGEST_COALESCE` | `20` (1 to 100; 1 = off) | not in the chart yet | How many waiting saves of one tenant, with the same scopes and labels, are ingested as one job (specs 0110, 0111). |
| `KO_PACK_REFRESH_DELAY_SECS` | `30` (0 to 3600; 0 = rebuild inside the save's job) | not in the chart yet | Seconds between a save and the rebuild of the packs it made stale. One refresh job per tenant covers every save in the window; erasure and retraction rebuild at once (spec 0164, ADR 0018). |
| `KO_DEV_TENANT_NAME` | the slug, capitalised | `server.devTenantName` | Display name of the bootstrap tenant. |
| `KO_DEV_ACCESS` | unset (nobody) | `dev.access` | Comma-separated list of operator staff who may file change requests from the live app (spec 0097; the entry format is in `crates/api/src/dev/access.rs`). Grants nothing over tenant data. |
| `KO_DEV_REPO` | unset (requests stay queued) | `dev.repo` | `owner/name` of the repository whose workflow receives a change request. Setting it needs the dispatch token. |
| `KO_DEV_WORKFLOW` / `KO_DEV_REF` / `KO_DEV_GITHUB_API` | `dev-request.yml` / `main` / `https://api.github.com` | `dev.workflow`, `dev.ref`, `dev.githubApi` | The workflow file, the ref and the API base for the dispatch. |
| `KO_DEV_DISPATCH_TOKEN` | none | `secrets` key `dev.dispatchTokenKey` (Secret) | **Secret.** A token that can only dispatch that workflow. Required when `KO_DEV_REPO` is set (the chart then reads it from the Secret). |
| `KO_DEV_CALLBACK_SECRET` | none | `secrets` key `dev.callbackSecretKey` (Secret) | **Secret.** Signs the CI callback that reports a change request's result. Needs `KO_DEV_REPO`. Empty key name: not set. |
| `KO_UI_CANARY_DIR` | unset | `dev.canaryDir` | Directory with one built UI per sub-directory, which a person with dev access can switch their own session to (spec 0100). Must exist at start (a missing directory is a start-up error), and on the volume (`/data/...`) because the root filesystem is read-only. The chart does not create it or fill it. |

### Added by spec 0208 (read by both servers)

Sign-in by emailed link and the first admin member (spec 0208, ADR 0022). Both `ko-server` and
`ko-server-omnigraph` build their sign-in with `SignIn::from_env` and serve through `serve_with`,
so both read every row below the same way. All are optional, and unset changes nothing. Every row
has a key in the Helm chart and an entry in `deploy/compose.yaml`; the two secret-like values are
read from the Secret named in `secrets.name` (a key name in the chart, `deploy/.env` in compose)
and never appear in a values file. `deploy/fly/fly.toml` sets the three plain ones in `[env]`
(`docs/DEPLOY-FLY.md` for the two Fly secrets).

| Variable | Default | Helm key | Meaning |
|---|---|---|---|
| `KO_MAIL_PROVIDER` | unset (emailed links off) | `mail.provider` | `resend` (case-insensitive) turns on sign-in by emailed link; any other value is a start-up error. When set, `KO_MAIL_API_KEY`, `KO_MAIL_FROM` and `KO_PUBLIC_URL` are each required, and a missing one stops the server at start with a message naming it. Unset: `POST /auth/magic/start` still answers 202 and sends nothing, `/auth/config` reports emailed links off, and an admin can still make a one-time link for a member (`POST /v1/members/{id}/signin-link`, 30 minutes) to hand over. The other variables of this table are not read for mail while it is unset. |
| `KO_MAIL_API_KEY` | none | Secret key `mail.apiKeyKey` (read only when `mail.provider` is set) | **Secret.** The provider's API key, sent as a bearer token to Resend's API. Never logged, and the sender follows no redirect with it. |
| `KO_MAIL_FROM` | none | `mail.from` | The sender, `Name <address>` or an address: not blank, at most 200 characters, no control characters (otherwise a start-up error). The address's domain must be verified with the provider; the server does not check that at start, and because mail is sent in the background a refused send is only logged (the start request has already answered 202). |
| `KO_PUBLIC_URL` | unset | `oidc.publicUrl` (the chart also writes it with `oidc.enabled: false` when `mail.provider` is set, and refuses to render without it then) | Already used for OIDC and the same-origin check (spec 0048 table above). For this spec: the origin of the emailed link, `<origin>/auth/magic/verify?token=...`; only the origin is kept, so a path is dropped. Required with `KO_MAIL_PROVIDER`. A value that is not an http(s) URL with a host is a start-up error. Without it, an admin-made link is returned as a path instead of an absolute URL. |
| `KO_APP_URL` | unset | none | Where the app's pages are also served from when that is not this server, such as the static front end on a Cloudflare Worker (docs/DEPLOY-EDGE.md). Cookie requests from that origin pass the same-origin check, and emailed sign-in links open it instead of `KO_PUBLIC_URL`. Only an `https` URL (or `http` on localhost) is accepted; anything else is a start-up error. |
| `KO_BOOTSTRAP_ADMIN_EMAIL` | unset | Secret key `secrets.bootstrapAdminEmail` (empty, the default: not set) | **Secret-like** (a personal address): keep it in the Secret, never in a values file. Read at start by `serve_with` (`crates/api/src/serve.rs`), before the port is bound. If the workspace `KO_DEV_TENANT` (default `dev`) has no active admin member (a dev token's identity does not count), this address, trimmed and lower-cased, becomes one: an existing member with it is reactivated and made admin, otherwise a new member is created. If an active admin member exists, nothing changes, so it is safe to leave set. A value that is not an email address is a start-up error. Never logged. It does not sign anyone in: that person still needs an emailed link (`KO_MAIL_PROVIDER`), OIDC, or a one-time link made by an admin. |
| `KO_WORKSPACE_ADMIN_EMAIL` | unset (no second workspace) | Secret key `secrets.workspaceAdminEmail` (empty, the default: not set) | **Secret-like** (a personal address). Spec 0236: the switch for a second workspace on the same server. At the first start with it, the workspace `KO_WORKSPACE_SLUG` is made, empty, with this address as its admin; later starts change nothing. The address must not belong to another workspace here (one address, one workspace; a plus-address of the same mailbox is another address), or nothing is made and one error line says so. Never logged. The admin signs in with an emailed link. |
| `KO_BOOTSTRAP_ADMIN_MOVE_TO` | unset (nobody moves) | Secret key `secrets.bootstrapAdminMoveTo` (empty, the default: not set) | **Secret-like** (a personal address). Spec 0237: when a member of `KO_DEV_TENANT` has the address of `KO_WORKSPACE_ADMIN_EMAIL`, they get this one instead, before the second workspace is made. They stay the same person: role, chats, files, tokens and sessions stay, and what the dev panel keeps by address follows (an entry of `KO_DEV_ACCESS` or `KO_DEV_OPERATORS` for the old address also counts for the new one while both settings are set). Refused, with nothing changed, when the address is taken or SCIM manages the workspace. It happens once and is safe to leave set. Read only with `KO_WORKSPACE_ADMIN_EMAIL`. Never logged. |
| `KO_WORKSPACE_SLUG` | `main` | `server.workspaceSlug` | The second workspace's slug: 2 to 63 of `a-z`, `0-9` and `-`. Not the slug of `KO_DEV_TENANT`. |
| `KO_WORKSPACE_NAME` | the slug | `server.workspaceName` | The name it is made with. A new name given in Settings is kept. |

Notes:

- **This does not change the start rule.** Both servers still refuse to start with neither
  `KO_DEV_TOKEN` nor `KO_OIDC_ISSUER` set, even with `KO_MAIL_PROVIDER` on.
- **Where the one-time links are kept.** With `KO_DATABASE_URL` they are in Postgres beside the
  sessions, so a restart or a second process neither loses nor reuses them. Without it they are in
  memory: a restart drops every pending link. An emailed link lasts 15 minutes, an admin-made one
  30 minutes, and each works once.
- **Egress.** The server must reach the mail provider's API over HTTPS. With the chart's
  NetworkPolicy, add its address range to `networkPolicy.egress.cidrs`.

## 7. Not production-ready

Each item below is a real gap, taken from `docs/HANDOFF.md`, the ADRs and the specs. None of them is
hidden behind a passing test.

- **Sign-in.** OpenID Connect works when configured (section 6). SAML is not built. Leave
  `KO_DEV_TOKEN` unset in production.
- **Provider keys are in the vault.** With `KO_VAULT_DIR` and `KO_MASTER_KEY` they survive a
  restart. Without a vault on the omnigraph server they cannot be stored.
- **No cloud KMS.** `KO_MASTER_KEY` is a local key. Production needs a KMS implementation of the
  vault's key-wrapping trait.
- **Object storage for graphs has run on one S3 server, not on AWS S3 or R2.** Set
  `KO_GRAPH_ROOT=s3://bucket/prefix` (spec 0078) with the usual `AWS_ENDPOINT_URL`, `AWS_REGION`,
  `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` (and `AWS_ALLOW_HTTP=true` for a plain-http
  endpoint); `KO_DATA_DIR` is still needed for the registry and files. `scripts/real/s3.sh` runs
  the server on Garage v1.0.1 and passes: store, restart, erase, purge, and no erased text in any
  object afterwards. **Garage does not enforce `If-None-Match`/`If-Match`.** The purge checks this
  first and refuses to run on such a server (erased text then stays in old versions and the
  erasure stays `pending`) unless `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1`, which is safe only with
  one server process per bucket. A purge refused this way shows `blocked: "storage_cannot_purge_safely"` on the erasure in `GET /v1/admin/erasures` and in the erase response (spec 0082); the check is made once per server start, so restart after changing the storage server. **Read cost on a bucket** was four to six seconds a read on Garage until spec 0086 (the engine does not cache reads at a named commit); the backend now reads the branch head through the engine's warm path and keeps a bounded in-memory image of each commit, and a file listing takes about 15 ms and 6 requests there. Still cold: reads of old commits, and a workspace whose item table is past about 2,000 rows or 4 MiB falls back to point queries; neither was measured at size. The chart's `objectStorage` values and the compose file pass these through (rendered only: CI installs the chart with graphs on the volume). The purge also runs in CI against an S3 emulator that enforces both conditions (LocalStack 4, `.github/workflows/s3.yml`): two purgers racing end with exactly one winner and one complete generation (specs 0087 and 0088). Several server processes on one bucket are still unsupported. Azure and GCS are refused.
- **One writer, one volume, one pod.** No horizontal scaling of writers; no failover. Losing the
  volume loses the data unless backups exist.
- **No backups.** Nothing snapshots `/data` or Postgres. An operator must add volume snapshots or
  file copies, with a restore test.
- **The Postgres control plane has run on one small database only.** Its tests pass against a
  real Postgres 16 (see `KO_DATABASE_URL` in section 6). Not covered: a managed Postgres,
  failover, connection limits under load, and backups. Without `KO_DATABASE_URL` the queue and
  meter are in memory and queued work is lost on restart.
- **Erasure removes derived text from stored history only after the purge, and not from backups.**
  Erasing makes text unreadable at once; the purge (section 6, "Erasure") rewrites old stored
  versions within `KO_ERASURE_PURGE_DAYS`, on a store that supports it. Backups must expire within
  the same period; that is the operator's duty and nothing checks it.
- **Merge, diff and search on the Omnigraph backend load whole snapshots** (ADR 0006), so cost grows
  with graph size.
- **The semantic index is in memory.** It is refilled after each start (and on demand), so
  semantic search is degraded for a while after a restart on a large graph.
- **DNS rebinding** on a tenant-supplied model URL is narrowed, not closed (`docs/HANDOFF.md`).
- **Region is a label.** Per-region releases and tenant pinning are not enforced.
- **No image publishing, no CI for these artefacts.** Images are built by hand; the registry, the
  signing and the release process are outside this spec.
- **The UI build is not part of the image.** It is built with a toolchain that lives outside this
  repository's Docker context (`apps/ui/README.md`).
- **No observability stack**, no autoscaling and no cloud-specific infrastructure (out of scope for
  spec 0043).
- **Cold builds are slow**: about 40 minutes for the persistent image.

## 8. Changing these artefacts

- Keep `values.yaml` and `docs/DEPLOY.md` section 6 in step. Each Helm key that maps to a variable
  is listed there.
- When a variable is added to `ko_api::assemble` or a server binary, add it to the table in
  section 6, the compose file and the chart together.
- Recheck `RUST_IMAGE`, `RUNTIME_IMAGE`, `CARGO_CHEF_VERSION` and the Dex image tag when you pin
  for a release.
