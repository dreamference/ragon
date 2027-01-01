#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=platform-specific:linux kit=none tools=python3.11,cargo,git,node,bwrap,systemd-run
# The code index in the scopes of a real systemd user manager: a model load waits until the running scope is gone,
# and the morning report counts the runs that left an index. The router is built from this checkout (or named in
# RAGON_TEST_CODE_BINARY); the indexers are installed by `ragon-admin code setup` into this run's own home.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7165 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
systemctl --user show-environment > /dev/null 2>&1 || block_run 'this account has no running systemd user manager'

prepare_run_python
copy_source --exclude=./codex .
python3 -m pip install --no-input --no-cache-dir "$fixture/source" > "$RUN_EVIDENCE/package.log" 2>&1
if [[ -z ${RAGON_TEST_CODE_BINARY:-} ]]; then
    (cd "$fixture/source/ragon-code-rs" &&
        CARGO_TARGET_DIR="$fixture/target" cargo build --release --locked -j 6) > "$RUN_EVIDENCE/build.log" 2>&1
    RAGON_TEST_CODE_BINARY="$fixture/target/release/ragon-code"
fi
export RAGON_TEST_CODE_BINARY
mkdir "$fixture/home"
HOME="$fixture/home" ragon-admin code setup 2>&1 | tee "$RUN_EVIDENCE/setup.log"
installed="$fixture/home/.local/share/dreamference/ragon"
export RAGON_CODE_TOOLS_DIR="$installed/bin" RAGON_CODE_INDEXERS_DIR="$installed/indexers"

# A scope takes a process only from its own user manager's tree, so pytest is started in there.
cd "$fixture/source"
export RUN_PYTHON="$fixture/scoped-python"
printf '#!/bin/sh\nexec systemd-run --user --scope --quiet "%s" "$@"\n' "$fixture/venv/bin/python3" > "$RUN_PYTHON"
chmod +x "$RUN_PYTHON"
run_pytest 2 tests/test_code_index_scope.py \
    -k 'model_load_waits or morning_report_counts'
finish_run
