#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5632 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ $RUN_PLATFORM == linux || $RUN_PLATFORM == spark ]]; then
    prepare_run_python || exit 1
    PYTHONPATH="$RUN_REPO" "$RUN_PYTHON" -c '
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
parser = DreamferenceCLIController.build_parser()
assert parser.parse_args(["status"]).command == "status"
assert parser.parse_args(["server", "start"]).command == "server"
try:
    parser.parse_args(["server", "status"])
except SystemExit:
    pass
else:
    raise AssertionError("server status unexpectedly parsed")
'
fi
export_codex || exit 1
cmp "$RUN_REPO/ragon-rs/src/lib.rs" "$fixture/src/codex-rs/ragon/src/lib.rs"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
for name in tests::the_advice_names_status_and_start tests::model_timeout_names_supported_status_command; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
finish_run
