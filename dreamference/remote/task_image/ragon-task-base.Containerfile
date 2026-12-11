# ragon-task-base: the image a cloud task's commands run in (remote sessions RS-1, spec 7.5).
#
# Built on the node with `cloud_task_image.build_command()` from a build folder that holds this file
# and the node's own `ragon` binary. It is run by `cloud_task_sandbox.Sandbox.wrap()` with every
# capability dropped, a read-only root, no new privileges, a user namespace, the task's two folders
# as the only volumes and a network namespace whose only way out is the primary's gate.
#
# The base is pinned by the node's build step (`--build-arg BASE=<name@sha256:digest>`): the default
# below is only a tag, which `cloud_task_image.check()` accepts for a local build and the release
# build replaces with a digest.
ARG BASE=docker.io/library/debian:12-slim
FROM ${BASE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 10001 task \
 && useradd --uid 10001 --gid 10001 --no-create-home --home-dir /task --shell /bin/sh task \
 && mkdir -p /task /work \
 && chown 10001:10001 /task /work

COPY ragon /usr/local/bin/ragon

USER 10001:10001
ENV HOME=/task
WORKDIR /work
