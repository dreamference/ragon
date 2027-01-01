#!/usr/bin/env bash
# est_minutes=7 needs=clean-install platform=linux,spark scope=platform-specific:linux tools=python3.11,node,bwrap,systemd-run
# The files of a project and their index: a removed file, a folder that was moved away, an index that fails, a computer
# without one, and two long project ids. The cases against the built programs are the last block of docs.test.ts.
# The expected failures of the same files run too; one that no longer fails makes this run fail.
# RUN_KIT has the built `ragon` and `ragon-docs` to test. RAGON_DOCS_LIB_DIR and RAGON_DOCS_MODEL_DIR may name the
# installed libraries and embedding model; without them `ragon-admin docs setup` fetches them into this run's own home.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7167 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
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

export RAGON_REAL_BIN="$launcher" RAGON_REAL_DOCS=1
export RAGON_DOCS_MOVED_STATUS="$fixture/moved-status.json"
for part in electron:src/docs.test.ts:src/main-router.test.ts:src/knowledge.test.ts \
    ui:src/ProjectPage.test.tsx:src/settingsDocuments.test.tsx:src/knowledge.test.ts; do
    IFS=: read -r -a files <<< "$part"
    cd "$fixture/source/desktop/${files[0]}"
    install_js > "$RUN_EVIDENCE/npm-${files[0]}.log" 2>&1
    node node_modules/vitest/vitest.mjs run --maxWorkers=2 --reporter=default --reporter=json \
        --outputFile="$RUN_EVIDENCE/${files[0]}.json" -t '#7167' "${files[@]:1}" 2>&1 | tee "$RUN_EVIDENCE/${files[0]}.log"
done
# Every case by name: a skipped one counts for nothing.
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 12 '#7167'
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 6 '#7167'
finish_run
