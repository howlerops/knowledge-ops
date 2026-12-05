# The persistent image for Fly: deploy/docker/Dockerfile.server-omnigraph plus one step.
#
# Why: the image runs as uid 10001 and `/data` is a volume. A Fly volume is mounted owned by root
# (UNVERIFIED but documented as a common problem), so the unprivileged server could not write to
# it. This layer starts as root, fixes the ownership of `/data` once, and then runs the server as
# 10001 exactly as the base image does (setpriv replaces the process, so SIGTERM reaches the
# server itself).
#
# NOT BUILT: no image was built from this file. Build the base first (docs/DEPLOY.md section 3):
#   docker build -f deploy/docker/Dockerfile.server-omnigraph -t knowledge-ops/server-omnigraph:dev .
#   docker build -f deploy/fly/Dockerfile --build-arg BASE_IMAGE=knowledge-ops/server-omnigraph:dev \
#     -t registry.fly.io/<app>:<tag> deploy/fly
ARG BASE_IMAGE=knowledge-ops/server-omnigraph:dev
FROM ${BASE_IMAGE}

USER root
COPY entrypoint.sh /usr/local/bin/ko-fly-entrypoint
RUN chmod 0755 /usr/local/bin/ko-fly-entrypoint
# Fly ignores HEALTHCHECK; the check is in fly.toml.
ENTRYPOINT ["/usr/local/bin/ko-fly-entrypoint"]
CMD ["/usr/local/bin/ko-server-omnigraph"]
