# 0084: The chart: bucket settings, an upgrade, and Postgres inside the cluster

- **Wave:** 36
- **Crates:** none
- **Depends on:** 0078, 0081

## Goal

Spec 0078 added `KO_GRAPH_ROOT` and `KO_S3_ALLOW_UNCONDITIONAL_POINTER` with no way to set
them from the chart or the compose file. Spec 0081 installed the chart once; an upgrade and
the Postgres control plane inside a cluster were never run.

## Files you own

`deploy/helm/**`, `deploy/compose.yaml`, `.github/workflows/images.yml`, `docs/DEPLOY.md`.

## Behaviour

1. Chart values `objectStorage.*` set `KO_GRAPH_ROOT`, `AWS_ENDPOINT_URL`, `AWS_REGION`,
   `AWS_ALLOW_HTTP`, `KO_S3_ALLOW_UNCONDITIONAL_POINTER` and read the two access keys from
   the Secret. Enabled without a root fails to render. The compose file passes the same.
2. In the persistent image's CI job, after the install: `helm upgrade` to a second image
   tag rolls the pod and the earlier write is still there; then a Postgres is started in
   the cluster, the chart is upgraded with `postgres.enabled` and a NetworkPolicy that
   allows only DNS and the cluster's ranges on port 5432, the server logs that the control
   plane is on Postgres, a write succeeds, the pod is deleted and the new pod has the write.
3. The object-storage render is checked in the same job.

## Acceptance tests

The `image (server-omnigraph)` job is green with these steps.

## Out of scope

Graphs on a bucket inside the cluster. Sign-in inside the cluster (needs TLS and a
browser). A managed Postgres.
