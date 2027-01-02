#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6979}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6979 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if git -C codex rev-parse --show-prefix 2>/dev/null | grep -qx ''; then
    # Strict expected failure for bug #6979 with an empty Codex Git checkout.
    if "$RUN_PYTHON" - "$fixture/src" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/6979-export.log"
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
    then
        if [[ ${RUN_UNMASK_6979:-0} != 1 ]]; then
            echo 'Unexpected pass for bug #6979' >&2
            exit 1
        fi
    elif [[ ${RUN_UNMASK_6979:-0} != 1 ]] &&
        grep -Fq 'The codex submodule is not checked out.' "$RUN_EVIDENCE/6979-export.log"; then
        finish_run
        exit 0
    else
        exit 1
    fi
else
    export_codex
fi

cd "$fixture/src/codex-rs"
name=read_tools::tests::a_download_test_works_with_a_linked_temp_directory
cargo test -p ragon-browser --lib -j "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -- --exact "$name" \
    2>&1 | tee "$RUN_EVIDENCE/6979-browser.log"
expect_cargo_pass "$RUN_EVIDENCE/6979-browser.log" "$name"
finish_run
