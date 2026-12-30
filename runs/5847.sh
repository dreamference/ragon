#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=npm,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5847 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
if [[ -e "$RUN_REPO/codex/.git" ]]; then
    copy_source desktop ragon-rs/web
    (cd "$RUN_REPO" && "$RUN_PYTHON" - "$fixture" <<'PYTHON'
import shlex
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

fixture = Path(sys.argv[1])
export = str(fixture / "src")
if not CodexBrandedBuilder.prepare_source(export):
    sys.exit("Could not export the pinned workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not verify the V8 build input")
env = {**RELEASE_PROFILE_OVERRIDES, **v8}
(fixture / "codex.env").write_text("".join(f"export {name}={shlex.quote(value)}\n" for name, value in env.items()))
PYTHON
    )
    source "$fixture/codex.env"
else
    export_codex
fi

cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/ExtensionsView.test.tsx -t '#5847' \
    --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 1 '#5847'

cd "$fixture/src"
git apply "$RUN_REPO/codex-tests/patches/0030-tests-thread-mcp-status.patch"
cd codex-rs
jobs=${RAGON_RUN_CARGO_JOBS:-4}
# The app-server test driver uses a flag gated on debug assertions.
cargo_profile=(--config 'profile.release.package.codex-app-server.debug-assertions=true')
cargo "${cargo_profile[@]}" build --release -j "$jobs" \
    -p codex-app-server --bin codex-app-server \
    -p codex-rmcp-client --bin test_stdio_server --message-format=json \
    >"$RUN_EVIDENCE/fixture-artifacts.jsonl" 2>"$RUN_EVIDENCE/fixture-build.log"
executables=$("$RUN_PYTHON" - "$RUN_EVIDENCE/fixture-artifacts.jsonl" <<'PYTHON'
import json
import sys

with open(sys.argv[1]) as artifacts:
    executables = {}
    for line in artifacts:
        message = json.loads(line)
        if message["reason"] == "compiler-artifact" and message["executable"]:
            executables[message["target"]["name"]] = message["executable"]
for name in ("codex-app-server", "test_stdio_server"):
    print(executables[name])
PYTHON
)
export CARGO_BIN_EXE_codex_app_server="${executables%%$'\n'*}"
export CARGO_BIN_EXE_test_stdio_server="${executables#*$'\n'}"
test -x "$CARGO_BIN_EXE_codex_app_server"
test -x "$CARGO_BIN_EXE_test_stdio_server"

name=mcp_server_status_list_reuses_active_stdio
cargo "${cargo_profile[@]}" test --release -j "$jobs" -p codex-app-server --test all "$name" \
    2>&1 | tee "$RUN_EVIDENCE/app-server.log"
expect_cargo_pass "$RUN_EVIDENCE/app-server.log" "suite::v2::mcp_server_status::$name"
cargo "${cargo_profile[@]}" test --release -j "$jobs" -p codex-app-server --test all \
    'suite::v2::mcp_server_status::' 2>&1 | tee "$RUN_EVIDENCE/rust-area.log"
finish_run
