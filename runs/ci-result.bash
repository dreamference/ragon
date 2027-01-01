# Public Actions receipts. Job specifications use job-name|step-name|step-name.
# A job-name@runner-label specification also requires that exact runner label.
# --also-workflow accepts another workflow and its job spec as workflow.yml|job|step.
# Optional workflow source checks use path[#job[#step]]|literal; these must hold at the CI SHA.
# --red checks one named older run instead: run-id|job|step, where that step had to fail.
# A step marked ~ runs far more than the issue's own tests, so its failure is no verdict on the issue.
# Runs are read newest first. The first one that shows every job and step passed is a PASS, the first
# one where a required step failed is a FAIL. A run without either (skipped, cancelled, red in another
# step) says nothing, and the next older one is read. A run that is still going, or whose workflow lost
# a gate, is waited for: an older pass must not close an issue ahead of it.
# Exit 75 without a receipt means the hosted evidence is unavailable or incomplete.
# For jobs of release-build.yml that both top-level workflows run. A job the candidate's own inputs skip
# (#689, #1018) is read with check_ci, or a candidate would hold it up for nothing. The candidate runs on the release
# branch; its commit must still be on the line. A candidate that did not end green is never a PASS, but a
# required step that failed in it is a FAIL, and one still running is waited for, like any other run.
check_release_build_ci() {
    CHECK_CI_RELEASE_CANDIDATE=1 check_ci release-dry-run.yml "$@"
}

check_ci() {
    local rc
    rc=0
    python3 - "$fixture" "$RUN_EVIDENCE" "$@" <<'PYTHON' || rc=$?
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import urlencode

fixture, evidence, workflow, fix, *requirements = sys.argv[1:]
groups = {"": [], "--source": [], "--red": [], "--also-workflow": []}
group = ""
for item in requirements:
    if item in groups:
        group = item
    else:
        groups[group].append(item)
jobs, source_checks, red_checks, alternatives = groups.values()
workflows = {workflow: jobs}
for alternative in alternatives:
    filename, _, job = alternative.partition("|")
    if not job:
        sys.exit("Invalid alternate hosted proof configuration")
    workflows.setdefault(filename, []).append(job)

candidate = "release-candidate.yml"
if os.environ.get("CHECK_CI_RELEASE_CANDIDATE") == "1":
    workflows[candidate] = jobs

repo = "dreamference/ragon"
exact_head = os.environ.get("CHECK_CI_HEAD")
branch = os.environ.get("CHECK_CI_BRANCH", "next/0.9.12") if exact_head else "next/0.9.12"
require_green = exact_head and os.environ.get("CHECK_CI_GREEN") == "1"
# The candidate is dispatched on the release branch, every other workflow on the line's own.
branches = {candidate: "release/0.9.12"}
dispatch_only = exact_head and os.environ.get("CHECK_CI_DISPATCH") == "1"
api = f"https://api.github.com/repos/{repo}/actions"
# Each run read costs one of the 60 anonymous API requests an address has in an hour.
MAX_RUNS = 5
sha = re.compile(r"[0-9a-f]{40}")
git_dir = Path(fixture) / "release.git"
env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")


def pending(message):
    prefix = "BLOCKED: " if exact_head else "Hosted evidence pending: "
    print(f"{prefix}{message}")
    sys.exit(75)


def get(endpoint, filename):
    reply = subprocess.check_output(
        ["curl", "-q", "--fail", "--silent", "--show-error", "--max-time", "20",
         "--header", "Accept: application/vnd.github+json", api + endpoint],
        timeout=25,
    )
    (Path(evidence) / filename).write_bytes(reply)
    return json.loads(reply)


def git(*args, check=True):
    return subprocess.run(
        ["git", "-c", "credential.helper=", "--git-dir", str(git_dir), *args],
        env=env, text=True, stdout=subprocess.PIPE, check=check, timeout=120,
    )


def ancestor(older, newer):
    rc = git("merge-base", "--is-ancestor", older, newer, check=False).returncode
    if rc not in (0, 1):
        pending("release ancestry could not be established")
    return rc == 0


def check_run():
    if not sha.fullmatch(fix) or any(
        not re.fullmatch(r"[a-z0-9-]+\.yml", filename) or not specs
        for filename, specs in workflows.items()
    ):
        sys.exit("Invalid hosted proof configuration")
    if exact_head and (not sha.fullmatch(exact_head)
                       or not re.fullmatch(r"[a-zA-Z0-9._/-]+", branch)
                       or ".." in branch or "//" in branch):
        sys.exit("Invalid hosted build head or branch")
    candidates = []
    for filename, specs in workflows.items():
        evidence_name = "workflow-runs.json" if filename == workflow else f"{filename}-runs.json"
        listed_branch = branches.get(filename, branch)
        query = {"branch": listed_branch, "per_page": 30}
        if exact_head:
            query["head_sha"] = exact_head
        try:
            runs = get(f"/workflows/{filename}/runs?{urlencode(query)}", evidence_name)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            # Not an empty list: a newer run in it may be red or still going.
            pending(f"the run list of {filename} could not be read ({type(error).__name__})")
        candidates.extend(
            (run, specs, filename == candidate) for run in runs["workflow_runs"]
            if run["head_branch"] == listed_branch
            and (run["head_repository"] or {}).get("full_name") == repo
            and run["event"] in ("push", "workflow_dispatch")
            and (not dispatch_only or run["event"] == "workflow_dispatch")
            and (filename != candidate or run["event"] == "workflow_dispatch")
            and (run["head_sha"] == exact_head if exact_head else sha.fullmatch(run["head_sha"]))
        )
    if len(workflows) > 1:
        candidates.sort(key=lambda candidate: (candidate[0]["created_at"], candidate[0]["id"]),
                        reverse=True)
    if not candidates:
        pending("no release-branch run found")

    # The placer supplies a source archive without .git. Fetch commit history
    # without blobs or trees. This uses Git transport, separate from the API limit.
    git("init", "--bare", "--quiet")
    git("remote", "add", "origin", f"https://github.com/{repo}.git")
    git("config", "remote.origin.promisor", "true")
    git("config", "remote.origin.partialclonefilter", "tree:0")
    git("fetch", "--quiet", "--no-tags", "--filter=tree:0", "origin",
        f"refs/heads/{branch}:refs/heads/release")
    release = "refs/heads/release"
    if not ancestor(fix, release):
        pending("the named fix is outside the release branch")
    if git("log", "--format=%H", "--ancestry-path", f"{fix}..{release}",
           "--fixed-strings", f"--grep=This reverts commit {fix}").stdout.strip():
        pending("the release branch reverts the named fix")
    for spec in red_checks:
        check_red(spec, release)
    qualifying = []
    for run, specs, is_candidate in candidates:
        head = run["head_sha"]
        if git("cat-file", "-e", f"{head}^{{commit}}", check=False).returncode == 0:
            if ancestor(head, release) and ancestor(fix, head):
                qualifying.append((run, specs, is_candidate))
    if not qualifying:
        pending("no listed release-branch run contains the named fix")
    reasons = []
    for run, specs, is_candidate in qualifying[:MAX_RUNS]:
        reason = judge(run, specs)
        if reason is None and is_candidate and run["conclusion"] != "success":
            reason = f"the release candidate ended {run['conclusion']}"
        if reason is None:
            (Path(evidence) / "checked-run.json").write_text(json.dumps(run), encoding="utf-8")
            return
        reasons.append(f"run {run['id']}: {reason}")
        if not exact_head:
            print(reasons[-1])
    pending(reasons[0])


def check_red(spec, release):
    run_id, name, step = spec.split("|")
    run = get(f"/runs/{int(run_id)}", f"red-{run_id}.json")
    if run["head_branch"] != branch or not ancestor(run["head_sha"], release):
        pending(f"run {run_id} is outside the release branch")
    listed = get(f"/runs/{int(run_id)}/jobs?per_page=100", f"red-{run_id}-jobs.json")["jobs"]
    failed = [job for job in listed if job["name"] == name and job["conclusion"] == "failure"
              and any(item["name"] == step and item["conclusion"] == "failure" for item in job["steps"])]
    if len(failed) != 1:
        pending(f"run {run_id} does not show {step} red")
    print(f"red as required {failed[0]['html_url']} ({run['head_sha']})")


def missing_source(head):
    """The first workflow gate the CI commit lacks, or None."""
    sources = {}
    for source in source_checks:
        location, literal = source.split("|", 1)
        path, *sections = location.split("#")
        if path not in sources:
            sources[path] = git("show", f"{head}:{path}").stdout
        content = sources[path]
        if sections:
            job_pattern = rf"^  {re.escape(sections[0])}:[^\n]*$(.*?)(?=^  [\w-]+:|\Z)"
            job = re.search(job_pattern, content, re.MULTILINE | re.DOTALL)
            content = job[1] if job else ""
        if len(sections) == 2:
            step_pattern = rf"^      - name: {re.escape(sections[1])}\n(.*?)(?=^      - |\Z)"
            step = re.search(step_pattern, content, re.MULTILINE | re.DOTALL)
            content = step[1] if step else ""
        if literal not in content:
            return f"the CI SHA lacks the required gate in {location}"
    return None


def judge(run, specs):
    """None when the run shows every requirement, else why it does not. Exits 1 on a failed requirement."""
    head = run["head_sha"]
    if run["status"] != "completed":
        pending(f"run {run['id']} is still in progress")
    if require_green and run.get("conclusion") != "success":
        if run.get("conclusion") in ("failure", "timed_out"):
            sys.exit(f"release dry run {run['id']} ended {run['conclusion']}")
        return "the release dry run did not finish successfully"
    lacking = missing_source(head)
    if lacking:
        pending(f"run {run['id']}: {lacking}")
    run_id = int(run["id"])
    attempt = int(run["run_attempt"])
    response = get(f"/runs/{run_id}/attempts/{attempt}/jobs?per_page=100", f"jobs-{run_id}.json")
    if response["total_count"] > len(response["jobs"]):
        return "the run exceeds the single jobs page"
    incomplete = []
    for spec in specs:
        job_spec, *steps = spec.split("|")
        name, _, runner_label = job_spec.partition("@")
        matches = [job for job in response["jobs"] if job["name"] == name]
        if len(matches) != 1:
            incomplete.append(f"expected exactly one job named {name}")
            continue
        job = matches[0]
        if runner_label and runner_label not in (job.get("labels") or []):
            incomplete.append(f"{name} lacks the {runner_label} runner label")
            continue
        if (job["head_sha"] != head or job["run_id"] != run_id
                or job["run_attempt"] != attempt or job["status"] != "completed"):
            incomplete.append(f"{name} has no completed job for this SHA and attempt")
            continue
        print(f"{job['conclusion']} {job['html_url']} ({head}, attempt {attempt})")
        for step in steps:
            wanted = step.lstrip("~")
            found = [item["conclusion"] for item in job["steps"] if item["name"] == wanted]
            if found == ["success"]:
                continue
            if step == wanted and ("failure" in found or "timed_out" in found):
                print(f"required step failed: {wanted}")
                sys.exit(1)
            incomplete.append(f"required step did not pass: {wanted}")
        if job["conclusion"] != "success":
            incomplete.append(f"{name} ended {job['conclusion']}")
    return "; ".join(incomplete) or None

try:
    check_run()
except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
    pending(f"could not validate the public evidence ({type(error).__name__})")
PYTHON
    if [[ $rc == 75 ]]; then
        rm -rf -- "$fixture" || return 1
        trap - EXIT
        exit 75
    fi
    return "$rc"
}
