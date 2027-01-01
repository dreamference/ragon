#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# Requires the checkout's pinned codex source, Python dev extras and Rust.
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

# The launcher exporter takes its inputs from the checkout.
git diff --quiet HEAD -- . ":(exclude)codex"
pin=$(git ls-tree HEAD codex | awk '{print $3}')
[[ -n $pin && $(git -C codex rev-parse HEAD) == "$pin" ]]

# The bridges in the standalone workspace of the messenger workflow, against stand-in system
# programs and a stand-in signal-cli: nothing of this machine or of Signal is touched.
mkdir "$work/bridge"
# Use extraction times so Cargo sees changes when the target cache is reused.
git archive HEAD ragon-rs .github/workflows/messengers-e2e.yml | tar -xm -C "$work/bridge"
(
    cd "$work/bridge"
    sed -n '/cat > ragon-rs\/Cargo.toml/,/^          TOML$/s/^          //p' .github/workflows/messengers-e2e.yml | bash -e
    cd ragon-rs
    cargo test -p ragon-signal --test register_terminal | tee "$work/signal-tests.log"
    grep -Fxq 'test removal_keeps_the_bound_bridge_until_accounts_are_enabled_again ... ok' "$work/signal-tests.log"
    cargo test -p ragon-signal --lib setup::
)

# Build the launcher tests from this checkout and verify that the named regressions ran.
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
result = subprocess.run(
    ["cargo", "test", "--release", "-p", "ragon-launcher", "--test", "auth_commands"],
    cwd=Path(export) / "codex-rs", env={**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES},
    stdout=subprocess.PIPE, text=True, check=False,
)
print(result.stdout, end="")
tests = (
    "pair_signal_remove_ends_that_signal_binding_only",
    "pair_signal_remove_checks_the_binding_owner_before_listing",
    "pair_signal_remove_needs_accounts_enabled_again",
    "pair_signal_reports_how_to_end_a_binding_after_write_failure",
)
passed = set(result.stdout.splitlines())
sys.exit(result.returncode or int(any(f"test {test} ... ok" not in passed for test in tests)))
PY
