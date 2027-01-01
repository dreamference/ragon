#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_ISSUE=6651
temporary_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    temporary_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$temporary_evidence
fi
cleanup_run() {
    if [[ -n $temporary_evidence ]]; then
        rm -rf -- "$temporary_evidence"
    fi
}
source "$RUN_REPO/runs/common.bash"
start_run 6651 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
for test in streaming_uses_the_deadline_started_before_discovery \
            a_slow_git_takes_nothing_of_the_second_before_the_deadline; do
    name="advise::stream_tests::$test"
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$name" || exit 1
done
finish_run
