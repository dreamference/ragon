#!/usr/bin/env bash
# Regression cases for ci-result.bash: a local repository stands in for GitHub's, canned replies for its API.
set -euo pipefail

test_dir=$(cd "$(dirname "$0")" && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export STUB="$scratch/stub" REAL_GIT
REAL_GIT=$(command -v git)
mkdir -p "$STUB" "$scratch/bin"

# git reaches the local repository in place of GitHub's; curl answers from files named after the endpoint.
cat > "$scratch/bin/git" <<'GIT'
#!/usr/bin/env bash
args=()
for arg in "$@"; do args+=("${arg/#https:\/\/github.com\/dreamference\/ragon.git/file://$STUB/origin}"); done
exec "$REAL_GIT" "${args[@]}"
GIT
cat > "$scratch/bin/curl" <<'CURL'
#!/usr/bin/env bash
for url in "$@"; do :; done
name=${url#*/actions/}
name=${name%%\?*}
exec cat "$STUB/api/${name//\//_}"
CURL
chmod +x "$scratch/bin/git" "$scratch/bin/curl"

origin() { "$REAL_GIT" -C "$STUB/origin" -c user.name=t -c user.email=t@example.invalid "$@"; }
"$REAL_GIT" init --quiet --initial-branch=next/0.9.12 "$STUB/origin"
origin config uploadpack.allowFilter true
origin config uploadpack.allowAnySHA1InWant true
mkdir -p "$STUB/origin/.github/workflows"
printf 'jobs:\n  gate:\n    steps:\n      - name: Proof\n        env:\n          MUST: "1"\n' \
    > "$STUB/origin/.github/workflows/w.yml"
origin add -A
commit() {
    origin commit --quiet --allow-empty -m "$1"
    origin rev-parse HEAD
}
before=$(commit before)
fix=$(commit fix)
after=$(commit after)
origin checkout --quiet -b aside "$fix"
aside=$(commit aside)
origin checkout --quiet next/0.9.12
export FIX=$fix

cat > "$scratch/child.bash" <<'CHILD'
set -euo pipefail
source "$RUN_REPO/runs/common.bash"
source "$RUN_REPO/runs/ci-result.bash"
start_run 1 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci w.yml "$FIX" "${JOB:-build / gate}|${STEP:-Proof}" --source '.github/workflows/w.yml#gate#Proof|MUST: "1"' \
    ${RED:+--red "$RED"} || exit 1
finish_run
CHILD

fresh() { rm -rf "$STUB/api"; mkdir "$STUB/api"; : > "$STUB/runs"; }

# run ID HEAD [STATUS] [BRANCH] [REPO] [EVENT] [ATTEMPT]; the first one named is the newest
run() {
    printf '%s\n' "$1 $2 ${3:-completed} ${4:-next/0.9.12} ${5:-dreamference/ragon} ${6:-push} ${7:-1}" >> "$STUB/runs"
}

# job ID HEAD CONCLUSION STEP_CONCLUSION [NAME] [ATTEMPT] [TOTAL] [RUNNER]
job() {
    python3 - "$STUB/api" "$1" "$2" "$3" "$4" "${5:-build / gate}" "${6:-1}" "${7:-1}" "${8:-ubuntu-latest}" <<'PY'
import json
import sys
from pathlib import Path

api, run, head, conclusion, step, name, attempt, total, runner = sys.argv[1:]
reply = json.dumps({"total_count": int(total), "jobs": [{
    "name": name, "head_sha": head, "run_id": int(run), "run_attempt": int(attempt), "status": "completed",
    "conclusion": conclusion, "html_url": f"https://example.invalid/{run}", "labels": [runner],
    "steps": [{"name": "Set up", "conclusion": "success"}, {"name": "Proof", "conclusion": step},
              {"name": "Later", "conclusion": conclusion}],
}]})
Path(api, f"runs_{run}_attempts_{attempt}_jobs").write_text(reply)
Path(api, f"runs_{run}_jobs").write_text(reply)
PY
}

cases=0
expect() {
    local scenario=$1 expected=$2 rc=0
    python3 - "$STUB" <<'PY'
import json
import sys
from pathlib import Path

stub = Path(sys.argv[1])
runs = []
for line in (stub / "runs").read_text().splitlines():
    number, head, status, branch, repo, event, attempt = line.split()
    runs.append({"id": int(number), "head_sha": head, "status": status, "head_branch": branch, "event": event,
                 "head_repository": None if repo == "gone" else {"full_name": repo}, "run_attempt": int(attempt)})
    (stub / "api" / f"runs_{number}").write_text(json.dumps(runs[-1]))
(stub / "api/workflows_w.yml_runs").write_text(json.dumps({"workflow_runs": runs}))
PY
    rm -rf "$scratch/evidence"
    PATH="$scratch/bin:$PATH" RUN_REPO="$test_dir/.." RUN_PLATFORM=linux RUN_EVIDENCE="$scratch/evidence" RUN_ISSUE=1 \
        RUN_HEAD=0123456789012345678901234567890123456789 \
        "$BASH" "$scratch/child.bash" > "$scratch/out" 2>&1 || rc=$?
    local last receipts want=
    last=$(tail -n 1 "$scratch/out")
    receipts=$(grep -c '^RUN-RESULT ' "$scratch/out" || true)
    case $expected in 0) want=PASS ;; 1) want=FAIL ;; esac
    if [[ $rc != "$expected" ]] ||
        { [[ -n $want ]] && [[ $receipts != 1 || $last != "RUN-RESULT issue=1 result=$want "* ]]; } ||
        { [[ -z $want ]] && [[ $receipts != 0 || $last != 'Hosted evidence pending: '* ]]; }; then
        printf '%s: expected exit %s, got %s\n' "$scenario" "$expected" "$rc" >&2
        tail -n 6 "$scratch/out" >&2
        failed=1
    fi
    cases=$((cases + 1))
}
failed=0

fresh; run 1 "$after"; job 1 "$after" success success; expect pass 0
export JOB='build / gate@ubuntu-24.04-arm'
fresh; run 1 "$after"; job 1 "$after" success success 'build / gate' 1 1 ubuntu-24.04-arm
expect 'matching runner label' 0
fresh; run 1 "$after"; job 1 "$after" success success
expect 'wrong runner label' 75
unset JOB
fresh; run 1 "$after"; job 1 "$after" failure failure; expect 'required step failed' 1
fresh; run 1 "$after"; job 1 "$after" failure success; expect 'job red in another step' 75
fresh; run 1 "$after"; job 1 "$after" failure skipped; expect 'job red before the step' 75
fresh; run 1 "$after"; job 1 "$after" success skipped; expect 'skipped step' 75
fresh; run 1 "$after"; job 1 "$after" skipped skipped; expect 'skipped job' 75
fresh; run 1 "$after"; job 1 "$after" success success 'build / door'; expect 'renamed job' 75
fresh; run 1 "$after"; job 1 "$after" success success 'build / gate' 1 101; expect 'second jobs page' 75
fresh; run 1 "$before"; job 1 "$before" success success; expect 'commit before the fix' 75
fresh; run 1 "$aside"; job 1 "$aside" success success; expect 'commit off the release branch' 75
fresh; run 1 "$after" completed next/0.9.12 someone/ragon; job 1 "$after" success success; expect fork 75
fresh; run 1 "$after" completed next/0.9.12 dreamference/ragon pull_request; job 1 "$after" success success
expect 'pull request' 75
fresh; run 1 "$after" completed next/0.9.12 dreamference/ragon push 2
job 1 "$after" failure failure; job 1 "$after" success success 'build / gate' 2; expect 're-run passed' 0
fresh; run 1 "$after" completed next/0.9.12 dreamference/ragon push 2
job 1 "$after" success success; job 1 "$after" failure failure 'build / gate' 2; expect 're-run failed' 1
fresh; run 9 "$after" completed next/0.9.12 gone; run 1 "$after"; job 1 "$after" success success
expect 'deleted fork beside a pass' 0
fresh; run 2 "$after"; job 2 "$after" skipped skipped; run 1 "$fix"; job 1 "$fix" success success
expect 'newer run skipped the job' 0
fresh; run 2 "$after" in_progress; run 1 "$fix"; job 1 "$fix" success success; expect 'newer run in progress' 75
fresh; run 2 "$after"; job 2 "$after" failure failure; run 1 "$fix"; job 1 "$fix" success success
expect 'newer run failed' 1
fresh; expect 'no run' 75
export STEP='~Proof'
fresh; run 1 "$after"; job 1 "$after" failure failure; expect 'whole suite red' 75
fresh; run 1 "$after"; job 1 "$after" success success; expect 'whole suite green' 0
unset STEP
export RED='5|build / gate|Proof'
fresh; run 5 "$before"; job 5 "$before" failure failure; run 1 "$after"; job 1 "$after" success success
expect 'red half shown' 0
fresh; run 5 "$before"; job 5 "$before" failure success; run 1 "$after"; job 1 "$after" success success
expect 'red half missing' 75
unset RED
sed -i 's/MUST: "1"/MUST: "0"/' "$STUB/origin/.github/workflows/w.yml"
origin add -A
ungated=$(commit ungated)
fresh; run 1 "$ungated"; job 1 "$ungated" success success; expect 'gate taken out of the workflow' 75
fresh; run 2 "$ungated"; job 2 "$ungated" success success; run 1 "$after"; job 1 "$after" success success
expect 'newer run without the gate' 75
commit "Revert fix

This reverts commit $fix." > "$scratch/revert"
fresh; run 1 "$after"; job 1 "$after" success success; expect 'fix reverted after the run' 75

[[ $failed == 0 ]] || exit 1
printf '%s hosted cases passed\n' "$cases"
