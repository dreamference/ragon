#!/bin/sh
# Tracker #163: node health on the primary. Run from a committed checkout or its export, with
# `cargo` and a Python with the test dependencies (PYTHON). No model, GPU or second box.
# est_minutes=12
set -u
cd "$(dirname "$0")/.." || exit 2
python=${PYTHON:-python3}
rust=ragon-rs
head=$(git rev-parse HEAD 2>/dev/null || cat .ragon-commit 2>/dev/null || echo unknown)
result=PASS
run() { echo "== $*"; "$@" || result=FAIL; }
run "$python" -m pytest tests/test_node_monitor_status.py tests/test_fleet_nodes.py -q
run cargo test --release --manifest-path "$rust/Cargo.toml" -p ragon-node-monitor
run cargo test --release --manifest-path "$rust/Cargo.toml" -p ragon-signal -p ragon-chat
echo "RUN-RESULT issue=163 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
