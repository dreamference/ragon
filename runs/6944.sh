#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pwsh,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6944 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_release_install.py::test_mac_client_install_names_the_web_restart_commands \
    tests/test_install_ps1.py::test_windows_client_install_names_the_web_restart_commands || exit 1

name=update::tests::windows_update_names_the_web_restart_commands
log="$RUN_EVIDENCE/launcher.log"
if [[ -n ${RAGON_LAUNCHER_TEST_BIN:-} ]]; then
    "$RAGON_LAUNCHER_TEST_BIN" "$name" --exact 2>&1 | tee "$log" || exit 1
else
    export_codex || exit 1
    cd "$fixture/src/codex-rs"
    cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$log" || exit 1
fi
expect_cargo_pass "$log" "$name" || exit 1
finish_run
