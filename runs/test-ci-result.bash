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
query=${name#*\?}
name=${name%%\?*}
file="$STUB/api/${name//\//_}"
# A listing GitHub does not answer: curl --fail ends with 22.
[[ ! -e $file.down ]] || exit 22
[[ $name == workflows/* ]] || exec cat "$file"
# GitHub lists only the runs of the branch the query names.
exec python3 - "$file" "$query" <<'PY'
import json
import sys
from urllib.parse import parse_qs

branch = parse_qs(sys.argv[2])["branch"][0]
runs = json.load(open(sys.argv[1], encoding="utf-8"))["workflow_runs"]
print(json.dumps({"workflow_runs": [run for run in runs if run["head_branch"] == branch]}))
PY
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

fresh() {
    rm -rf "$STUB/api"
    mkdir "$STUB/api"
    : > "$STUB/runs"
    : > "$STUB/windows"
    : > "$STUB/candidate"
}

# run ID HEAD [STATUS] [BRANCH] [REPO] [EVENT] [ATTEMPT]; the first one named is the newest
run() {
    printf '%s\n' "$1 $2 ${3:-completed} ${4:-next/0.9.12} ${5:-dreamference/ragon} ${6:-push} ${7:-1}" >> "$STUB/${WORKFLOW:-runs}"
}

# job ID HEAD CONCLUSION STEP_CONCLUSION [NAME] [ATTEMPT] [TOTAL] [RUNNER] [STEP]
job() {
    python3 - "$STUB/api" "$1" "$2" "$3" "$4" "${5:-build / gate}" "${6:-1}" "${7:-1}" "${8:-ubuntu-latest}" "${9:-Proof}" <<'PY'
import json
import sys
from pathlib import Path

api, run, head, conclusion, step, name, attempt, total, runner, proof = sys.argv[1:]
reply = json.dumps({"total_count": int(total), "jobs": [{
    "name": name, "head_sha": head, "run_id": int(run), "run_attempt": int(attempt), "status": "completed",
    "conclusion": conclusion, "html_url": f"https://example.invalid/{run}", "labels": [runner],
    "steps": [{"name": "Set up", "conclusion": "success"}, {"name": "Package the signed-off engine", "conclusion": "success"},
              {"name": proof, "conclusion": step},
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
for record, workflows in (
    ("runs", ("w.yml", "release-dry-run.yml")),
    ("windows", ("windows.yml",)),
    ("candidate", ("release-candidate.yml",)),
):
    runs = []
    for line in (stub / record).read_text().splitlines():
        number, head, status, branch, repo, event, attempt = line.split()
        runs.append({"id": int(number), "head_sha": head, "status": status, "head_branch": branch, "event": event,
                     "created_at": f"2026-01-01T00:00:{int(number):02}Z",
                      "head_repository": None if repo == "gone" else {"full_name": repo}, "run_attempt": int(attempt),
                     "conclusion": {"42": "failure", "43": "cancelled"}.get(number, "success")})
        (stub / "api" / f"runs_{number}").write_text(json.dumps(runs[-1]))
    for workflow in workflows:
        (stub / "api" / f"workflows_{workflow}_runs").write_text(json.dumps({"workflow_runs": runs}))
PY
    rm -rf "$scratch/evidence"
    PATH="$scratch/bin:$PATH" RUN_REPO="$test_dir/.." RUN_PLATFORM="${platform:-linux}" RUN_EVIDENCE="$scratch/evidence" RUN_ISSUE="${issue:-1}" \
        RUN_HEAD="${entry_head:-0123456789012345678901234567890123456789}" \
        "$BASH" "${entry:-$scratch/child.bash}" > "$scratch/out" 2>&1 || rc=$?
    local last receipts want=
    last=$(tail -n 1 "$scratch/out")
    receipts=$(grep -c '^RUN-RESULT ' "$scratch/out" || true)
    case $expected in 0) want=PASS ;; 1) want=FAIL ;; esac
    if [[ $rc != "$expected" ]] ||
        { [[ -n $want ]] && [[ $receipts != 1 || $last != "RUN-RESULT issue=${issue:-1} result=$want "* ]]; } ||
        { [[ -z $want ]] && [[ $receipts != 0 || $last != 'Hosted evidence pending: '* && $last != 'BLOCKED: '* ]]; }; then
        printf '%s: expected exit %s, got %s\n' "$scenario" "$expected" "$rc" >&2
        tail -n 6 "$scratch/out" >&2
        failed=1
    elif [[ ${issue:-1} == 5015 || ${issue:-1} == 5089 || ${issue:-1} == 4968 || -n ${CHECK_CI_HEAD:-} ]]; then
        printf '%s: exit %s — %s\n' "$scenario" "$rc" "$last"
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

# Run the real #689 entry point, replacing only the ancestry anchor with our fixture commit.
issue=689
entry=$scratch/689.sh
sed "s/2a1d0517942d2bcf5564bfbce7bc1c89efe32715/$fix/" "$test_dir/689.sh" > "$entry"
# Start this part of the fixture before the generic revert.
origin reset --quiet --hard "$after"
cp "$test_dir/../.github/workflows/windows.yml" "$STUB/origin/.github/workflows/"
cp "$test_dir/../.github/release-engine-windows.json" "$STUB/origin/.github/"
origin add -A
pinned=$(commit 'Windows proof sources')
sed -i 's/43373cc6e86300c4b76f1c0810bfbc8b953993a0/1111111111111111111111111111111111111111/' \
    "$STUB/origin/.github/release-engine-windows.json"
origin add -A
wrong_pin=$(commit 'Different engine')

windows_run() {
    WORKFLOW=windows run "$1" "$2" completed "${3:-next/0.9.12}" dreamference/ragon workflow_dispatch
}
windows_job() {
    job "$1" "$2" "$3" "$4" "${5:-Node engine - windows-gfx1151}" 1 1 "${6:-self-hosted}" 'The zip serves a completion'
}
fresh; windows_run 1 "$pinned"; windows_job 1 "$pinned" success success
expect '689 standalone proof' 0
fresh; windows_run 1 "$pinned"; windows_job 1 "$pinned" skipped skipped
expect '689 standalone skipped engine' 75
fresh; windows_run 1 "$pinned"; windows_job 1 "$pinned" success skipped
expect '689 standalone proof without its answer' 75
fresh; windows_run 1 "$wrong_pin"; windows_job 1 "$wrong_pin" success success
expect '689 standalone wrong pin' 75
fresh; windows_run 1 "$pinned" r12/other; windows_job 1 "$pinned" success success
expect '689 standalone wrong branch' 75
fresh; windows_run 1 "$pinned"; windows_job 1 "$pinned" success success 'Node engine - windows-gfx1151' windows-latest
expect '689 proof without the self-hosted runner' 75
fresh; run 1 "$pinned"; windows_job 1 "$pinned" success success 'build / windows / Node engine - windows-gfx1151'
expect '689 dry run proof' 0
fresh; run 1 "$wrong_pin"; windows_job 1 "$wrong_pin" success success 'build / windows / Node engine - windows-gfx1151'
expect '689 dry run wrong pin' 75
fresh; expect '689 no hosted run' 75
fresh; run 1 "$pinned"; windows_job 1 "$pinned" success success 'build / windows / Node engine - windows-gfx1151'
windows_run 2 "$pinned"; windows_job 2 "$pinned" skipped skipped
expect '689 newer skipped dispatch beside a dry run proof' 0

issue=1
entry=$scratch/child.bash
export CHECK_CI_HEAD=$pinned CHECK_CI_GREEN=1 CHECK_CI_DISPATCH=1
fresh; run 1 "$pinned" completed next/0.9.12 dreamference/ragon workflow_dispatch
job 1 "$pinned" success success
expect 'exact green dispatch' 0
fresh; run 42 "$pinned" completed next/0.9.12 dreamference/ragon workflow_dispatch
job 42 "$pinned" success success
expect 'green selected job cannot rescue a red workflow' 1
fresh; run 43 "$pinned" completed next/0.9.12 dreamference/ragon workflow_dispatch
job 43 "$pinned" success success
expect 'cancelled workflow cannot pass' 75
fresh; run 1 "$after" completed next/0.9.12 dreamference/ragon workflow_dispatch
job 1 "$after" success success
expect 'older green workflow cannot prove exact head' 75
fresh; run 1 "$pinned"; job 1 "$pinned" success success
expect 'push cannot prove dispatch inputs' 75
unset CHECK_CI_HEAD CHECK_CI_GREEN CHECK_CI_DISPATCH

issue=5015
entry=$scratch/5015.sh
sed "s/5ef475399b380b706a9de8c83c0ea1d0ab08ea99/$fix/" "$test_dir/5015.sh" > "$entry"
origin reset --quiet --hard "$after"
cp "$test_dir/../.github/workflows/"release-{dry-run,build}.yml "$STUB/origin/.github/workflows/"
origin add -A
entry_head=$(commit 'AppArmor workflow')
router_job() {
    job 1 "$entry_head" success "$1" 'build / ragon' 1 1 ubuntu-24.04-arm 'Test the code index router'
    python3 - "$STUB/api/runs_1_attempts_1_jobs" <<'PYTHON'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
data = json.loads(path.read_text())
data["jobs"][0]["steps"].append({
    "name": "Install the code indexers and their sandbox", "conclusion": "success",
})
path.write_text(json.dumps(data))
PYTHON
}
fresh; run 1 "$entry_head"; router_job success
expect '5015 hosted exact AppArmor/index router' 0
fresh; run 1 "$entry_head"; router_job skipped
expect '5015 skipped index router rejects receipt' 75

# Record complete hosted evidence, then let the real entry points stop at their
# unprovisioned native-input gates. No product binaries are faked.
cp "$test_dir/../.github/workflows/"{build-clients,windows}.yml "$STUB/origin/.github/workflows/"
origin add -A
entry_head=$(commit 'Full release workflows')
jobs() {
    python3 - "$STUB/api" "${JOB_RUN_ID:-1}" "${JOB_HEAD:-$entry_head}" "$@" <<'PYTHON'
import json
from pathlib import Path
import sys

api, run_id, head, *specs = sys.argv[1:]
records = []
for spec in specs:
    identity, *steps = spec.split("|")
    name, _, label = identity.partition("@")
    records.append({
        "name": name, "head_sha": head, "run_id": int(run_id), "run_attempt": 1,
        "status": "completed", "conclusion": "success", "labels": [label],
        "html_url": f"https://example.invalid/{len(records) + 1}",
        "steps": [
            {"name": step.lstrip("!"), "conclusion": "failure" if step.startswith("!") else "success"}
            for step in steps
        ],
    })
Path(api, f"runs_{run_id}_attempts_1_jobs").write_text(
    json.dumps({"jobs": records, "total_count": len(records)})
)
PYTHON
}

issue=1222
entry=$scratch/1222.sh
sed "s/44a1501c055fb4c25d7c776b1f076d885cc494e0/$fix/" "$test_dir/1222.sh" > "$entry"
desktop_proof='build / desktop (arm64)|Python for the node with accounts|Desktop first account and sign-out'
# candidate ID HEAD [STATUS] [BRANCH]; the real candidate runs on the release branch, beside the line's own branch.
candidate() {
    WORKFLOW=candidate run "$1" "$2" "${3:-completed}" "${4:-release/0.9.12}" dreamference/ragon workflow_dispatch
}
fresh; candidate 1 "$entry_head"; jobs "$desktop_proof"
expect '1222 matching release candidate' 0
fresh; candidate 1 "$aside"; JOB_HEAD=$aside jobs "$desktop_proof"
expect '1222 candidate SHA outside the release history' 75
fresh; candidate 1 "$entry_head" completed trial; jobs "$desktop_proof"
expect '1222 candidate run from another branch' 75
fresh; candidate 1 "$entry_head" completed next/0.9.12; jobs "$desktop_proof"
expect '1222 candidate run from the line branch' 75
fresh; run 1 "$entry_head" completed release/0.9.12; jobs "$desktop_proof"
expect '1222 dry run from the release branch' 75
fresh; candidate 42 "$entry_head"; JOB_RUN_ID=42 jobs "$desktop_proof"
expect '1222 unsuccessful candidate run' 75
# A candidate that is red in the required step, or still going, is not passed over for an older green dry run.
red_proof=${desktop_proof/|Desktop/|!Desktop}
fresh; candidate 42 "$entry_head"; JOB_RUN_ID=42 jobs "$red_proof"
expect '1222 candidate red in the required step' 1
fresh; candidate 42 "$entry_head"; JOB_RUN_ID=42 jobs "$red_proof"; run 1 "$entry_head"; jobs "$desktop_proof"
expect '1222 red candidate before an older green dry run' 1
fresh; candidate 2 "$entry_head" in_progress; run 1 "$entry_head"; jobs "$desktop_proof"
expect '1222 running candidate before an older green dry run' 75
fresh; candidate 43 "$entry_head"; JOB_RUN_ID=43 jobs "$desktop_proof"; run 1 "$entry_head"; jobs "$desktop_proof"
expect '1222 cancelled candidate before an older green dry run' 0
# A candidate list that cannot be read may hide a newer red run: no receipt, and the output names the list.
fresh; run 1 "$entry_head"; jobs "$desktop_proof"; : > "$STUB/api/workflows_release-candidate.yml_runs.down"
expect '1222 candidate listing unavailable beside a green dry run' 75
if ! grep -Fq 'the run list of release-candidate.yml could not be read' "$scratch/out"; then
    printf '1222 candidate listing unavailable: the output does not name the list\n' >&2
    tail -n 3 "$scratch/out" >&2
    failed=1
fi

# The other receipts of the shared release build: the real entry point, the real workflow as its source.
cp "$test_dir/../.github/workflows/mac-engine.yml" "$STUB/origin/.github/workflows/"
cp "$test_dir/../.github/release-engine-windows.json" "$STUB/origin/.github/"
mkdir -p "$STUB/origin/ragon-rs/browser/tests"
cp "$test_dir/../ragon-rs/browser/tests/real_chromium_smoke.rs" "$STUB/origin/ragon-rs/browser/tests/"
# The files the sources of #4353 and #6501 name.
(cd "$test_dir/.." && tar -cf - scripts/ci/primary_watchdog_windows.ps1 .github/scripts/two_account_results.py \
    ragon-rs/src/{worktree,code_index,docs_index,node_pairing,update}.rs ragon-rs/src/sandbox_share/two_accounts.rs \
    ragon-rs/desk/src/undo/{tests,windows_tests}.rs) | tar -xf - -C "$STUB/origin"
origin add -A
entry_head=$(commit 'Sources of the other receipts')
# prepare ISSUE: the real entry point with the fixture's commit as the named fix
prepare() {
    sed -E "s/^(check_.*) [0-9a-f]{40} /\1 $fix /" "$test_dir/$1.sh" > "$scratch/$1.sh"
}
# receipt ISSUE PLATFORM JOB...: green in a candidate, and green in a dry run
receipt() {
    local platform=$2 issue=$1 entry="$scratch/$1.sh"
    shift 2
    prepare "$issue"
    fresh; candidate 1 "$entry_head"; jobs "$@"
    platform=$platform expect "$issue release candidate" 0
    fresh; run 1 "$entry_head"; jobs "$@"
    platform=$platform expect "$issue dry run" 0
}
receipt 784 linux 'build / ragon-crates|Install Chromium for the release tests|Test every ragon-rs crate' \
    'build / ragon|Install Chromium for the release tests'
receipt 844 linux 'build / ragon-crates|Test every ragon-rs crate' \
    'build / ragon|Test the standalone ragon-rs crates in the export|Test the leaf ragon-rs crates'
receipt 989 linux 'build / test|Install the programs the remote tests run|Test'
receipt 1321 linux 'build / Packaged Stop and Revert (macOS)|Run real Stop and Revert from the release DMG'
windows_checks() {
    printf "build / windows / $1 - %s-pc-windows-msvc|$2\n" aarch64 x86_64
}
mapfile -t both < <(windows_checks 'Install and air gap' "The primary's watchdog against the service manager")
receipt 4353 linux "${both[@]}"
mapfile -t both < <(windows_checks 'Install and air gap' 'Sandbox setup on a PC with two users')
receipt 5078 linux "${both[@]}"
mapfile -t both < <(windows_checks ragon \
    'Sandbox files of two accounts|Launcher tests|Update from the published release to this build|Desk sandbox against the built ragon')
receipt 6501 linux "${both[@]}"

# The candidate's inputs skip two jobs: the Windows engine (windows_x64_runner: github) and the Mac image
# daemon (its version is the pinned one, so the staged Mac engine ships). It is no evidence for #689 and
# #1018 and must not hold up, or be needed for, a proof from a workflow that does run the job.
skipped_by_candidate() {
    local issue=$1 platform=$2 proof=$3 entry="$scratch/$1.sh"
    prepare "$issue"
    fresh; run 1 "$entry_head"; jobs "$proof"
    platform=$platform expect "$issue dry run" 0
    fresh; candidate 2 "$entry_head" in_progress; run 1 "$entry_head"; jobs "$proof"
    platform=$platform expect "$issue running candidate beside an older dry run proof" 0
    fresh; candidate 42 "$entry_head"; job 42 "$entry_head" skipped skipped "${proof%%[@|]*}"; run 1 "$entry_head"; jobs "$proof"
    platform=$platform expect "$issue red candidate beside an older dry run proof" 0
    fresh; candidate 1 "$entry_head"; job 1 "$entry_head" skipped skipped "${proof%%[@|]*}"
    platform=$platform expect "$issue candidate skipped the job" 75
    fresh; run 1 "$entry_head"; jobs "$proof"; : > "$STUB/api/workflows_release-candidate.yml_runs.down"
    platform=$platform expect "$issue dry run proof without the candidate listing" 0
}
engine_steps='Package the signed-off engine|The zip serves a completion'
skipped_by_candidate 689 linux "build / windows / Node engine - windows-gfx1151@self-hosted|$engine_steps"
skipped_by_candidate 1018 mac 'build / mac-engine / Image-search daemon (packed runtime)|The daemon embeds and searches'
issue=689
entry=$scratch/689.sh
fresh; candidate 2 "$entry_head" in_progress; windows_run 1 "$entry_head"
jobs "Node engine - windows-gfx1151@self-hosted|$engine_steps"
expect '689 running candidate beside an older standalone proof' 0

issue=5089
export RUN_5089_HOSTED=1
entry=$scratch/5089.sh
sed "s/6209257db053dc9794a5593d91d6d0230417858a/$fix/" "$test_dir/5089.sh" > "$entry"
dry_jobs=(
    "codex-tests|Codex's tests on the patched tree"
    'e2e-remote|Pairing and revocation against the installed Linux node'
    'rust-lint / lint-watchdog|Clippy (ragon-rs/watchdog)'
    'search-service-conformance / conformance|Run the live sidecar gate'
    'launcher-macos / launcher' 'desk-macos / desk'
)
fresh; run 1 "$entry_head"
jobs 'build / test|Install the programs the remote tests run|Test' "${dry_jobs[@]}"
expect '5089 matching hosted lanes reach the source preflight' 75
grep -Fq 'set RUN_BUILD_REPO' "$scratch/out" || failed=1
fresh; run 1 "$entry_head"
jobs 'build / test|Install the programs the remote tests run|!Test' "${dry_jobs[@]}"
expect '5089 required test step failure' 1
unset RUN_5089_HOSTED

issue=4968
entry=$scratch/4968.sh
sed "s/73ba3cccab62652f48232b4efb6d9427057d9fd0/$fix/" "$test_dir/4968.sh" > "$entry"
export RUN_CI_BRANCH=next/0.9.12
brew='Install this build with Homebrew from a stand-in release'
scoop='Install this build with Scoop from a stand-in release'
package_jobs=(
    'build / test|Test'
    "build / ragon|Test the built ragon's commands|Test that ragon browser pair pairs with a real Firefox|Test the code index router|Test the local file index|Test adapters against the built ragon"
    "build / ragon-clients / Homebrew install - aarch64-apple-darwin@macos-15|$brew"
    "build / ragon-clients / Homebrew install - x86_64-apple-darwin@macos-15-intel|$brew"
    "build / windows / Install and air gap - x86_64-pc-windows-msvc@windows-latest|$scoop"
)
fresh; run 1 "$entry_head"
jobs "${package_jobs[@]}" "build / windows / Install and air gap - aarch64-pc-windows-msvc@windows-11-arm|$scoop"
expect '4968 matching hosted lanes reach the built Firefox preflight' 75
grep -Fq 'stage the built Linux kit' "$scratch/out" || failed=1
fresh; run 1 "$entry_head"
jobs "${package_jobs[@]}" "build / windows / Install and air gap - aarch64-pc-windows-msvc@windows-11-arm|!$scoop"
expect '4968 arm64 Scoop failure' 1
unset RUN_CI_BRANCH

[[ $failed == 0 ]] || exit 1
printf '%s hosted cases passed\n' "$cases"
