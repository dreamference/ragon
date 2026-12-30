#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=python3,cargo
set -u
umask 022
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=$(git rev-parse HEAD)
result=FAIL
if work=$(mktemp -d); then
    trap 'rm -rf -- "$work"' EXIT
    root=${RAGON_RUN_HOME:-$work}
    mkdir -p "$root"
    if PYTHONPATH=$PWD "${PYTHON:-python3}" - "$root/source" <<'PYTHON'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PYTHON
    then
        if (
            cd "$root/source/codex-rs" &&
                cargo test -p ragon-browser -j "${RAGON_RUN_JOBS:-4}" --target-dir "$root/target"
        ); then
            result=PASS
        fi
    fi
fi
printf 'RUN-RESULT issue=5593 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
