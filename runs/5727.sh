#!/usr/bin/env bash
# Windows pipe shutdown accounting. est_minutes=8
set -eu
cd "$(dirname "$0")/.."
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
work=
finish() {
    rc=$?
    if [ -n "$work" ]; then rm -rf "$work"; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    echo "RUN-RESULT issue=5727 result=$result platform=$platform head=$head needs=none"
}
trap finish EXIT
case "$platform" in mingw*-x86_64|msys*-x86_64) ;; *) exit 1 ;; esac
work="$(mktemp -d)"
cp -R ragon-rs "$work/"
rm "$work/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
cd "$work/ragon-rs/telemetry-store"
check() {
    cargo test "$@" -- --exact > "$work/result" || { cat "$work/result"; return 1; }
    cat "$work/result"
    grep -q 'test result: ok. 1 passed; 0 failed' "$work/result"
}
check --lib receiver::stop_drains_writes_before_the_pipe_completion_is_dispatched
for ((pass=1; pass<=20; pass++)); do
    echo "Flood run $pass of 20"
    check --test producer a_flood_of_one_component_costs_the_others_nothing
done
