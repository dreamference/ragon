#!/usr/bin/env bash
# est_minutes=30 needs=none platform=mac scope=platform-specific tools=cargo,npm
# covers: Mac LaunchAgent, scheduled app-server and packaged runner checks, plus refusal without a scheduler. Windows and the ragon web launchd tick are separate.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 1350 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

require_mac_session || exit 1
require_kit || exit 1
ragon="$RUN_KIT/bin/ragon"
if [[ ! -x $ragon ]]; then
    ragon="$RUN_KIT/ragon"
fi
test -x "$ragon" || exit 1
packaged_runner="$(dirname "$ragon")/ragon-automation-run-one"
test -x "$packaged_runner" || exit 1

cleanup_run() {
    local rc
    if [[ -n ${launchd_pid:-} ]]; then
        kill -TERM "$launchd_pid" 2>/dev/null || true
        wait "$launchd_pid" 2>/dev/null || true
    fi
    if [[ -n ${launchd_target:-} ]]; then
        launchctl print "$launchd_target" >/dev/null 2>&1 && {
            launchctl bootout "$launchd_target" || return 1
            return 0
        }
        rc=$?
        # launchctl returns 113 if the test's own cleanup removed the registration.
        [[ $rc == 113 ]] || return 1
    fi
}

copy_source ragon-rs contracts/ragon-rs-automations/v1 desktop/electron desktop/shared
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
selection='refuses a new automation, which nothing here would run'
npm test -- src/automations.real.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/refusal.json"
expect_vitest_passes "$RUN_EVIDENCE/refusal.json" 2 "$selection" || exit 1
# These leaf crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real
cd "$fixture/source/ragon-rs"
cargo test --release -j 2 --manifest-path automations-sched/Cargo.toml --test scheduler \
    off_across_one_due_time_gives_one_catch_up -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/due.log"
expect_cargo_pass "$RUN_EVIDENCE/due.log" off_across_one_due_time_gives_one_catch_up || exit 1

# Start the test binary directly so this script owns its PID and its unique LaunchAgent.
cargo test --release -j 2 --manifest-path automations-sched/Cargo.toml --test scheduler \
    --no-run --message-format=json > "$RUN_EVIDENCE/launchd-build.jsonl"
scheduler_test=$(node - "$RUN_EVIDENCE/launchd-build.jsonl" <<'JS'
const fs = require("node:fs");
const records = fs.readFileSync(process.argv[2], "utf8").trim().split("\n").map(line => JSON.parse(line));
const tests = records.filter(r => r.reason === "compiler-artifact" && r.target.name === "scheduler" &&
    r.target.kind.includes("test") && r.executable);
if (tests.length !== 1) throw new Error("Expected one scheduler test binary");
console.log(tests[0].executable);
JS
) || exit 1
"$scheduler_test" macos_launchd_registration_records_one_run --exact --nocapture > "$RUN_EVIDENCE/launchd.log" 2>&1 &
launchd_pid=$!
launchd_target="gui/$(id -u)/ai.dreamference.test.automations-smoke-$launchd_pid"
launchd_status=0
wait "$launchd_pid" || launchd_status=$?
launchd_pid=
test "$launchd_status" = 0 || exit 1
expect_cargo_pass "$RUN_EVIDENCE/launchd.log" macos_launchd_registration_records_one_run || exit 1
if grep -Fq 'GUI login session on this headless Mac' "$RUN_EVIDENCE/launchd.log"; then
    exit 1
fi

RAGON_BIN="$ragon" cargo test --release -j 2 --manifest-path automations-runner/Cargo.toml \
    --test scheduled_app_server scheduled_cron_edits_its_worktree_through_the_real_app_server \
    -- --ignored --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/app-server.log"
expect_cargo_pass "$RUN_EVIDENCE/app-server.log" scheduled_cron_edits_its_worktree_through_the_real_app_server || exit 1
packaged_test=cli::tests::the_packaged_runner_completes_the_retained_occurrence_from_a_native_path
env -u RAGON_BIN RAGON_AUTOMATIONS_RUNNER_TEST_BIN="$packaged_runner" \
    cargo test --release -j 2 --manifest-path web/Cargo.toml --lib \
    "$packaged_test" -- --ignored --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/packaged-runner.log"
expect_cargo_pass "$RUN_EVIDENCE/packaged-runner.log" "$packaged_test" || exit 1
finish_run
