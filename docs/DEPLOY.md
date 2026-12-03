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
was started and answered `/healthz`. Neither happened for any artefact in this release.

| Artefact | Status | What ran |
|---|---|---|
| `Dockerfile.server` | Structural check only | A Python script checked stages, `USER`, `HEALTHCHECK`, `COPY` sources and digest pins. No daemon was reachable, so the image was **not built and not run**. |
| `Dockerfile.server-omnigraph` | Structural check only | As above. **Not built.** The cargo-chef dependency layer over `backends/omnigraph`, whose path dependencies live in `crates/`, is untested. |
| `deploy/docker/entrypoint.sh` | Syntax checked | `sh -n`. |
| `deploy/compose.yaml` | Validated | `docker compose config` (no daemon needed). Renders with `deploy/.env.example`; refuses to render without the required variables. Not started. |
| `deploy/dex/config.yaml` | Parsed; hash checked | YAML parse. The bcrypt hash of the test user verifies against `password`. Dex was not run. |
| Helm chart | Linted, rendered and validated | Helm 3.17.3 `lint`, `template` with defaults and with all optional features enabled. kubeconform 0.6.7 in strict mode against Kubernetes 1.30.0 schemas: 7 resources valid in each render. Not installed in a cluster. |
| `.dockerignore` | Written and reviewed | Not exercised by a build. |

The helm and kubeconform binaries were downloaded to scratch space (not installed system-wide) and
checked against the checksums published with the releases. Nothing was installed in a cluster.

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
ADR 0003). Later builds reuse the cargo-chef dependency layer until `backends/omnigraph/Cargo.lock`
or a manifest changes. The in-memory image compiles only the server crates and is much faster.

**Base images are pinned by digest.** Both Dockerfiles default to placeholders such as
`rust:1.100-bookworm@sha256:REPLACE-WITH-DIGEST`, so a build fails until you set real digests. To
refresh a digest:

    docker pull rust:1.100-bookworm
    docker image inspect --format '{{index .RepoDigests 0}}' rust:1.100-bookworm

Put the result into the `ARG RUST_IMAGE=` and `ARG RUNTIME_IMAGE=` lines (both Dockerfiles), or
pass `--build-arg RUST_IMAGE=rust:1.100-bookworm --build-arg RUNTIME_IMAGE=debian:bookworm-slim`
for a quick local build that is not pinned. The cargo-chef version is `ARG CARGO_CHEF_VERSION`,
pinned in `Dockerfile.server-omnigraph`.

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
secret in a layer, expose port 8080, and check `GET /healthz` every 10 seconds. They are built to
run with a read-only root filesystem. `/tmp` must then be a tmpfs. The omnigraph server is meant to write only under `/data`; that was
not tested with a read-only root filesystem. The omnigraph image declares `/data` as a volume.

## 4. Running locally with compose

    cp deploy/.env.example deploy/.env       # then set KO_DEV_TOKEN, ANTHROPIC_API_KEY, POSTGRES_PASSWORD
    echo '127.0.0.1 dex' | sudo tee -a /etc/hosts   # only if you want the sign-in test stack
    docker compose -f deploy/compose.yaml up --build
    curl -fsS http://127.0.0.1:8080/healthz

What runs by default: `ko-server` (the persistent server, port 8080 on 127.0.0.1, data in the named
volume `ko-data`) and `dex` (port 5556 on 127.0.0.1, for sign-in tries once spec 0040 lands).
`postgres` runs only with `--profile postgres`, and only once spec 0044 lands the server does not
use it.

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
    # Also add OPENAI_API_KEY (provider openai), KO_OIDC_CLIENT_SECRET, KO_MASTER_KEY and
    # KO_DATABASE_URL, only when the matching feature is enabled in values (section 6).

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

**Not verified.** The chart was linted and rendered, and the manifests validated against Kubernetes
schemas. It was not installed in a cluster. The probes, the Ingress, the NetworkPolicy and the
storage behaviour are untested in a real cluster.

## 6. Environment variable reference

These are the variables the code reads today, taken from `crates/api/src/main.rs`,
`crates/api/src/serve.rs`, `crates/api/src/ui.rs`, `backends/omnigraph/src/bin/ko-server-omnigraph.rs`
and `crates/control/src/hosts.rs`. The Helm column gives the value key in `values.yaml`.

| Variable | Read by | Default | Required | Helm key | Meaning |
|---|---|---|---|---|---|
| `KO_BIND` | both | `127.0.0.1:8080` | no | `server.bind` | Address to listen on. Containers set `0.0.0.0:8080`. |
| `KO_DATA_DIR` | omnigraph only | none | **yes** | `server.dataDir` | Data directory. Graphs go in `$KO_DATA_DIR/graphs`, the tenant registry in `$KO_DATA_DIR/tenants.json`. The directory is created if missing. The image sets `/data`. |
| `KO_DEV_TENANT` | both | `dev` | no | `server.devTenant` | Slug of the bootstrap tenant. |
| `KO_DEV_TENANT_NAME` | both | the slug, capitalised | no | not set | Display name of the bootstrap tenant (`serve.rs`). |
| `KO_DEV_ADMIN_EMAIL` | both | `admin@dev.example` | no | `server.devAdminEmail` | Email of the bootstrap admin. |
| `KO_DEV_TOKEN` | both | none | **yes** | `secrets.devToken` (Secret) | Bearer token of the bootstrap admin. The server refuses to start without it. Treat it as a password. |
| `KO_PROVIDER` | both | `anthropic` | no | `server.provider` | `anthropic` or `openai`, case-insensitive. Sets the environment default model provider. |
| `ANTHROPIC_API_KEY` | both | none | **yes** with `anthropic` | `secrets.anthropicApiKey` (Secret) | Anthropic API key. |
| `KO_MODEL` | both | `claude-fable-5-2` (anthropic) | **yes** with `openai` | `server.model` | Model name. |
| `KO_OPENAI_BASE_URL` | both | `https://api.openai.com` | no | `server.openaiBaseUrl` | Base URL of an OpenAI-compatible endpoint. |
| `OPENAI_API_KEY` | both | a placeholder | no | `secrets.openaiApiKey` (Secret) | Key for the OpenAI-compatible endpoint. The placeholder suits endpoints where the network injects the credential. |
| `KO_UI_DIR` | both (`serve.rs`) | unset | no | not set | Serves the built web UI from this directory on the API's origin. Must contain `index.html`; a missing directory or file is a start-up error. The image sets it through the entrypoint when a UI is present. |
| `KO_ALLOW_PRIVATE_MODEL_HOSTS` | `ko-server` only | unset (refused) | no | not set | `1` or `true` lets a tenant point a self-hosted provider at a loopback or private address. Link-local addresses, including the cloud metadata address, are never allowed. **`ko-server-omnigraph` does not read this variable**, so its tenants can use only public model hosts. |
| `RUST_LOG` | both | `info` | no | `server.logLevel` | Log filter (`tracing` `EnvFilter`). |

Notes:

- Secret values never appear in the chart, the compose file, or the logs. Keys are read from the
  environment and held in memory (see section 7).
- Model settings in Settings are not wired into `ko-server-omnigraph`. It returns HTTP 501 for them
  (`docs/HANDOFF.md`). The environment default above is the only model it uses.
- `/healthz` needs no token. Everything under `/v1` and `/mcp` needs the bearer token.

### Being added (not read by the code yet)

These variables are wired into the compose file and the Helm chart so a release is ready when the
specs land. **The server does not read them today.** Setting them has no effect until the named
spec is merged.

| Variable | Spec | Status | Purpose |
|---|---|---|---|
| `KO_OIDC_ISSUER` | 0040 | being added | OIDC issuer URL (for example Dex or a hosted identity provider). |
| `KO_OIDC_CLIENT_ID` | 0040 | being added | OIDC client identifier. |
| `KO_OIDC_CLIENT_SECRET` | 0040 | being added | OIDC client secret. A Secret value. |
| `KO_OIDC_NAME` | 0040 | being added | Label of the sign-in button. |
| `KO_PUBLIC_URL` | 0040 | being added | Public URL of the app, used for the redirect URI `/auth/callback`. |
| `KO_INSECURE_COOKIES` | 0040 | being added | `1` makes session cookies non-`Secure` for local plain-HTTP development only. Never set it in production. |
| `KO_MASTER_KEY` | 0039 | being added | Base64 of 32 random bytes; the local key-wrapping key of the vault (`LocalKms`). A Secret value. Losing it makes stored secrets unreadable. A cloud KMS replaces it in production; that is not built. |
| `KO_DATABASE_URL` | 0044 | being added, **name not fixed** | Postgres connection URL for the control plane. Spec 0044 does not name the runtime variable; this name is a placeholder. `KO_TEST_DATABASE_URL` in 0044 is for tests only. |

Spec 0040 keeps the dev token only while `KO_DEV_TOKEN` is set. Keep it secret until sign-in lands.

## 7. Not production-ready

Each item below is a real gap, taken from `docs/HANDOFF.md`, the ADRs and the specs. None of them is
hidden behind a passing test.

- **Sign-in is a dev token.** The running code has no OIDC, SAML or SCIM yet (spec 0040 is being
  added). The web UI keeps the token in memory.
- **Provider keys are in memory.** Keys entered in Settings are lost on restart. There is no
  production secret store. The vault (spec 0039) is being added, and it still needs a cloud KMS.
- **No cloud KMS.** `KO_MASTER_KEY` is a local key. Production needs a KMS implementation of the
  vault's key-wrapping trait.
- **Object storage for graphs is not built or tested.** The omnigraph server uses local disk only.
  S3, Azure and GCS were not exercised (ADR 0006, "Limits").
- **One writer, one volume, one pod.** No horizontal scaling of writers; no failover. Losing the
  volume loses the data unless backups exist.
- **No backups.** Nothing snapshots `/data` or Postgres. An operator must add volume snapshots or
  file copies, with a restore test.
- **No durable job queue.** The job queue and meter are in memory (`ko-server-omnigraph` says so).
  Queued work is lost on restart. Spec 0044 adds a Postgres queue, not yet built.
- **Control plane is not in Postgres yet.** The tenant registry is a JSON file. Spec 0044 is being
  added.
- **Merge, diff and search on the Omnigraph backend load whole snapshots** (ADR 0006), so cost grows
  with graph size.
- **Retrieval is lexical.** No vector search yet.
- **No erasure** of content yet (crypto-shredding is planned in spec 0039 and PLAN section 7).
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
- When a "being added" spec lands, move its variables from the table in section 6 into the reads
  table, check the code for the real name, and update the compose file and chart to match.
- Recheck `RUST_IMAGE`, `RUNTIME_IMAGE`, `CARGO_CHEF_VERSION` and the Dex image tag when you pin
  for a release.
