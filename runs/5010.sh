#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# Supply the exact release dry-run ref and commit. Verification uses the published GitHub attestation.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 5010 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ -n ${RUN_CI_BRANCH:-} ]] ||
    block_run 'set RUN_CI_BRANCH to the attesting dry-run branch of RUN_HEAD'
for tool in python3 curl git gh; do
    command -v "$tool" >/dev/null || block_run "$tool is unavailable"
done
gh auth status --hostname github.com >/dev/null 2>&1 || block_run 'GitHub artifact access is unavailable'
export CHECK_CI_HEAD="$RUN_HEAD" CHECK_CI_BRANCH="$RUN_CI_BRANCH" CHECK_CI_GREEN=1 CHECK_CI_DISPATCH=1
repo=dreamference/ragon
workflow=.github/workflows/release-dry-run.yml
check_ci release-dry-run.yml "$RUN_HEAD" \
    'attest|Hash the dry-run assets|Attest build provenance' \
    --source "$workflow#attest|inputs.attest_build" \
    "$workflow#attest|name: dry-run-build-provenance" || exit 1
run_id=$(python3 -c 'import json,sys; print(int(json.load(open(sys.argv[1]))["id"]))' "$RUN_EVIDENCE/checked-run.json")
mkdir "$fixture/build" "$fixture/provenance"
if ! {
    gh run download "$run_id" --repo "$repo" --name ragon-binaries --dir "$fixture/build" &&
    gh run download "$run_id" --repo "$repo" --name dry-run-build-provenance --dir "$fixture/provenance"
} > "$RUN_EVIDENCE/download.log" 2>&1; then
    block_run 'the hosted build or provenance artifact is unavailable'
fi
binary=$(python3 "$RUN_REPO/runs/5010.py" "$fixture/build" "$fixture/provenance/dry-run-subjects.sha256" \
    "$RUN_EVIDENCE/binary.sha256")
printf 'Hosted run %s, commit %s\n' "$run_id" "$RUN_HEAD"
shopt -s nullglob
bundles=("$fixture/provenance/"*.json "$fixture/provenance/"*.jsonl)
[[ ${#bundles[@]} == 1 && -s ${bundles[0]} ]] || { echo 'Expected one hosted attestation bundle'; exit 1; }
gh attestation verify "$binary" --repo "$repo" --bundle "${bundles[0]}" --signer-workflow "$repo/$workflow" \
    --signer-digest "$RUN_HEAD" --source-digest "$RUN_HEAD" --source-ref "refs/heads/$RUN_CI_BRANCH" \
    --format json > "$RUN_EVIDENCE/verification.json" 2> "$RUN_EVIDENCE/verification.log"
[[ -s $RUN_EVIDENCE/verification.json ]] || exit 1
finish_run
