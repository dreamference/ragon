#!/usr/bin/env bash
# Tracker #5439, one item of it. On Linux the supervisor gives systemd its sign of life from its main
# loop, and systemd ends a stopped supervisor and starts it again.
# est_minutes=6 needs=none platform=linux scope=platform-specific kit=none tools=cargo,systemd-run,systemctl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5439 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
systemctl --user show-environment >/dev/null 2>&1 || block_run 'no systemd user manager for this account'

unit=
cleanup_run() {
    [[ -n $unit ]] || return 0
    systemctl --user stop "$unit" >/dev/null 2>&1 || true
    systemctl --user reset-failed "$unit" >/dev/null 2>&1 || true
}
of_unit() {
    systemctl --user show -P "$1" "$unit"
}

# A compiler cache started here would outlive the temporary folder it works in.
export RUSTC_WRAPPER=
copy_source ragon-rs
# The launcher's manifest inherits from the Codex workspace, and cargo stops at it.
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/ragon-rs/supervisor"
target=${CARGO_TARGET_DIR:-$fixture/target}
for test in the_supervisor_tells_systemd_that_it_is_ready_and_alive a_main_loop_that_hangs_gives_no_sign_of_life; do
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" --test service_one -- --exact "$test" 2>&1 |
        tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$test" || exit 1
done

# The limit here is 15 s, so that the proof is short; the loop's longest wait is 5 s.
unit=ragon-run-5439-$$.service
state=$fixture/state
mkdir "$state"
port=$((20000 + $$ % 12000))
systemd-run --user --quiet --unit="$unit" -p Type=notify -p NotifyAccess=main -p WatchdogSec=15 \
    -p Restart=always -p RestartSec=1 -p TimeoutStartSec=20 -p TimeoutStopSec=10 -p LimitCORE=0 \
    "$target/debug/ragon-supervisor" server run --state-dir "$state" --port "$port" \
    -- "$target/debug/ragon-standin-engine" --port "$port" || exit 1
first=$(of_unit MainPID)
# A healthy one lives longer than the limit.
sleep 20
[[ $(of_unit MainPID) == "$first" && $(of_unit NRestarts) == 0 && $(of_unit ActiveState) == active ]] || exit 1

kill -STOP "$first"
for ((i = 0; i < 60; i++)); do
    [[ $(of_unit NRestarts) == 0 || $(of_unit ActiveState) != active ]] || break
    sleep 1
done
second=$(of_unit MainPID)
printf 'stopped supervisor %s, after %s s supervisor %s, restarts %s\n' "$first" "$i" "$second" "$(of_unit NRestarts)" |
    tee "$RUN_EVIDENCE/restart-5439.log"
[[ $second != 0 && $second != "$first" && $(of_unit ActiveState) == active ]] || exit 1
finish_run
