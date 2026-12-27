#!/usr/bin/env bash
# est_minutes=20 needs=none platform=mac scope=platform-specific
# Issue #1013, row #252: the Mac box proofs run the ignored host-safety readings on a real Mac and
# go red when that test is skipped or fails. RUN_REPO is a checkout at RUN_HEAD. EXPORT may name a
# codex-rs export of the same head; without it the script makes one (needs Python 3.11 and codex/).
set -euo pipefail
: "${RUN_REPO:?}" "${RUN_PLATFORM:?}" "${RUN_HEAD:?}" "${RUN_EVIDENCE:?}"
export PATH="$PATH:$HOME/.cargo/bin"
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-1013.XXXXXX")
finish() {
    local rc=$? result=PASS
    rm -rf -- "$fixture"
    if [[ $rc != 0 ]]; then result=FAIL; rc=1; fi
    printf 'RUN-RESULT issue=1013 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$RUN_PLATFORM" "$RUN_HEAD"
    exit "$rc"
}
trap finish EXIT
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin && $(uname -m) == arm64 ]]
mkdir -p "$RUN_EVIDENCE"
if [[ -z ${EXPORT:-} ]]; then
    HOME="$fixture" PYTHONPATH="$RUN_REPO" "${RUN_PYTHON:-python3}" -c 'import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B
sys.exit(0 if B.prepare_source(sys.argv[1]) else 1)' "$fixture/src"
    EXPORT="$fixture/src/codex-rs"
fi
test -f "$EXPORT/ragon/src/host_safety_macos.rs"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
proofs() { bash "$RUN_REPO/scripts/qa/macos_qa.sh" --box-proofs "$EXPORT"; }

proofs 2>&1 | tee "$RUN_EVIDENCE/positive.log"
grep -Fxq 'test host_safety_macos::tests::real_host_readings ... ok' "$RUN_EVIDENCE/positive.log"
grep -Fxq 'box proofs (mac): all passed' "$RUN_EVIDENCE/positive.log"

# Negative controls: a stand-in cargo that skips the test, then one that fails it.
for control in 'ignored:ok. 0 passed; 0 failed; 1 ignored:0' 'FAILED:FAILED. 0 passed; 1 failed; 0 ignored:101'; do
    IFS=: read -r state summary code <<<"$control"
    mkdir -p "$fixture/$state"
    printf '#!/bin/sh\nprintf "running 1 test\\ntest host_safety_macos::tests::real_host_readings ... %s\\n\\ntest result: %s; 0 measured; 0 filtered out\\n"\nexit %s\n' \
        "$state" "$summary" "$code" >"$fixture/$state/cargo"
    chmod +x "$fixture/$state/cargo"
    rc=0
    PATH="$fixture/$state:$PATH" proofs >"$RUN_EVIDENCE/control-$state.log" 2>&1 || rc=$?
    [[ $rc != 0 ]]
    grep -Fxq 'box proofs (mac): FAILED' "$RUN_EVIDENCE/control-$state.log"
    echo "control $state: exit $rc (red, as required)"
done
