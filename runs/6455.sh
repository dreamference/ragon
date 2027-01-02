#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=platform-specific kit=none tools=pwsh,cargo
# Issue #6455: a fresh Windows node settles its model journal at the end of the install, and `ragon update` settles
# the one an older installer left.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6455 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source install.ps1 tests/windows/install-node.tests.ps1
(cd "$fixture/source" &&
    POWERSHELL_TELEMETRY_OPTOUT=1 pwsh -NoLogo -NoProfile -File tests/windows/install-node.tests.ps1 -FreshSidecarsOnly)

tests=(
    an_update_after_an_uncommitted_fresh_install_settles_the_model_journal
    a_model_journal_that_may_still_be_needed_stops_the_update
    an_update_waits_for_another_before_it_settles_the_model_journal
    an_interrupted_add_keeps_its_models_when_the_incoming_update_fails
    an_applied_journal_settled_before_an_unusable_archive_loses_no_model
)
if [[ -n ${RUN_LAUNCHER_TEST_BIN:-} ]]; then
    launcher_tests=("$RUN_LAUNCHER_TEST_BIN")
else
    rm -rf "$fixture/source"
    export_codex || exit 1
    cd "$fixture/src/codex-rs"
    launcher_tests=(cargo test --release -p ragon-launcher --lib --)
fi
"${launcher_tests[@]}" --exact "${tests[@]/#/node_update::tests::}" | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test node_update::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
