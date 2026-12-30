#!/usr/bin/env bash
# est_minutes=15 platform=linux
# needs=none
# scope=shared
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
fixture=$(mktemp -d)
if [[ -n "$fixture" ]]; then
    trap 'rm -rf -- "$fixture"' EXIT
    if "${PYTHON:-python3}" - "$fixture/export" <<'PY'
import sys

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from dreamference.runner.codex_test_runner import CodexTestRunner

export = sys.argv[1]
raise SystemExit(not (CodexBrandedBuilder.prepare_source(export) and CodexTestRunner.apply_test_overlay(export)))
PY
    then
        if (cd "$fixture/export/codex-rs" && RAGON_UPSTREAM_TESTS=1 cargo test -p codex-mcp --lib); then
            result=PASS
            status=0
        fi
    fi
fi
printf 'RUN-RESULT issue=5854 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
