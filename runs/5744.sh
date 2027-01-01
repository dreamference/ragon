#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared kit=none tools=pytest,python3,git,cargo
# Use a checkout with the pinned Codex source and a Python environment with the test dependencies.
set -euo pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=unknown
result=FAIL
fixture=
finish() {
    local rc=$?
    if [[ -n $fixture ]]; then
        rm -rf -- "$fixture" || rc=1
    fi
    if [[ $rc == 0 && $result == PASS ]]; then
        rc=0
    else
        result=FAIL
        rc=1
    fi
    printf 'RUN-RESULT issue=5744 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=$(git rev-parse HEAD)
python=${PYTHON:-${RUN_PYTHON:-python3}}
fixture=$(mktemp -d)
"$python" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_release_install.py tests/test_install_ps1.py tests/test_windows_installer.py

"$python" - "$fixture" <<'PYTHON'
import os
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

export = Path(sys.argv[1]) / "src"
if not CodexBrandedBuilder.prepare_source(str(export)):
    sys.exit("Could not export the pinned launcher workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
if not v8:
    sys.exit("Could not verify the V8 build input")
test_home = export.parent / "home"
test_home.mkdir()
environment = {
    **os.environ,
    **RELEASE_PROFILE_OVERRIDES,
    **v8,
    "HOME": str(test_home),
    "CARGO_HOME": os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
    "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
}
command = ["cargo", "test", "--release", "-p", "ragon-launcher", "--lib", "update::"]
subprocess.run(command, cwd=export / "codex-rs", env=environment, check=True)
PYTHON
result=PASS
