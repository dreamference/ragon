#!/usr/bin/env bash
# Run script for tracker #4850, the senders of local telemetry. est_minutes=6
# On Linux: the Rust producer, the desktop app and the Python producer of the model gate each send the
# shared OTLP records over their private socket, and one span of each is stored once by the telemetry store.
#   bash runs/4850-send.sh
# RAGON_RUN_PYTHON names a Python with the packages of this checkout's tests; without it one is set up here.
# CARGO_TARGET_DIR keeps the Rust build.
set -u
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=unknown
work=""
finish() {
    [ -z "$work" ] || rm -rf "$work"
    echo "RUN-RESULT issue=4850 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ]
    exit
}
cd "$(dirname "$0")/.." || finish FAIL
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
work="$(mktemp -d)" || finish FAIL
case "$platform" in
    darwin-*)
        echo "Darwin checks the Rust sender on a Unix socket. The three-producer end-to-end fixture runs on Linux."
        cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
        (cd "$work/ragon-rs/log" && cargo test --test telemetry sender_wire::) > "$work/native.log" 2>&1 || { cat "$work/native.log"; finish FAIL; }
        cat "$work/native.log"
        grep -Fq 'test result: ok. 4 passed; 0 failed' "$work/native.log" || finish FAIL
        finish PASS ;;
    linux-*) ;;
    *) echo "This part runs on Linux only."; finish FAIL ;;
esac

# Outside the launcher's own manifest, as every crate of ragon-rs is tested alone.
rust() {
    cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || return 1
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
    (cd "$work/ragon-rs/node-monitor" && cargo build) || return 1
    ln -s "$CARGO_TARGET_DIR/debug/ragon-node-monitor" "$work/store"
    cd "$work/ragon-rs/log" || return 1
    cargo test --test telemetry --no-run --message-format=json > "$work/built.json" || return 1
    # Cargo itself says where the program of the tests lies.
    program="$(python3 -I -c '
import json, sys
built = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8")]
print(*[b["executable"] for b in built if b.get("executable") and b["target"]["name"] == "telemetry"])
' "$work/built.json")" || return 1
    ln -s "$program" "$work/sender"
    "$work/sender" sender_wire:: | tee "$work/rust.out"
    grep -q "test result: ok. 4 passed" "$work/rust.out"
}
desktop() {
    cd desktop/electron || return 1
    [ -d node_modules ] || npm ci --ignore-scripts --no-audit --no-fund || return 1
    npm test -- src/telemetry.test.ts
}
packages() {
    [ -z "${RAGON_RUN_PYTHON:-}" ] || return 0
    python3 -m venv "$work/venv" && "$work/venv/bin/pip" install -q -e '.[dev,sdk]' pytest
}
# The tests refuse a program from the folder that Ragon is installed to, where a link to npm may lie too.
PATH="$(dirname "$(readlink -f "$(command -v node)")"):$PATH"
# They share nothing, so they run side by side.
rust > "$work/rust.log" 2>&1 & rust=$!
desktop > "$work/desktop.log" 2>&1 & desktop=$!
packages > "$work/packages.log" 2>&1 & packages=$!
failed=0
for part in rust desktop packages; do
    if wait "${!part}"; then echo "ok   $part"; else echo "FAIL $part"; failed=1; fi
    tail -n 25 "$work/$part.log"
done
[ "$failed" = 0 ] || finish FAIL

python="${RAGON_RUN_PYTHON:-$work/venv/bin/python}"
"$python" -m pytest -q tests/test_model_gate_trace.py tests/test_telemetry_producer.py || finish FAIL
# With the store and all three senders; a test that was left out is no pass.
RAGON_TELEMETRY_STORE_TEST_BIN="$work/store" RAGON_TELEMETRY_RUST_TEST_BIN="$work/sender" \
    "$python" -m pytest -q tests/test_telemetry_producer.py -k all_three_senders | tee "$work/three.log"
grep -q "^1 passed" "$work/three.log" || finish FAIL
finish PASS
