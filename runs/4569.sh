#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=platform-specific kit=none tools=cargo
# covers: the Linux half: #4029, and that the stand-in engine of #3016 is not serial. It does not cover the
# desktop notice test of #3016 on native Windows x64 (bug #3016 was red there only): that run is separate.
# Issue #4569 (rows #3016 and #4029): the stand-in engine of the desktop notice tests answers beside an
# idle connection, and the test that builds the real wheel writes nothing into the checkout.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4569 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The wheel is built with the setuptools of the test's own Python.
prepare_run_python setuptools wheel || exit 1
export_codex || exit 1
# #4029, in the copy: a build that writes there shows, as RUN_REPO is read only.
cd "$fixture/source"
run_pytest 1 tests/test_release_install.py::test_the_real_wheel_is_built_without_writing_into_the_checkout
# #3016: the export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/update.rs" "$fixture/src/codex-rs/ragon/src/update.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    the_stand_in_engine_answers_while_an_earlier_connection_is_idle
    the_desktop_notice_comes_from_a_native_node_that_advertises_nothing
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/update::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test update::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
