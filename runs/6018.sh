#!/usr/bin/env bash
# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=6018
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 6018 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# On Unix the inode already tells the two files apart: a pass there proves nothing.
case $(uname -s) in MINGW* | MSYS*) ;; *) echo 'runs/6018.sh needs Windows' >&2; exit 1 ;; esac
cd "$fixture"
cp -R "$RUN_REPO"/ragon-rs/{monitor,node-locator,safegit} .
cargo test --manifest-path monitor/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" \
    --lib -- agents::tests::a_same_length_replacement_is_read_from_the_start --exact |
    tee "$RUN_EVIDENCE/tests.log"
grep -q '1 passed; 0 failed' "$RUN_EVIDENCE/tests.log"
finish_run
