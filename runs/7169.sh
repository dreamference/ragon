#!/usr/bin/env bash
# est_minutes=6 needs=clean-install platform=linux,spark scope=platform-specific:linux tools=python3.11,bwrap,systemd-run
# A release is installed over an older one: the file index keeps its libraries and its model, and finds old and new
# files by meaning, a PDF among them.
# RUN_KIT has the files of the release to test and RUN_PREVIOUS_KIT those of an older one, each with its install.sh;
# neither has to be built from this checkout. Both go into a home folder of this run's own.
# RAGON_DOCS_LIB_DIR and RAGON_DOCS_MODEL_DIR may name libraries and an embedding model that are installed already, which
# are copied; without them `ragon-admin docs setup` fetches them into this run's own home.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7169 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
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
run_pytest 1 tests/test_docs_session_built.py \
    -k 'an_updated_index'
finish_run
