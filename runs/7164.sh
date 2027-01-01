#!/usr/bin/env bash
# est_minutes=8 needs=clean-install platform=linux,spark scope=platform-specific:linux tools=python3.11,cargo,git,bwrap,systemd-run
# The code index on a machine with no toolchain, and its helper before and after an update.
# RUN_KIT has the files of the release to test and RUN_PREVIOUS_KIT those of an older one, each with its install.sh;
# neither has to be built from this checkout. Both go into a home folder of this run's own. The package and the router
# of the first case are this checkout's (RAGON_TEST_CODE_BINARY names one that is built already).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7164 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
systemctl --user show-environment > /dev/null 2>&1 || block_run 'this account has no running systemd user manager'
for kit in "${RUN_KIT:-}" "${RUN_PREVIOUS_KIT:-}"; do
    [[ -n $kit && -f $kit/install.sh ]] || block_run 'RUN_KIT and RUN_PREVIOUS_KIT, two releases with their install.sh'
done
RAGON_TEST_KIT=$(cd "$RUN_KIT" && pwd -P)
RAGON_TEST_PREVIOUS_KIT=$(cd "$RUN_PREVIOUS_KIT" && pwd -P)
export RAGON_TEST_KIT RAGON_TEST_PREVIOUS_KIT

prepare_run_python
copy_source --exclude=./codex .
python3 -m pip install --no-input --no-cache-dir "$fixture/source" > "$RUN_EVIDENCE/package.log" 2>&1
if [[ -z ${RAGON_TEST_CODE_BINARY:-} ]]; then
    (cd "$fixture/source/ragon-code-rs" &&
        CARGO_TARGET_DIR="$fixture/target" cargo build --release --locked -j 6) > "$RUN_EVIDENCE/build.log" 2>&1
    RAGON_TEST_CODE_BINARY="$fixture/target/release/ragon-code"
fi
export RAGON_TEST_CODE_BINARY
# The update case takes the pinned index tools from here; setup ends with 1 where Node.js is missing.
mkdir "$fixture/home"
HOME="$fixture/home" ragon-admin code setup > "$RUN_EVIDENCE/setup.log" 2>&1 || true
export RAGON_CODE_TOOLS_DIR="$fixture/home/.local/share/dreamference/ragon/bin"
[[ -x $RAGON_CODE_TOOLS_DIR/codebase-memory-mcp && -x $RAGON_CODE_TOOLS_DIR/scip ]]

# A scope takes a process only from its own user manager's tree, so pytest is started in there.
cd "$fixture/source"
export RUN_PYTHON="$fixture/scoped-python"
printf '#!/bin/sh\nexec systemd-run --user --scope --quiet "%s" "$@"\n' "$fixture/venv/bin/python3" > "$RUN_PYTHON"
chmod +x "$RUN_PYTHON"
run_pytest 2 tests/test_code_index_scope.py \
    -k 'without_a_toolchain or update_keeps'
finish_run
