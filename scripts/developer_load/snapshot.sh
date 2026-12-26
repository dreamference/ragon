#!/usr/bin/env bash
# Capture reproducible service facts; the operator keeps these files private.
set -euo pipefail
: "${SERVER:?set the base URL of the resident release server}"
systemctl --user is-active --quiet ragon-psi-guard
server=dreamference-vllm-8000
gate=dreamference-gate-8000
for service in "$server" "$gate"; do
    docker inspect --format '{{.Id}} {{.Image}} {{.State.Running}} {{json .Path}} {{json .Args}}' "$service"
    test "$(docker inspect --format '{{.State.Running}}' "$service")" = true
done
# Read all lines before deciding, so a long log does not induce a pipe failure.
docker logs "$server" 2>&1 | awk '/drafter head: sparse/{seen=1} END{exit !seen}'
curl --fail --silent --show-error --max-time 10 "$SERVER/v1/models" |
    python3 -c 'import json,sys; [model]=json.load(sys.stdin)["data"]; print(model["id"])'
curl --fail --silent --show-error --max-time 10 "$SERVER/metrics" |
    awk '/^ragon:(sessions|batch)(\{| )/{print; n++} END{exit n!=2}' | sort
