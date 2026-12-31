#!/bin/bash
# Run script for #6675: a repository turn keeps its bounds after the last page following it closes.
# est_minutes=15 needs=none
# A stand-in app-server and forge: no model, no network.
#   bash runs/6675.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$(cargo test --manifest-path ragon-rs/web/Cargo.toml --lib a_turn_keeps_its_bounds 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 40
# By name, so a test that is gone or renamed cannot pass unnoticed.
for name in a_turn_keeps_its_bounds_when_the_last_page_following_it_closes; do
    case "$log" in *"$name ... ok"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
echo "RUN-RESULT issue=6675 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
