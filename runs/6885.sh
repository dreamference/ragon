#!/bin/bash
# est_minutes=3 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
python="${PYTHON:-.venv/bin/python}"
[ -x "$python" ] || python=python3
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="$(git rev-parse --verify HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
check() {
    if [ -z "${RAGON_ENGINE_SOURCE:-}" ]; then
        local fixture pins
        fixture=$(mktemp -d) || return 1
        trap 'rm -rf -- "$RAGON_ENGINE_SOURCE"' EXIT
        export RAGON_ENGINE_SOURCE="$fixture"
        pins=$("$python" -c 'import json, sys; print(*(json.load(open(p))["engine_commit"] for p in sys.argv[1:]))' \
            .github/release-engine-macos.json .github/release-engine-windows.json) || return 1
        git init -q "$fixture" || return 1
        read -r -a revisions <<< "$pins"
        git -C "$fixture" fetch -q --depth 1 https://github.com/dreamference/ragon-engine.git "${revisions[@]}" || return 1
    fi
    "$python" -m pytest -q -p no:cacheprovider \
        tests/check_pinned_engine_flags.py::test_native_node_arguments_are_parsed_by_the_shipped_engine \
        tests/test_mac_engine_workflow.py::test_engine_flags_workflow_fetches_both_native_release_pins
}
result=PASS
check || result=FAIL
echo "RUN-RESULT issue=6885 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
