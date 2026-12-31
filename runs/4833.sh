#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# Requires the checkout's pinned codex source, Python dev extras and Rust. A runner that has the
# launcher's test binaries of this exact checkout names their folder in RAGON_AUTH_TEST_DIR.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s)-$(uname -m)
work=$(mktemp -d)
finish() {
    rc=$?
    rm -rf "$work"
    result=FAIL
    if (( rc == 0 )); then result=PASS; fi
    echo "RUN-RESULT issue=4833 result=$result platform=$platform head=$head needs=none"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

# The bridges in the standalone workspace of the messenger workflow, against stand-in system
# programs and a stand-in signal-cli: nothing of this machine or of Signal is touched.
mkdir "$work/bridge"
git archive HEAD ragon-rs .github/workflows/messengers-e2e.yml | tar -x -C "$work/bridge"
(
    cd "$work/bridge"
    sed -n '/cat > ragon-rs\/Cargo.toml/,/^          TOML$/s/^          //p' .github/workflows/messengers-e2e.yml | bash -e
    cd ragon-rs
    cargo test -p ragon-signal --test register_terminal
    cargo test -p ragon-signal --lib setup::
)

# `ragon pair signal --remove` is the launcher's, so its test builds in the codex export.
if [[ -n ${RAGON_AUTH_TEST_DIR:-} ]]; then
    bins=()
    for file in "$RAGON_AUTH_TEST_DIR/auth_commands"-*; do
        [[ -f $file && -x $file ]] && bins+=("$file")
    done
    [[ ${#bins[@]} -eq 1 ]] || exit 1
    "${bins[0]}" pair_signal
    exit 0
fi
python3 - "$work" <<'PY'
import os
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

export = str(Path(sys.argv[1]) / "src")
if not CodexBrandedBuilder.prepare_source(export):
    sys.exit(1)
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit(1)
subprocess.run(
    ["cargo", "test", "--release", "-p", "ragon-launcher", "--test", "auth_commands", "pair_signal"],
    cwd=Path(export) / "codex-rs", env={**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}, check=True,
)
PY
