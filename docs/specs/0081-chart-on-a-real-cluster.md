# 0081: The Helm chart on a real cluster

- **Wave:** 35
- **Crates:** none
- **Depends on:** 0068
- **Plan reference:** `docs/DEPLOY.md` (the chart was only rendered, never applied)

## Goal

`deploy/helm/knowledge-ops` has never been installed anywhere. Install it on a real
Kubernetes cluster in CI.

## Files you own

`.github/workflows/images.yml`.

## Behaviour

In the `server-omnigraph` image job, after the container checks: create a kind cluster on
the runner, load the image just built, create the Secret the chart expects, `helm lint`,
`helm install --wait` with the chart's default pod security settings, NetworkPolicy,
Ingress and PodDisruptionBudget, vault on. Then: `/healthz` answers; a request without the
token is refused and one with it is served; a write that needs no model (the workspace's
model settings) succeeds; the pod is deleted, comes back ready, and the write is still there.

## Acceptance tests

The `image (server-omnigraph)` job is green with these steps.

## Out of scope

A managed cluster, a real ingress controller and certificate, a cloud volume class,
multi-node behaviour, upgrades between chart versions, Postgres and sign-in inside the cluster.
