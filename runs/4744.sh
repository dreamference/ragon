#!/usr/bin/env bash
# est_minutes=3
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
crate=$(mktemp -d) || exit 1
trap 'rm -rf "$crate"' EXIT
if python3 -m pytest -q tests/test_node.py::test_failed_result_save_keeps_the_job_files &&
    git archive "$head" ragon-rs/{supervisor,airgapped,safegit,log,node-package,vectors} | tar -x -C "$crate" &&
    cargo test --manifest-path "$crate/ragon-rs/supervisor/Cargo.toml" --lib job_exec::tests::unsaved_result_survives_runner_cleanup -- --exact; then
    result=PASS
fi
printf 'RUN-RESULT issue=4744 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
