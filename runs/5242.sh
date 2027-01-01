#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-5242}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case "$(uname -s)" in
        Darwin) RUN_PLATFORM=mac ;;
        *) RUN_PLATFORM=$(uname -s | tr '[:upper:]' '[:lower:]') ;;
    esac
fi
export RUN_PLATFORM
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5242 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0032-tests-exec-stop-hook-error.patch"
cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 RUST_MIN_STACK=8388608
name=suite::hooks::exec_prints_stop_hook_warning
cargo test --release -p codex-exec --test all "$name" -- --exact \
    > "$RUN_EVIDENCE/cargo.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/cargo.log"; exit 1; }
grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/cargo.log"
finish_run
