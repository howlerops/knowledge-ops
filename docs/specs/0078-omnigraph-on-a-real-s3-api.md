# 0078: The persistent server on a real S3 API

- **Wave:** 35
- **Crates:** `ko-store-omnigraph` (the backend in `backends/omnigraph`)
- **Depends on:** 0074
- **Plan reference:** `docs/adr/0006-omnigraph-store-mapping.md` ("Limits"), `docs/PLAN.md` (S3/R2)

## Goal

The plan stores graphs on S3 or R2. Until now the object-store code has only run on the
engine's in-memory simulated bucket, and `ko-server-omnigraph` cannot be pointed at a
bucket at all: it always uses `<KO_DATA_DIR>/graphs`. Run it against a real S3 server and
record what happens.

## Files you own

`backends/omnigraph/**`, `scripts/real/s3*`. Report anything needed elsewhere.

## Behaviour

1. `KO_GRAPH_ROOT` (optional): where tenant graphs live. Unset keeps `<KO_DATA_DIR>/graphs`.
   An `s3://bucket/prefix` value puts graphs in the bucket; the endpoint, region and
   credentials come from the engine's usual `AWS_*` variables. A value that is neither a
   path nor `s3://` is a start-up error. `KO_DATA_DIR` is still required (registry, files).
2. `scripts/real/s3.sh` starts a real S3 server in Docker (Garage, image
   `dxflrs/garage:v1.0.1`, already pulled; Docker Hub pulls are rate limited, so try other
   images at most once), creates a bucket and key, runs the server on it, and through HTTP:
   stores knowledge, asks for it back, stops and restarts the server and reads it again,
   erases a source, runs the purge, and then lists every object in the bucket and searches
   their bytes for the erased text. It exits non-zero on any failure and prints what it saw.
   Model calls may use Z.ai (see the brief) or be avoided by routes that need no model.
3. If the S3 server lacks something the engine or the conditional pointer write needs
   (for example `If-None-Match`), that is the finding: say exactly which request failed and
   what the code does about it. Do not paper over it.

## Acceptance tests

- `graph_root_defaults_to_the_data_directory`
- `graph_root_accepts_an_s3_uri_and_refuses_other_schemes`
- `scripts/real/s3.sh` run by you, with its full output in the report.

## Out of scope

AWS S3 and Cloudflare R2 themselves (no account here). Azure and GCS.
