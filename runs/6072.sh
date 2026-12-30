#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6072 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d)
tar --exclude=node_modules --exclude=dist --exclude=target --exclude=ragon-rs/Cargo.toml \
    -C "$repo" -cf "$fixture/source.tar" ide/vscode desktop ragon-rs
tar -xf "$fixture/source.tar" -C "$fixture"
cd "$fixture/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/node.test.ts -t '#6072'
cd "$fixture"
name=ide_bridge::tests::running_ide_turn_keeps_night_busy_marker
log="$fixture/night-busy.log"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib \
    "$name" -- --exact > "$log" 2>&1 || { tail -n 40 "$log"; exit 1; }
tail -n 40 "$log"
grep -Fxq "test $name ... ok" "$log"
