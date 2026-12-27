#!/bin/sh
# Tracker #163: node health on the primary. Run from a committed checkout with its pinned codex
# source, `cargo`, and a Python (PYTHON) that has the package and its test dependencies.
# No model, GPU or second box. The crates are tested in the patched Codex export, as they are built.
# est_minutes=20
set -u
cd "$(dirname "$0")/.." || exit 2
python=${PYTHON:-python3}
head=$(git rev-parse HEAD 2>/dev/null || echo unknown)
work=$(mktemp -d) || exit 2
result=PASS
run() { echo "== $*"; "$@" || result=FAIL; }
run "$python" -m pytest tests/test_node_monitor_status.py tests/test_fleet_nodes.py -q
if run "$python" -c 'import sys; from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; sys.exit(not B.prepare_source(sys.argv[1]))' "$work/src"; then
    for crate in ragon-node-monitor ragon-signal ragon-chat; do
        run cargo test --release --manifest-path "$work/src/codex-rs/Cargo.toml" -p "$crate" --target-dir "${CARGO_TARGET_DIR:-$work/target}"
    done
fi
rm -rf "$work"
echo "RUN-RESULT issue=163 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
