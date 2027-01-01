#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
source "$RUN_REPO/runs/common.bash"
start_run 6609 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
for file in src/node_update.rs supervisor/src/sidecar_run.rs supervisor/src/sidecar.rs; do
    cmp "$RUN_REPO/ragon-rs/$file" "$RAGON_TEST_WORKSPACE/ragon/$file"
done
cd "$RAGON_TEST_WORKSPACE"
run_tests() {
    local package=$1 log=$RUN_EVIDENCE/$1.log name
    shift
    cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p "$package" --lib -- --exact "$@" 2>&1 | tee "$log"
    for name in "$@"; do grep -Fxq "test $name ... ok" "$log"; done
}
run_tests ragon-supervisor sidecar_run::tests::server_sidecar_check_refuses_what_prepare_refuses_and_changes_nothing
run_tests ragon-launcher \
    node_update::tests::an_update_that_refuses_the_sidecar_settings_leaves_the_node_running \
    node_update::tests::an_update_whose_sidecar_settings_are_accepted_goes_through \
    node_update::tests::a_staged_version_is_refused_by_every_answer_but_yes_and_the_usage_of_one_without_the_check
finish_run
