#!/usr/bin/env bash
# est_minutes=4 needs=clean-install platform=linux,spark scope=platform-specific:linux tools=python3.11,node,bwrap,systemd-run
# A chat of the built launcher reads an indexed passage through `ragon-docs mcp`, also the first file of a project
# after a restart, and goes on when the index fails to describe itself. The two expected failures of the same file
# (the first file without a restart; the failure named) are not selected here.
# RUN_KIT has the built `ragon` and `ragon-docs` to test. RAGON_DOCS_LIB_DIR and RAGON_DOCS_MODEL_DIR may name the
# installed libraries and embedding model; without them `ragon-admin docs setup` fetches them into this run's own home.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7166 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
systemctl --user show-environment > /dev/null 2>&1 || block_run 'this account has no running systemd user manager'
[[ -n ${RUN_KIT:-} ]] || block_run 'RUN_KIT, a kit with ragon and ragon-docs'
launcher=$(linux_launcher)
RAGON_DOCS_BIN=$(find -L "$RUN_KIT" -type f -name ragon-docs -perm -u+x -print -quit)
[[ -n $RAGON_DOCS_BIN ]] || block_run 'RUN_KIT has no ragon-docs'
RAGON_DOCS_BIN=$(realpath "$RAGON_DOCS_BIN")
export RAGON_DOCS_BIN

prepare_run_python
copy_source --exclude=./codex .
if [[ -z ${RAGON_DOCS_LIB_DIR:-} || -z ${RAGON_DOCS_MODEL_DIR:-} ]]; then
    python3 -m pip install --no-input --no-cache-dir "$fixture/source" > "$RUN_EVIDENCE/package.log" 2>&1
    mkdir "$fixture/home"
    HOME="$fixture/home" ragon-admin docs setup > "$RUN_EVIDENCE/setup.log" 2>&1
    installed="$fixture/home/.local/share/dreamference/ragon"
    RAGON_DOCS_LIB_DIR="$installed/lib/ragon-docs"
    RAGON_DOCS_MODEL_DIR=$(find "$installed/models" -mindepth 1 -maxdepth 1 -name 'snowflake-*' -print -quit)
fi
export RAGON_DOCS_LIB_DIR RAGON_DOCS_MODEL_DIR

cd "$fixture/source"
export RAGON_CONFORM_RAGON="$launcher" RAGON_REQUIRE_CONFORM=1
run_pytest 3 tests/test_docs_session_built.py \
    -k 'reads_an_indexed_passage or after_a_restart or a_chat_works'
finish_run
