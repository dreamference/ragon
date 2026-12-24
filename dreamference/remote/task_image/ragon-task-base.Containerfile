# ragon-task-base: the image a cloud task's commands run in (remote sessions RS-1, spec 7.5).
#
# Built on the node by `ragon-admin cloud image` from a build folder that holds the node's own `ragon`
# and its helper `codex-code-mode-host`. The base needs the C library `ragon` was built against or a
# newer one (glibc 2.39: Ubuntu 24.04), and socat for the container's one way out.
# `cloud_task_sandbox.Sandbox.wrap()` runs it as the node's ordinary user, with every capability
# dropped, a read-only root, no new privileges, no network, and the task's two folders and the
# folder with the relay's socket as the only volumes.
#
# The base is pinned by the node's build step (`--build-arg BASE=<name@sha256:digest>`): the default
# below is only a tag, which `cloud_task_image.check()` accepts for a local build and the release
# build replaces with a digest.
ARG BASE=docker.io/library/ubuntu:24.04
FROM ${BASE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends socat git openssh-client ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 10001 task \
 && useradd --uid 10001 --gid 10001 --no-create-home --home-dir /task --shell /bin/sh task \
 && mkdir -p /task /work \
 && chown 10001:10001 /task /work

COPY ragon /usr/local/bin/ragon
COPY helpers/ /usr/local/bin/

USER 10001:10001
ENV HOME=/task
WORKDIR /work
