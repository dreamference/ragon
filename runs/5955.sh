#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=rustc
# Run the uninstall survey against a temporary tree and a fixture mount table.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5955 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
rustc --edition 2024 --test "$RUN_REPO/ragon-rs/src/uninstall_venv.rs" -o "$fixture/uninstall-venv-tests"
"$fixture/uninstall-venv-tests" --exact tests::a_tree_with_a_mount_below_it_stays 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" tests::a_tree_with_a_mount_below_it_stays
finish_run
