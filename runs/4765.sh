#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none
# Requires the checkout's pinned codex source, Node 24, Python dev extras and Rust.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s)-$(uname -m)
work=$(mktemp -d)
finish() {
    rc=$?
    rm -rf "$work"
    result=FAIL
    if (( rc == 0 )); then result=PASS; fi
    echo "RUN-RESULT issue=4765 result=$result platform=$platform head=$head needs=none"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
python3 -m pytest -q tests/test_account_page_seam.py::test_revoke_all_lists_only_sign_ins tests/test_cli_sessions_shape.py tests/test_accounts_oauth.py::test_session_list_includes_bindings_revocable_only_by_the_owner
# The release runner can supply its just-built test binaries from this exact checkout.
if [[ -n ${RAGON_AUTH_TEST_DIR:-} ]]; then
    for target in auth_slash auth_commands; do
        bins=()
        for file in "$RAGON_AUTH_TEST_DIR/$target"-*; do
            [[ -f $file && -x $file ]] && bins+=("$file")
        done
        [[ ${#bins[@]} -eq 1 ]] || exit 1
        "${bins[0]}"
    done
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
    ["cargo", "test", "--release", "-p", "ragon-launcher", "--test", "auth_slash", "--test", "auth_commands"],
    cwd=Path(export) / "codex-rs", env={**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}, check=True,
)
PY
