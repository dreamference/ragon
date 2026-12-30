#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6121 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q \
    tests/test_node.py::test_pairing_writer_keeps_the_old_file_when_sync_fails
# The Rust writers have no fault seam: hold the order "sync, then rename" in the source.
for f in ragon-rs/src/node_pairing.rs ragon-rs/src/auth/pin.rs; do
    awk '/fn write_private\(/ {inside=1} inside && /sync_all\(\)/ {synced=1}
         inside && /fs::rename\(/ {found=1; ok=synced; exit} END {exit !(found && ok)}' "$f"
done
finish_run
