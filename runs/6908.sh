#!/usr/bin/env bash
# Tracker #6908, adopted-generation desktop handover.
# est_minutes=5 needs=none platform=linux,mac,windows scope=shared kit=none tools=git,node,npm,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6908 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
src="$fixture/src"
mkdir -p "$src"
git -C "$RUN_REPO" archive "$RUN_HEAD" desktop ragon-rs/update-rollback | tar -xf - -C "$src"
if [[ -z ${RAGON_DESKTOP_RESCUE_BIN:-} ]]; then
    cargo build --locked -j "${CARGO_BUILD_JOBS:-4}" \
        --manifest-path "$src/ragon-rs/update-rollback/Cargo.toml" --target-dir "$fixture/target" --example rescue_fixture
    suffix=
    case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) suffix=.exe ;; esac
    export RAGON_DESKTOP_RESCUE_BIN="$fixture/target/debug/examples/rescue_fixture$suffix"
fi
export RAGON_DESKTOP_RESCUE_REQUIRED=1
cd "$src/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund
npx --no-install vitest run --maxWorkers=4 --reporter=default --reporter=json \
    --outputFile.json="$RUN_EVIDENCE/desktop-rescue-6908.json" \
    src/installed-version.test.ts -t 'starts the adopted desktop generation'
expect_vitest_passes "$RUN_EVIDENCE/desktop-rescue-6908.json" 1 'starts the adopted desktop generation'
finish_run
