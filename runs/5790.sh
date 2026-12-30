#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_ISSUE=${RUN_ISSUE:-5790} RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5790 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_node_pairing.py::test_push_replaces_an_imported_fleet_placeholder
# The web crate can run outside the patched Codex workspace.
mkdir "$fixture/source"
git archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
rm "$fixture/source/ragon-rs/Cargo.toml"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" cargo test -j 4 \
    --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    admin::runtime::tests::imported_unpaired_placeholder_does_not_block_confirmed_fleet \
    -- --exact | tee "$RUN_EVIDENCE/inventory.log"
grep -q '1 passed; 0 failed' "$RUN_EVIDENCE/inventory.log"
finish_run
