#!/usr/bin/env bash
# Tracker #6808: a checkout under a folder with a non-ASCII letter gets a repository name the node accepts.
# The Python sender against the node's own check and the vector it shares with the launcher; the launcher's
# side is `cargo test -p ragon-launcher --lib night_send` in the Codex export.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6808 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 15 tests/test_night_repo_slug_vectors.py
finish_run
