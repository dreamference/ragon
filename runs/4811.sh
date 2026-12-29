#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac scope=shared kit=none
# Tracker #4811: `ragon relay`'s switched-off hint and the node pages name the primary's active agent
# configuration and the `ragon-admin server` restart, which works on the Linux primary.
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4811 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

# The pages: the same three assertions as tests/test_docs_remote_switch.py, so no Python environment is needed.
python3 - "$RUN_REPO/docs/nodes" <<'PYTHON' || fail 'the node pages'
import re
import sys
from pathlib import Path

for page in ("remote-sessions.md", "remote.md"):
    text = " ".join((Path(sys.argv[1]) / page).read_text(encoding="utf-8").split())
    if ("`ragon-admin server stop` and then" not in text or "`ragon-admin server start`" not in text
            or re.search(r"`ragon server (stop|start)`", text)):
        sys.exit(f"{page}: the restart of the primary is not the Linux command")
PYTHON

export_codex || fail 'export of the launcher workspace'
cmp "$RUN_REPO/ragon-rs/src/relay_cmd.rs" "$fixture/src/codex-rs/ragon/src/relay_cmd.rs" || fail 'the exported source'

export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home"
mkdir -p "$HOME"
cd "$fixture/src/codex-rs"
name=relay_cmd::tests::the_switched_off_hint_names_the_file_the_primary_reads_and_the_restart
cargo test --release -j6 -p ragon-launcher --lib "$name" -- --exact > "$RUN_EVIDENCE/relay-4811.log" 2>&1 || {
    tail -n 40 "$RUN_EVIDENCE/relay-4811.log"
    fail 'the #4811 test'
}
expect_cargo_pass "$RUN_EVIDENCE/relay-4811.log" "$name" || fail 'the #4811 receipt'
finish_run
