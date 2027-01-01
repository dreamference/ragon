#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6885 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" \
    .github/release-engine-macos.json \
    .github/release-engine-windows.json \
    .github/workflows/engine-flags.yml \
    .github/workflows/mac-engine.yml \
    dreamference \
    install.ps1 \
    ragon-rs/src/mac_engine.rs \
    ragon-rs/src/metal_recipe.rs \
    scripts/mac_engine_stage.py \
    tests/check_pinned_engine_flags.py \
    tests/test_mac_engine_workflow.py |
    tar -xf - -C "$fixture/source"
prepare_run_python
cd "$fixture/source"
if [[ -z ${RAGON_ENGINE_SOURCE:-} ]]; then
    export RAGON_ENGINE_SOURCE="$fixture/ragon-engine"
    pins=$("$RUN_PYTHON" -c 'import json, sys; print(*sorted({json.load(open(p))["engine_commit"] for p in sys.argv[1:]}))' \
        .github/release-engine-macos.json .github/release-engine-windows.json)
    git init -q "$RAGON_ENGINE_SOURCE"
    read -r -a revisions <<< "$pins"
    git -C "$RAGON_ENGINE_SOURCE" fetch -q --depth 1 https://github.com/dreamference/ragon-engine.git "${revisions[@]}"
fi
run_pytest 3 --noconftest \
    tests/check_pinned_engine_flags.py::test_native_node_arguments_are_parsed_by_the_shipped_engine \
    tests/test_mac_engine_workflow.py::test_engine_flags_workflow_fetches_both_native_release_pins
finish_run
