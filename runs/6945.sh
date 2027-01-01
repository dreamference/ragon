#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11,cargo,ssh-keygen
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6945 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
if [[ -z ${RAGON_LINUX_UPDATE_BIN:-} ]]; then
    export_codex || exit 1
    (
        cd "$fixture/src/codex-rs"
        RAGON_VERSION="${RAGON_VERSION:-0.9.13}" cargo build --release -p codex-cli --bin codex
    ) 2>&1 | tee "$RUN_EVIDENCE/build.log" || exit 1
    RAGON_LINUX_UPDATE_BIN="${CARGO_TARGET_DIR:-$fixture/src/codex-rs/target}/release/codex"
fi
test -x "$RAGON_LINUX_UPDATE_BIN" || exit 1
export RAGON_LINUX_UPDATE_BIN
run_pytest 1 tests/test_linux_node_update.py || exit 1
finish_run
