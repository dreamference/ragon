#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_ISSUE=5831
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5831 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then prepare_run_python; fi
"${RUN_PYTHON:-python3}" - "$fixture" <<'PY'
import os
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import RELEASE_PROFILE_OVERRIDES, CodexBrandedBuilder

fixture = Path(sys.argv[1])
export = fixture / "source"
if not CodexBrandedBuilder.prepare_source(export):
    sys.exit(1)
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit(1)
env = {**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}
result = subprocess.run(
    [
        "cargo", "test", "--release", "-j", "2", "-p", "ragon-launcher", "--lib",
        "--target-dir", str(fixture / "target"), "compat_print::tests",
    ],
    cwd=export / "codex-rs",
    env=env,
    check=False,
)
sys.exit(result.returncode)
PY
finish_run
