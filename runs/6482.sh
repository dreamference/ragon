#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || export RUN_REPO="$(cd "$(dirname "$0")/.." && pwd)"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6482 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
source "$RUN_REPO/runs/common.bash"
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE="$own_evidence"
fi
cleanup_run() { [[ -z $own_evidence ]] || rm -rf -- "$own_evidence"; }
start_run 6482 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-code-rs ragon-rs tests/fixtures/code_index
# The crate alone: the manifest above it needs the Codex workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" cargo test \
    --manifest-path "$fixture/source/ragon-code-rs/Cargo.toml" --test router colliding_roots >"$RUN_EVIDENCE/6482.log" 2>&1 ||
    { tail -n 40 "$RUN_EVIDENCE/6482.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/6482.log" colliding_roots_do_not_share_a_graph
finish_run
