#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6613 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
source "$RUN_REPO/runs/common.bash"
evidence=
if [ -z "${RUN_EVIDENCE:-}" ]; then
    evidence=$(mktemp -d)
    export RUN_EVIDENCE="$evidence"
fi
cleanup_run() { if [ -n "$evidence" ]; then rm -rf -- "$evidence"; fi; }
start_run 6613 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/node-package
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test=archive::tests::stage_syncs_manifest_before_returning
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/node-package/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$test"
finish_run
