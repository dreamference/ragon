#!/usr/bin/env bash
# est_minutes=30 needs=none platform=mac scope=platform-specific kit=none tools=cargo,pytest
# covers: `advisor setup` stops a real native model server before the stage loads and `advisor remove` brings it
# back, with a server started by hand and with one that launchd runs. The supervisor, its engine process and launchd
# are real; the model stage, the peer and the download are stand-ins. Needs a login session and sudo without a
# question: each launchd test writes and removes one file in /Library/LaunchAgents. So only on a Mac that is thrown
# away (RUN_DISPOSABLE_MAC=1).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [[ ${RUN_DISPOSABLE_MAC:-} != 1 ]]; then
    echo 'TOOLS-MISSING disposable-mac'
    exit 75
fi
start_run 3883 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_mac_session || exit 1
sudo -n true || exit 1
python=${RUN_PYTHON:-python3}

left_behind() {
    { ls /Library/LaunchAgents; launchctl list; } | grep -E 'drill-3883|drill-ragon-launchagent'
}

copy_source .
# The supervisor as a crate of its own, outside the Codex workspace. Its sources include files of these folders.
crates=$fixture/crates
mkdir "$crates"
(cd "$fixture/source" && cp -R ragon-rs contracts ragon-web-rs matrix sidecars tests docs specs scripts "$crates/")
rm "$crates/ragon-rs/Cargo.toml"
manifest=$crates/ragon-rs/supervisor/Cargo.toml
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
cargo test --no-run --release --manifest-path "$manifest" --bins --lib --test drills \
    > "$RUN_EVIDENCE/build.log" 2>&1 || { tail -n 30 "$RUN_EVIDENCE/build.log"; exit 1; }

one() { # LOG NAME ARGS...: exactly this test passed
    local log=$RUN_EVIDENCE/$1.log name=$2
    shift 2
    cargo test --release --manifest-path "$manifest" "$@" > "$log" 2>&1 || { tail -n 40 "$log"; return 1; }
    expect_cargo_pass "$log" "$name" || { echo "$name did not run"; return 1; }
    echo "PASS $name"
}
for name in server_start_refuses_a_half_even_before_it_finishes_loading \
    direct_server_commands_preserve_the_advisor_recovery_record; do
    one "$name" "$name" --test drills "$name" -- --exact
done
name=cli::tests::mac_daemon_keeps_the_hold_until_the_setup_releases_it
one mac_daemon "$name" --lib "$name" -- --exact
export RAGON_3883_BIN=$CARGO_TARGET_DIR/release
name=user_launchagent_starts_and_removes_the_stand_in
RAGON_LAUNCHAGENT_TEST_LAUNCHER="$RAGON_3883_BIN/ragon-supervisor" \
    one "$name" "$name" --test drills "$name" -- --ignored --exact

cd "$fixture/source"
cp "$here/3883_native.py" tests/test_native_3883.py
for mode in hand agent; do
    want=4
    [[ $mode == hand ]] || want=5
    log=$RUN_EVIDENCE/$mode.log
    RAGON_3883_MODE=$mode "$python" -m pytest -v -rA -p no:cacheprovider --basetemp "$fixture/$mode" \
        tests/test_native_3883.py > "$log" 2>&1 || { tail -n 80 "$log"; exit 1; }
    grep -E '^(PASSED|SKIPPED|RACE|service_state)' "$log"
    grep -qE "(^|[ =])$want passed" "$log" || { echo "$mode: expected $want passed"; exit 1; }
done
if left_behind; then
    echo 'a test left its agent'
    exit 1
fi
finish_run
