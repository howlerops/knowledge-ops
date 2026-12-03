# 0043: Deployment artefacts

- **Wave:** 19
- **Kind:** tooling
- **Depends on:** 0030, 0035

## Goal

Nothing describes how to run this outside a developer's shell. Deliver container images, a
Helm chart and a local compose file, checked as far as the build environment allows and
honest about the rest.

## Files you own

- `deploy/**`, `docs/DEPLOY.md`, `.dockerignore`

## Deliverables

1. `deploy/docker/Dockerfile.server`: multi-stage build of `ko-server` (in-memory store,
   for demos) with the built UI copied in when present; `Dockerfile.server-omnigraph` for
   the persistent server (note the 40-minute cold build and use a cargo-chef style
   dependency layer); non-root user, read-only root filesystem compatible, healthcheck on
   `/healthz`, no secrets baked in, pinned base images by digest placeholders with a comment
   on how to refresh them.
2. `deploy/compose.yaml`: the persistent server with a named volume for `KO_DATA_DIR`,
   Postgres for the control plane (used once spec 0044 lands; wire the variables and mark
   them), and an OIDC broker (Dex) preconfigured with a static test user, so sign-in can be
   tried locally.
3. `deploy/helm/knowledge-ops/`: Deployment (stateless API), StatefulSet or PVC for the
   single-writer graph node as ADR 0006 requires (one writer process per graph: document
   that horizontal scaling of writers is not supported yet and why), Service, Ingress with
   TLS, ConfigMap, Secret references (never values), ServiceAccount, NetworkPolicy
   (egress only to the configured model provider hosts and the IdP), PodDisruptionBudget,
   resource requests, `securityContext` (non-root, no privilege escalation, read-only root
   filesystem, dropped capabilities), probes, and `values.yaml` with every setting
   documented. Region is a value (plan: region per tenant; one release per region).
4. `docs/DEPLOY.md`: how to build, configure and run each; the environment variable
   reference gathered from the code (`crates/api/src/main.rs`, `serve.rs`, the omnigraph
   binary, `ko-control`, `ko-vault` once present: read the code, do not guess); what is
   required for production that does not exist yet (list it plainly: a cloud KMS
   implementation, object storage for graphs, a durable queue, backups).

## Verification (do what the environment allows, and report exactly what ran)

- `docker` client is installed; check whether a daemon is reachable. If it is, build the
  in-memory server image and run it to `/healthz`. If not, say so; do not claim the images
  build.
- `helm` and `kubectl` are probably not installed. If they can be obtained as static
  binaries into scratch space (not system-wide), run `helm lint` and `helm template` and
  validate the rendered manifests with `kubectl apply --dry-run=client` or `kubeconform`.
  Otherwise validate the YAML structurally with a script and say that is all that was done.
- `docker compose config` if available.

## Out of scope

Terraform, a specific cloud, autoscaling, observability stack, CI publishing of images.
