"""The release check's own steps, attempt after attempt, on a small stand-in for the host.

The shell of the workflow files and the programs are the real ones. Stand-ins: the host (jobs, artifacts,
expressions), the machine script, pytest, `gh` and `dpkg-deb`, and the suites' declarations.
"""

import gzip
import hashlib
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
RUNNER = Path("scripts/release_check_suites.py")
WORKFLOWS = Path(".github/workflows")
CHECK = WORKFLOWS / "release-check-suites.yml"
JOIN = "required-parts"
PROGRAM = "python3 scripts/suite_parts.py"
SIDECARS = "job:live-sidecars"
ADMIN = {f"admin:{name}" for name in ("restart", "cli", "company", "local")}
SUITES = {"good", "bad", "makes-its-own", "reach", "browser", "service"}
MACHINE_PARTS = SUITES | {"web-candidate"} | ADMIN
# What no attempt can compare with an earlier one: an archive made on the way, a service behind a port.
NEVER_REUSED = {"makes-its-own", "service"}
# Steps that fetch from outside: `Host.prepare` leaves what they leave.
FETCHING = {
    "What the machine must bring, all of it named",
    "Codex submodule",
    "Unmodified Codex of the pinned tag",
    "Browser test runner for the keycloak-browser suite",
    "Terminal emulator for the node-slash suite",
    "Extract pinned NetBird executables for the reachability suite",
}
DECLARATIONS = """SUITES: tuple[Suite, ...] = (
    Suite("good", ("tests/test_good.py",)),
    Suite("bad", ("tests/test_bad.py",)),
    Suite("makes-its-own", ("tests/test_good.py",), makes=("made.tar",)),
    Suite("reach", ("tests/test_good.py",), needs=("RAGON_REMOTE_REACHABILITY_BIN_DIR",)),
    Suite("browser", ("tests/test_good.py",), needs=("RAGON_E2E_PLAYWRIGHT_DIR",)),
    Suite("service", ("tests/test_good.py",), needs=("FIXTURE_SERVICE_PORT",)),
    Suite("web-candidate", ("tests/test_web_ask_browser_gated.py",), explicit_only=True),
)"""
PYTEST = """import os, sys
report = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--junitxml="))
bad = any("test_bad" in a for a in sys.argv) and os.environ["GITHUB_RUN_ATTEMPT"] == "1"
names = sys.argv[sys.argv.index("-k") + 1].split(" or ") if "-k" in sys.argv else ["test_a"]
cases = "".join(f'<testcase name="{n}" classname="tests.test_web_ask_browser_gated"/>' for n in names)
open(report, "w").write(f'<testsuite tests="{len(names)}" failures="{int(bad)}">{cases}</testsuite>')
sys.exit(bad)
"""
MACHINE = """set -eu
case "$1" in
  start)
    programs=$HOME/.local/share/dreamference/ragon/bin
    mkdir -p "$programs" "$RUNNER_TEMP/venv/bin"
    install -m 755 "$(dirname "$RAGON_E2E_RAGON")"/* "$programs/"
    [[ ! -f $RUNNER_TEMP/other-program ]] || cp "$RUNNER_TEMP/other-program" "$programs/ragon"
    echo "VIRTUAL_ENV=$RUNNER_TEMP/venv" >> "$GITHUB_ENV"
    printf '%s\\n' "$programs" "$RUNNER_TEMP/venv/bin" >> "$GITHUB_PATH" ;;
  admin)
    # what using a browser and a Python package leaves beside them
    touch "$RUNNER_TEMP/ms-playwright/chromium-1/DEPENDENCIES_VALIDATED"
    mkdir -p "$RUNNER_TEMP/venv/lib/site-packages/__pycache__"
    echo compiled > "$RUNNER_TEMP/venv/lib/site-packages/__pycache__/tool.pyc"
    [[ ! -f $RUNNER_TEMP/late-change || $2 != cli ]] || echo late > "$RUNNER_TEMP/netbird/netbird"
    [[ "$2:$GITHUB_RUN_ATTEMPT" != cli:1 ]] || exit 10 ;;
esac
"""


def first_of(text, sign, context, last):
    """`||` and `&&` of the host: the first value that decides, else the last one."""
    found = ""
    for piece in text.split(sign):
        found = evaluate(piece, context)
        if bool(found) is last:
            break
    return found


def looked_up(text, context):
    """A literal, a status function or a dotted name; a name that is not there is empty."""
    known = {
        "always()": True,
        "cancelled()": False,
        "toJSON(needs)": json.dumps(context.get("needs")),
    }
    if text.startswith("'") or text in known:
        return known.get(text, text.strip("'"))
    found = context
    for name in text.split("."):
        found = found.get(name, "") if isinstance(found, dict) else ""
    return found


def evaluate(text, context):
    """The few forms of expression these workflows use."""
    text = text.strip()
    for sign, last in ((" || ", True), (" && ", False)):
        if sign in text:
            return first_of(text, sign, context, last)
    if found := re.fullmatch(r"(.*) (==|!=) (.*)", text):
        return (evaluate(found[1], context) == evaluate(found[3], context)) == (found[2] == "==")
    return not evaluate(text[1:], context) if text.startswith("!") else looked_up(text, context)


def render(text, context):
    return re.sub(r"\$\{\{(.*?)\}\}", lambda found: str(evaluate(found[1], context)), str(text))


def wanted(item, context, healthy):
    """Whether the host starts a step or job: one without a status function needs success so far."""
    text = re.sub(r"^\$\{\{|\}\}$", "", str(item.get("if", "always() && !cancelled()")))
    own = "if" in item and ("always()" in text or "cancelled()" in text)
    return bool((healthy or own) and evaluate(text, context))


class Host:
    """One workflow run: its artifacts, and the last result and outputs of each job."""

    def __init__(self, base):
        self.base = base
        self.copy = base / "checkout"
        for name in (
            RUNNER,
            Path("scripts/suite_parts.py"),
            *(p.relative_to(ROOT) for p in (ROOT / WORKFLOWS).glob("*.y*ml")),
        ):
            (self.copy / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.copy / name)
        source = (ROOT / RUNNER).read_text(encoding="utf-8")
        start, end = (
            source.index("SUITES: tuple[Suite, ...] = ("),
            source.index("\n\n\nFILE_SWITCHES"),
        )
        (self.copy / RUNNER).write_text(source[:start] + DECLARATIONS + source[end:])
        (self.copy / "pytest.py").write_text(PYTEST)
        (self.copy / "tests").mkdir()
        for name in ("good", "bad", "web_ask_browser_gated"):
            (self.copy / f"tests/test_{name}.py").touch()
        script = self.copy / ".github/scripts/release_check_machine.sh"
        script.parent.mkdir()
        script.write_text(MACHINE)
        self.store = base / "artifacts"
        self.store.mkdir()
        self.tools = base / "tools"
        self.tools.mkdir()
        self.tool("dpkg-deb", 'tar -xf "$2" -C "$3"')
        self.tool(
            "gh",
            'case "$*" in *actions/runs/120/artifacts*) cat "$FIXTURE_LISTING" ;;'
            ' *actions/runs/120/jobs*filter=all*) cat "$FIXTURE_JOBS" ;; *) exit 1 ;; esac',
        )
        self.needs = {}
        self.starts = []  # the host's list of jobs, all attempts
        self.caller = (
            "suites / "  # what the host puts before each name; nothing when started by hand
        )
        self.inputs = {"browser": "1", "package": "1", "venv": "1", "terminal": "1", "netbird": "1"}
        self.sidecars = {"": "success"}  # the end of each instance of the called check
        self.flags = []
        self.build("candidate")

    def clone(self, base):
        """The same run in another folder."""
        other = Host(base)
        shutil.copytree(self.store, other.store, dirs_exist_ok=True)
        other.needs = json.loads(json.dumps(self.needs))
        other.starts = json.loads(json.dumps(self.starts))
        shutil.copy(self.copy / CHECK, other.copy / CHECK)
        return other

    def tool(self, name, text):
        path = self.tools / name
        path.write_text(f"#!/bin/bash\n{text}\n")
        path.chmod(0o755)

    def build(self, words):
        """The two artifacts of the release build."""
        arm = platform.machine() in {"aarch64", "arm64"}
        target = f"{'aarch64' if arm else 'x86_64'}-unknown-linux-gnu"
        folder = self.store / "ragon-binaries"
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir()
        packed = folder / f"ragon-{target}.gz"
        packed.write_bytes(
            gzip.compress(f"#!/bin/sh\n# {words}\necho ragon 9.9.9\n".encode(), mtime=0)
        )
        digest = hashlib.sha256(packed.read_bytes()).hexdigest()
        (folder / f"ragon-{target}.sha256sums").write_text(f"{digest}  {packed.name}\n")
        self.arch = "ARM64" if arm else "X64"
        folder = self.store / f"desktop-bundles-{'arm64' if arm else 'amd64'}" / "deb"
        folder.mkdir(parents=True, exist_ok=True)
        with tarfile.open(folder / "ragon.deb", "w") as file:
            item = tarfile.TarInfo("usr/lib/ragon/Ragon")
            item.size, item.mode = 3, 0o755
            file.addfile(item, io.BytesIO(b"app"))

    def jobs(self):
        return yaml.safe_load((self.copy / CHECK).read_text(encoding="utf-8"))["jobs"]

    def change(self, change):
        """Another release check workflow in the checkout."""
        data = yaml.safe_load((self.copy / CHECK).read_text(encoding="utf-8"))
        change(data["jobs"])
        (self.copy / CHECK).write_text(yaml.safe_dump(data))

    def listed(self):
        return subprocess.run(
            [sys.executable, "scripts/suite_parts.py", "list"],
            cwd=self.copy, text=True, capture_output=True, check=False, timeout=60,
        )  # fmt: skip

    def prepare(self, temp, env):
        """What the steps in FETCHING leave on the machine."""
        if sys.platform == "darwin" and platform.machine() == "arm64":
            pytest.skip(
                "the suites step unpacks the archive named after uname -m, "
                "which is arm64 on this Mac, while the join reads aarch64"
            )
        files = {
            "ms-playwright/chromium-1/chrome": self.inputs["browser"],
            "desktop/node_modules/playwright/index.js": self.inputs["package"],
            "venv/lib/site-packages/tool.py": self.inputs["venv"],
            "terminal-deps/pyte/__init__.py": self.inputs["terminal"],
            "netbird/netbird": self.inputs["netbird"],
        }
        for name, text in files.items():
            (temp / name).parent.mkdir(parents=True, exist_ok=True)
            (temp / name).write_text(text)
        for name in self.flags:
            (temp / name).write_text("#!/bin/sh\necho another program\n")
        env["PLAYWRIGHT_BROWSERS_PATH"] = str(temp / "ms-playwright")
        env["RAGON_E2E_PLAYWRIGHT_DIR"] = str(temp / "desktop")
        env["RAGON_REMOTE_REACHABILITY_BIN_DIR"] = str(temp / "netbird")
        env["FIXTURE_SERVICE_PORT"] = "1"

    def artifact(self, step, context, downloaded):
        given = {key: render(value, context) for key, value in step["with"].items()}
        if "download-artifact@" in step["uses"]:
            folder = Path(given["path"])
            if "name" in given:
                shutil.copytree(self.store / given["name"], folder, dirs_exist_ok=True)
                return
            for found in self.store.glob(given["pattern"]):
                shutil.copytree(found, folder / found.name)
            if downloaded:
                downloaded(folder)
            return
        folder = self.store / given["name"]
        assert not folder.exists(), f"the host refuses a second artifact {given['name']}"
        files = [Path(line) for line in given["path"].split("\n") if line and Path(line).is_file()]
        assert files or given.get("if-no-files-found") != "error"
        for file in files:
            folder.mkdir(exist_ok=True)
            shutil.copy(file, folder)

    def job(self, name, number, job, inputs, *, end="", downloaded=None):
        """One job on a fresh machine: its result, outputs and everything it printed."""
        folder = re.sub(r"\W", "_", name)
        temp = self.base / f"temp-{number}-{folder}"
        shutil.rmtree(temp, ignore_errors=True)
        temp.mkdir()
        path = f"{self.tools}:{Path(sys.executable).parent}:{os.environ['PATH']}"
        env = {
            "HOME": str(temp),
            "RUNNER_TEMP": str(temp),
            "GITHUB_RUN_ID": "120",
            "GITHUB_SHA": "a" * 40,
            "GITHUB_REPOSITORY": "example/product",
            "GITHUB_RUN_ATTEMPT": str(number),
            "GITHUB_STEP_SUMMARY": str(temp / "summary"),
            "FIXTURE_LISTING": str(self.base / "listing.json"),
            "FIXTURE_JOBS": str(self.base / "jobs.json"),
        }
        context = {
            "github": {"run_id": "120", "run_attempt": str(number), "token": "none"},
            "runner": {"temp": str(temp), "arch": self.arch},
            "needs": {key: self.needs[key] for key in job.get("needs", []) if key in self.needs},
            "inputs": inputs,
            "steps": {},
            "job": {"status": end or "success"},
        }
        if name == "suites":
            self.prepare(temp, env)
        healthy, log = True, {}
        for step in job["steps"]:
            label = step.get("name", step.get("uses", ""))
            if label in FETCHING or (end and "suite-parts" not in str(step)):
                continue
            if "checkout@" in label or not wanted(step, context, healthy):
                continue
            if "uses" in step:
                self.artifact(step, context, downloaded)
                continue
            files = {key: temp / key for key in ("GITHUB_ENV", "GITHUB_PATH", "GITHUB_OUTPUT")}
            for file in files.values():
                file.write_text("")
            own = {key: render(value, context) for key, value in step.get("env", {}).items()}
            done = subprocess.run(
                ["bash", "-e", "-c", render(step["run"], context)],
                cwd=self.copy, text=True, capture_output=True, check=False, timeout=120,
                env={"PATH": path, **env, **own, **{key: str(file) for key, file in files.items()}},
            )  # fmt: skip
            log[label] = (done.returncode, done.stdout + done.stderr)
            healthy = healthy and done.returncode == 0
            context["job"]["status"] = end or ("success" if healthy else "failure")
            env |= dict(line.split("=", 1) for line in files["GITHUB_ENV"].read_text().splitlines())
            for line in files["GITHUB_PATH"].read_text().splitlines():
                path = f"{line}:{path}"
            if "id" in step:
                lines = files["GITHUB_OUTPUT"].read_text().splitlines()
                context["steps"][step["id"]] = {
                    "outcome": "success" if done.returncode == 0 else "failure",
                    "outputs": dict(line.split("=", 1) for line in lines),
                }
        outputs = {key: render(value, context) for key, value in job.get("outputs", {}).items()}
        result = end if end not in {"", "success"} else "success" if healthy else "failure"
        return {"result": result, "outputs": outputs}, log

    def called(self, number, job):
        """The reusable check, each instance of its matrix: only its steps that keep a row really run."""
        whole = yaml.safe_load((self.copy / job["uses"]).read_text(encoding="utf-8"))
        inner = whole["jobs"]["conformance"]
        outputs, ends = {}, set()
        for instance, end in self.sidecars.items():
            if end == "untouched":
                continue
            matrix = {"matrix": {"platform": instance}}
            inputs = {key: render(value, matrix) for key, value in job.get("with", {}).items()}
            ends.add(end)
            shown = f"live-sidecars ({instance})" if instance else "live-sidecars"
            self.start(number, f"{shown} / conformance", end)
            self.start(number, f"{shown} / select / platform-tests", "skipped")
            if end == "skipped":
                continue
            own, log = self.job(f"sidecars{instance}", number, inner, inputs, end=end)
            assert all(code == 0 for code, _ in log.values()), log
            given = whole[True]["workflow_call"].get("outputs", {})
            inside = {"jobs": {"conformance": own}}
            outputs = {key: render(value["value"], inside) for key, value in given.items()}
        return {"result": (ends - {"success"} or ends).pop(), "outputs": outputs}

    def start(self, number, name, end):
        """The host's entry of a job that it starts or skips in this attempt."""
        self.starts.append({
            "name": f"{self.caller}{name}", "run_attempt": number, "runner_id": number,
            "status": "completed" if end else "in_progress", "conclusion": end,
            "started_at": f"begin {number}", "completed_at": f"end {number}" if end else None,
        })  # fmt: skip

    def carry_over(self, number):
        """What the host does with a job it does not start again: the same times under the new attempt.

        Only one that was skipped gets a new begin.
        """
        last = {job["name"]: job for job in self.starts}
        for job in [job for job in last.values() if job["run_attempt"] < number]:
            new = {"started_at": f"begin {number}"} if job["conclusion"] == "skipped" else {}
            self.starts.append(job | {"run_attempt": number} | new)

    def attempt(self, number, *again, downloaded=None):
        """One attempt that starts these jobs and everything after them; (parts that ran, exit, text)."""
        jobs, started = self.jobs(), set(again)
        for name in ("live-sidecars", "required-jobs-rows", "suites"):
            if name not in jobs or not (started & {name, *jobs[name].get("needs", [])}):
                continue
            started.add(name)
            if "uses" in jobs[name]:
                self.needs[name] = self.called(number, jobs[name])
            else:
                self.needs[name], self.log = self.job(
                    name, number, jobs[name], {"version": "9.9.9"}
                )
                self.start(number, name, self.needs[name]["result"])
        self.carry_over(number)
        return (self.ran(number), *self.join(number, downloaded))

    def join(self, number, downloaded=None):
        names = sorted(path.name for path in self.store.iterdir())
        page = {
            "total_count": len(names),
            "artifacts": [{"name": n, "expired": False} for n in names],
        }
        (self.base / "listing.json").write_text(json.dumps([page]))
        own = {"name": f"{self.caller}{JOIN}", "run_attempt": number, "status": "in_progress"}
        own |= {"conclusion": None, "started_at": "now", "completed_at": None, "runner_id": 0}
        jobs = [*self.starts, own]
        count = len(jobs) + (downloaded == "cut-jobs")
        (self.base / "jobs.json").write_text(json.dumps([{"total_count": count, "jobs": jobs}]))
        if downloaded == "no-jobs":
            (self.base / "jobs.json").unlink()
        if downloaded in {"cut-jobs", "no-jobs"}:
            downloaded = None
        if downloaded == "no-answer":
            (self.base / "listing.json").unlink()
            downloaded = None
        elif downloaded == "cut-listing":
            page["total_count"] += 1
            (self.base / "listing.json").write_text(json.dumps([page]))
            downloaded = None
        _, log = self.job(
            JOIN, number, self.jobs()[JOIN], {"version": "9.9.9"}, downloaded=downloaded
        )
        code = max(code for code, _ in log.values())
        return code, "\n".join(text for _, text in log.values())

    def rows(self, number):
        path = self.store / f"suite-parts-{number}/rows.jsonl"
        return list(map(json.loads, path.read_text().splitlines())) if path.exists() else []

    def ran(self, number):
        return {row["part"] for row in self.rows(number)}


def edit_rows(folder, part, **changes):
    """Other values in the row of one part, in every file below the folder that has one."""
    for path in folder.rglob("rows.jsonl"):
        rows = list(map(json.loads, path.read_text().splitlines()))
        for row in rows:
            if row["part"] == part:
                row.update(changes)
        path.write_text("".join(json.dumps(row) + "\n" for row in rows))


def receipt(code, text):
    assert code == 0, text
    return {
        row["part"]: row["attempt"]
        for row in json.JSONDecoder().raw_decode(text[text.index("[\n") :])[0]
    }


@pytest.fixture(scope="module")
def first_run(tmp_path_factory):
    """Attempt 1: `bad` and one Admin entry are red."""
    host = Host(tmp_path_factory.mktemp("first"))
    ran, code, text = host.attempt(1, "live-sidecars", "suites")
    host.seen = ran, code, text, host.log
    return host


@pytest.fixture(scope="module")
def second_run(first_run, tmp_path_factory):
    """Attempt 2 of the failed jobs: everything is green."""
    host = first_run.clone(tmp_path_factory.mktemp("second") / "run")
    host.seen = host.attempt(2, "suites")
    return host


@pytest.fixture
def first(first_run, tmp_path):
    return first_run.clone(tmp_path / "run")


@pytest.fixture
def second(second_run, tmp_path):
    return second_run.clone(tmp_path / "run")


# --- the normal course ----------------------------------------------------------------------------


def test_the_first_attempt_runs_everything_and_each_red_step_is_red(first_run):
    ran, code, text, log = first_run.seen
    assert ran == MACHINE_PARTS
    exits = {name: done[0] for name, done in log.items()}
    assert exits["Env-gated suites, switched on"] == 1, log
    assert exits["Check packaged Admin entry on the disposable primaries"] == 1
    assert exits["Ask in the candidate's web page on the real engine"] == 0
    assert code == 1
    assert "bad: red in attempt 1" in text and "admin:cli: red in attempt 1" in text, text


def test_a_rerun_starts_only_what_is_red_or_cannot_be_compared_and_the_join_is_green(second_run):
    ran, code, text = second_run.seen
    assert ran == {"bad", "admin:cli"} | NEVER_REUSED
    sources = receipt(code, text)
    assert sources == {part: 2 if part in ran else 1 for part in MACHINE_PARTS | {SIDECARS}}


def test_another_candidate_runs_every_part_again(first):
    first.build("another candidate")
    ran, code, text = first.attempt(2, "suites")
    assert ran == MACHINE_PARTS
    assert receipt(code, text)["good"] == 2


def test_a_rerun_of_the_other_check_alone_keeps_the_machine_s_greens(second):
    _, code, text = second.attempt(3, "live-sidecars")
    sources = receipt(code, text)
    assert sources[SIDECARS] == 3 and sources["bad"] == 2 and sources["good"] == 1


# --- refusal 1: the attempt a row is from ---------------------------------------------------------


@pytest.mark.parametrize("current", [2, 3])
def test_a_row_of_an_attempt_that_has_not_been_stops_the_join(second, current):
    def later(folder):
        edit_rows(folder, "good", attempt=9)

    code, text = second.join(current, later)
    assert code == 1 and "attempt 9" in text, text


def test_an_artifact_of_an_attempt_that_has_not_been_stops_the_join(second):
    edit_rows(second.store / "suite-parts-2", "bad", attempt=9)
    (second.store / "suite-parts-2").rename(second.store / "suite-parts-9")
    code, text = second.join(2)
    assert code == 1 and "attempt 9" in text, text


def test_a_row_that_names_another_attempt_than_its_artifact_does_not_count(second):
    code, text = second.join(2, lambda folder: edit_rows(folder, "good", attempt=2))
    assert code == 1 and "good: " in text, text


def test_a_part_whose_row_names_another_attempt_than_its_artifact_runs_again(first):
    edit_rows(first.store, "good", attempt=2)
    ran, _, _ = first.attempt(2, "suites")
    assert "good" in ran


def test_an_older_success_of_another_job_keeps_its_attempt(first):
    again = [name for name in first.jobs() if name != "live-sidecars"]
    _, code, text = first.attempt(2, *again)
    assert receipt(code, text)[SIDECARS] == 1


def test_each_matrix_instance_writes_its_own_row(tmp_path):
    host = Host(tmp_path / "run")

    def matrix(jobs):
        jobs["live-sidecars"]["strategy"] = {"matrix": {"platform": ["alpha", "beta"]}}
        jobs["live-sidecars"]["with"] = {"part": "live-sidecars[platform=${{ matrix.platform }}]"}

    host.change(matrix)
    host.sidecars = {"alpha": "success", "beta": "failure"}
    _, code, text = host.attempt(1, "live-sidecars", "suites")
    assert code == 1
    assert "job:live-sidecars[platform=beta]: red" in text, text
    assert "job:live-sidecars[platform=alpha]: " not in text, text


@pytest.mark.parametrize("end", ["failure", "cancelled", "skipped"])
def test_a_job_that_did_not_succeed_is_no_green_and_its_own_row_says_so(second, end):
    second.sidecars = {"": end}
    _, code, text = second.attempt(3, "live-sidecars")
    assert code == 1 and f"live-sidecars ended {end}" in text, text
    rows = second.store / "suite-parts-3-live-sidecars/rows.jsonl"
    if end == "skipped":
        assert not rows.exists()
    else:
        (row,) = map(json.loads, rows.read_text().splitlines())
        assert (row["part"], row["attempt"], row["result"]) == (SIDECARS, 3, "red")


def test_the_join_refuses_when_the_machine_s_job_is_red_for_another_reason(second):
    second.needs["suites"]["result"] = "failure"
    code, text = second.join(2)
    assert code == 1 and "suites ended failure" in text, text


def test_a_job_that_stops_between_its_two_writes_leaves_a_red_row_and_no_second_begin(tmp_path):
    host = Host(tmp_path / "run")
    folder = tmp_path / "rows"
    folder.mkdir()
    (folder / "list.json").write_text(host.listed().stdout)

    def program(*words):
        return subprocess.run(
            [sys.executable, "scripts/suite_parts.py", *map(str, words)],
            cwd=host.copy, text=True, capture_output=True, check=False, timeout=60,
        )  # fmt: skip

    key = ("--manifest", folder / "list.json", "--run", "120", "--commit", "a" * 40)
    (folder / "key.json").write_text(program("key", *key, "--attempt", "1").stdout)
    assert program("record", "--folder", folder, SIDECARS, "begin").returncode == 0
    # stopped here; what an unfinished write leaves beside the rows is not read
    (folder / "rows.jsonl.partial").write_text('{"run": "1')
    again = program("record", "--folder", folder, SIDECARS, "begin")
    assert again.returncode == 1 and "duplicate" in again.stderr
    (row,) = map(json.loads, (folder / "rows.jsonl").read_text().splitlines())
    assert (row["result"], row["cause"]) == ("red", "stopped before its end")


def test_the_row_of_a_job_in_the_machine_s_artifact_stops_the_join(second):
    def misplaced(folder):
        rows = folder / "suite-parts-2/rows.jsonl"
        row = json.loads(rows.read_text().splitlines()[0]) | {"part": SIDECARS, "archives": {}}
        rows.write_text(rows.read_text() + json.dumps(row) + "\n")

    code, text = second.join(2, misplaced)
    assert code == 1 and "rows of another job's parts: job:live-sidecars" in text, text


# --- which run of a part counts, before any row is read -------------------------------------------

INSTANCES = ("job:live-sidecars[platform=alpha]", "job:live-sidecars[platform=beta]")
# One part of every kind; each of them started again in attempt 2.
KINDS = {
    "called job": SIDECARS,
    "matrix instance": INSTANCES[0],
    "suite": "bad",
    "Admin entry": "admin:cli",
    "page": "web-candidate",
}


def kinds_of(host):
    """The kinds of the parts a checkout declares: the program's own groups, a matrix told apart."""
    parts = json.loads(host.listed().stdout)["parts"]
    (host.base / "pending.json").write_text(json.dumps(parts))
    done = subprocess.run(
        [sys.executable, "scripts/suite_parts.py", "outputs", "--pending", host.base / "pending.json"],
        cwd=host.copy, text=True, capture_output=True, check=True, timeout=60,
    )  # fmt: skip
    groups = dict(line.split("=", 1) for line in done.stdout.splitlines())
    return {
        (group, "[" in part) for group, names in groups.items() for part in names.split() if names != "none"
    }  # fmt: skip


def folder_of(part, attempt):
    return f"suite-parts-{attempt}" + (f"-{part[4:]}" if part.startswith("job:") else "")


def change_rows(path, change):
    """Another list of rows in one file."""
    rows = change(list(map(json.loads, path.read_text().splitlines())))
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


@pytest.fixture(scope="module")
def started_again(first_run, tmp_path_factory):
    """Both jobs started again in attempt 2, all green: with one called check, and with a matrix of it."""
    base = tmp_path_factory.mktemp("again")
    plain = first_run.clone(base / "plain")
    matrix = Host(base / "matrix")

    def two(jobs):
        jobs["live-sidecars"]["strategy"] = {"matrix": {"platform": ["alpha", "beta"]}}
        jobs["live-sidecars"]["with"] = {"part": "live-sidecars[platform=${{ matrix.platform }}]"}

    matrix.change(two)
    matrix.sidecars = {"alpha": "success", "beta": "success"}
    matrix.attempt(1, "live-sidecars", "suites")
    for host in (plain, matrix):
        edit_rows(host.store, "web-candidate", result="red", cause="failed")  # so it starts again
        _, code, text = host.attempt(2, "live-sidecars", "suites")
        receipt(code, text)
    return {"plain": plain, "matrix": matrix}


def host_with(started_again, part, base):
    return started_again["matrix" if "[" in part else "plain"].clone(base)


def test_every_kind_of_part_is_in_the_table(started_again):
    """A group of parts that the program starts in a new way is red here until KINDS has a part of it."""
    table = {
        ("jobs", False): "called job",
        ("jobs", True): "matrix instance",
        ("suites", False): "suite",
        ("admin", False): "Admin entry",
        ("explicit", False): "page",
    }
    assert set(table.values()) == set(KINDS)
    assert set().union(*map(kinds_of, started_again.values())) == set(table)


FAULTS = {
    "empty": lambda path, part: path.write_text(""),
    "torn": lambda path, part: path.write_text(path.read_text()[:-20]),
    "without the row": lambda path, part: change_rows(
        path, lambda rows: [row for row in rows if row["part"] != part]
    ),
    "of another run": lambda path, part: edit_rows(path.parent, part, run="121"),
    "absent": lambda path, part: shutil.rmtree(path.parent),
    "two that differ": lambda path, part: change_rows(
        path,
        lambda rows: (
            rows
            + [row | {"result": "red", "cause": "failed"} for row in rows if row["part"] == part]
        ),
    ),
}


@pytest.mark.parametrize("fault", FAULTS)
@pytest.mark.parametrize("kind", KINDS)
def test_an_older_green_never_stands_in_for_the_run_that_counts(
    started_again, tmp_path, kind, fault
):
    part = KINDS[kind]
    host = host_with(started_again, part, tmp_path / "run")
    newest = host.store / folder_of(part, 2) / "rows.jsonl"
    (green,) = (row for row in map(json.loads, newest.open()) if row["part"] == part)
    # the older attempt was green too, over the same files
    change_rows(
        host.store / folder_of(part, 1) / "rows.jsonl",
        lambda rows: [green | {"attempt": 1} if row["part"] == part else row for row in rows],
    )
    assert receipt(*host.join(2))[part] == 2
    FAULTS[fault](newest, part)
    code, text = host.join(2)
    said = "{}: missing in attempt 2"
    if fault == "two that differ":
        said = "duplicate rows of {} in attempt 2"
    assert code == 1 and said.format(part) in text, text


def test_an_instance_that_did_not_start_again_keeps_its_green(started_again, tmp_path):
    host = host_with(started_again, INSTANCES[0], tmp_path / "run")
    host.sidecars = {"alpha": "success", "beta": "untouched"}
    _, code, text = host.attempt(3, "live-sidecars")
    sources = receipt(code, text)
    assert [sources[part] for part in INSTANCES] == [3, 2]


def test_a_job_cancelled_before_its_first_write_is_missing_in_that_attempt(second):
    second.sidecars = {"": "cancelled"}
    second.attempt(3, "live-sidecars")
    shutil.rmtree(second.store / "suite-parts-3-live-sidecars")
    code, text = second.join(3)
    assert code == 1 and f"{SIDECARS}: missing in attempt 3" in text, text


@pytest.mark.parametrize(
    "name,part", [("live-sidecars / conformance", SIDECARS), ("suites", "bad")]
)
def test_a_job_whose_end_the_host_does_not_show_is_missing(started_again, tmp_path, name, part):
    host = host_with(started_again, part, tmp_path / "run")
    (shown,) = (j for j in host.starts if (j["name"], j["run_attempt"]) == (f"suites / {name}", 2))
    shown.update(status="in_progress", conclusion=None, completed_at=None)
    code, text = host.join(2)
    assert code == 1 and f"{part}: missing in attempt 2" in text, text


def test_a_check_started_by_hand_has_names_without_a_caller(second):
    second.caller = ""
    second.starts = [job | {"name": job["name"].removeprefix("suites / ")} for job in second.starts]
    sources = receipt(*second.join(2))
    assert sources["bad"] == 2 and sources["good"] == 1 and sources[SIDECARS] == 1


def test_a_job_that_the_host_does_not_show_proves_nothing(second):
    second.starts = [job for job in second.starts if job["name"] != "suites / suites"]
    code, text = second.join(2)
    assert code == 1 and "good: missing, the host shows no start of it" in text, text


@pytest.mark.parametrize("fault", ["no-jobs", "cut-jobs"])
def test_a_list_of_jobs_that_is_not_whole_stops_the_join(second, fault):
    code, text = second.join(2, fault)
    assert code == 1, text


def test_after_a_lost_attempt_of_the_machine_every_part_runs_again(second):
    """Nobody knows what attempt 2 started, so nothing before it is kept, and the join agrees."""
    shutil.rmtree(second.store / "suite-parts-2")
    code, text = second.join(2)
    assert code == 1 and "good: missing in attempt 2" in text, text
    ran, code, text = second.attempt(3, "suites")
    assert ran == MACHINE_PARTS
    assert receipt(code, text)["good"] == 3


def rename_chosen(path, name, new):
    """Another name for one part in a selection, whatever else the file says."""
    value = json.loads(path.read_text())
    parts = value["parts"] if isinstance(value, dict) else value
    parts[parts.index(name)] = new
    path.write_text(json.dumps(value))


def page_lost(host):
    """Attempt 3 selected the page and its row is gone; attempt 1 has a green of the same files."""
    page = "web-candidate"
    edit_rows(host.store, page, result="red", cause="failed")  # so attempt 3 selects it
    host.attempt(3, "suites")
    rows = host.store / "suite-parts-3" / "rows.jsonl"
    (fresh,) = (row for row in map(json.loads, rows.open()) if row["part"] == page)
    change_rows(
        host.store / "suite-parts-1" / "rows.jsonl",
        lambda old: [fresh | {"attempt": 1} if row["part"] == page else row for row in old],
    )
    change_rows(rows, lambda new: [row for row in new if row["part"] != page])
    code, text = host.join(3)
    assert code == 1 and f"{page}: missing in attempt 3" in text, text
    return rows.parent / "pending.json"


def test_an_older_job_in_the_place_of_the_newest_stops_the_join(second):
    """The host's list is as long as it says, and holds attempt 2 twice and attempt 3 not at all."""
    second.attempt(3, "live-sidecars")
    (second.store / folder_of(SIDECARS, 3) / "rows.jsonl").write_text("")

    def repeat(_):
        path = second.base / "jobs.json"
        pages = json.loads(path.read_text())
        rows, name = pages[0]["jobs"], "suites / live-sidecars / conformance"
        at = {job["run_attempt"]: n for n, job in enumerate(rows) if job["name"] == name}
        if 3 in at:
            rows[at[3]] = dict(rows[at[2]])
            path.write_text(json.dumps(pages))

    code, text = second.join(3, repeat)
    assert code == 1 and "jobs holds an entry twice" in text, text


def test_an_unknown_name_in_a_selection_does_not_free_the_part_it_replaced(second):
    rename_chosen(page_lost(second), "web-candidate", "unknown-part")
    code, text = second.join(3)
    assert code == 1 and "web-candidate: missing in attempt 3" in text, text


def job_entry(host, name, attempt):
    """The host's entry of one job in one attempt."""
    (found,) = (j for j in host.starts if (j["name"], j["run_attempt"]) == (name, attempt))
    return found


def test_a_job_that_says_a_later_attempt_than_the_host_shows_stops_the_join(second):
    second.attempt(3, "live-sidecars")
    (second.store / folder_of(SIDECARS, 3) / "rows.jsonl").write_text("")
    second.starts.remove(job_entry(second, "suites / live-sidecars / conformance", 3))
    code, text = second.join(3)
    assert code == 1 and "live-sidecars ran in attempt 3, the host shows attempt 1" in text, text


def test_a_matrix_that_says_an_attempt_the_host_does_not_show_stops_the_join(
    started_again, tmp_path
):
    host = host_with(started_again, INSTANCES[0], tmp_path / "run")
    host.sidecars = {"alpha": "success", "beta": "success"}
    host.attempt(3, "live-sidecars")
    for part, name in zip(INSTANCES, ("alpha", "beta"), strict=True):
        (host.store / folder_of(part, 3) / "rows.jsonl").write_text("")
        host.starts.remove(job_entry(host, f"suites / live-sidecars ({name}) / conformance", 3))
    code, text = host.join(3)
    assert code == 1 and "live-sidecars ran in attempt 3, the host shows attempt 2" in text, text


@pytest.mark.parametrize("kind", ["called job", "matrix instance", "suite"])
def test_an_artifact_of_a_later_attempt_than_the_host_shows_stops_the_join(
    started_again, tmp_path, kind
):
    """`needs` names an attempt that the host shows; only the artifact says that there was a later one."""
    part = KINDS[kind]
    host = host_with(started_again, part, tmp_path / "run")
    if kind == "matrix instance":  # the other instance did start again, so `needs` may say 3
        host.sidecars = {"alpha": "untouched", "beta": "success"}
        _, code, text = host.attempt(3, "live-sidecars")
        assert receipt(code, text)[part] == 2
    late = host.store / folder_of(part, 3)
    shutil.copytree(host.store / folder_of(part, 2), late)
    (late / "rows.jsonl").write_text("")
    code, text = host.join(3)
    assert code == 1 and "has an artifact of attempt 3, the host shows attempt 2" in text, text


@pytest.mark.parametrize("fault", ["whole", "another end", "same id"])
def test_a_job_that_is_twice_in_the_list_stops_the_join(second, fault):
    """As many entries as the host says, and one of them stands where another should."""
    shown = job_entry(second, "suites / suites", 2)
    if fault == "same id":
        shown["id"] = job_entry(second, "suites / suites", 1)["id"] = 7
    else:
        second.starts.append(shown | ({"completed_at": "later"} if fault == "another end" else {}))
    code, text = second.join(2)
    assert code == 1 and "twice" in text, text


def other_artifacts(host, *more):
    """Two artifacts of another name in the host's list; each entry of `more` changes one of them."""

    def change(_):
        path = host.base / "listing.json"
        (page,) = json.loads(path.read_text())
        entry = {"name": "another-artifact", "expired": False}
        page["artifacts"] += [entry | changes for changes in more]
        page["total_count"] = len(page["artifacts"])
        path.write_text(json.dumps([page]))

    return change


@pytest.mark.parametrize("fault", ["whole", "same id"])
def test_an_artifact_that_is_twice_in_the_list_stops_the_join(second, fault):
    """Another artifact may have its name in two attempts; it never has the same id."""
    code, text = second.join(2, other_artifacts(second, {"id": 7}, {"id": 8}))
    assert receipt(code, text)["good"] == 1
    other = {"id": 7} | ({"expired": True} if fault == "same id" else {})
    code, text = second.join(2, other_artifacts(second, {"id": 7}, other))
    assert code == 1 and "twice" in text, text


def test_an_artifact_of_an_attempt_that_the_host_leaves_out_stops_the_join(second):
    """Attempt 2 set out to run the part and wrote no row of it; the host's list has attempts 1 and 3."""
    _, code, text = second.attempt(3, "suites")
    assert receipt(code, text)["good"] == 1
    path, value = selection_of(second, 2)
    (value["parts"] if isinstance(value, dict) else value).append("good")
    path.write_text(json.dumps(value))
    second.starts.remove(job_entry(second, "suites / suites", 2))
    code, text = second.join(3)
    assert code == 1 and "has an artifact of attempt 2, the host shows attempt 3" in text, text


def selection_of(host, attempt):
    path = host.store / f"suite-parts-{attempt}" / "pending.json"
    return path, json.loads(path.read_text())


def test_a_selection_says_which_run_it_is_of(second):
    """The step of the workflow writes it, and the join takes what it leaves out from attempt 1."""
    _, value = selection_of(second, 2)
    assert {key: value[key] for key in ("run", "commit", "attempt")} == {
        "run": "120",
        "commit": "a" * 40,
        "attempt": 2,
    }
    assert value["manifest_digest"] == second.rows(2)[0]["manifest_digest"]
    assert set(value["parts"]) == second.ran(2)
    assert receipt(*second.join(2))["good"] == 1


NAMES = {
    "a name twice": lambda parts: [*parts, parts[0]],
    "an unknown name more": lambda parts: [*parts, "unknown-part"],
}
FIELDS = {
    "only the names": lambda value: value["parts"],
    "a name that is no text": lambda value: value | {"parts": [*value["parts"], 7]},
    "another run": lambda value: value | {"run": "121"},
    "another commit": lambda value: value | {"commit": "b" * 40},
    "another manifest": lambda value: value | {"manifest_digest": "0" * 64},
    "another attempt": lambda value: value | {"attempt": 1},
    "an attempt that is no whole number": lambda value: value | {"attempt": 2.0},
    **{
        f"without {key}": lambda value, key=key: {k: value[k] for k in value if k != key}
        for key in ("run", "commit", "manifest_digest", "attempt", "parts")
    },
}


def names_every_part(host):
    """The join wants a row of every part in attempt 2, and attempt 3 runs all that have none there."""
    code, text = host.join(2)
    assert code == 1 and "good: missing in attempt 2" in text, text
    ran, code, text = host.attempt(3, "suites")
    assert ran == MACHINE_PARTS - {"bad", "admin:cli"}  # the two that attempt 2 ran
    assert receipt(code, text)["good"] == 3


@pytest.mark.parametrize("fault", NAMES)
def test_a_selection_with_a_wrong_name_names_every_part(second, fault):
    path, value = selection_of(second, 2)
    if isinstance(value, dict):
        value["parts"] = NAMES[fault](value["parts"])
    else:
        value = NAMES[fault](value)
    path.write_text(json.dumps(value))
    names_every_part(second)


@pytest.mark.parametrize("fault", FIELDS)
def test_a_selection_of_something_else_names_every_part(second, fault):
    path, value = selection_of(second, 2)
    assert isinstance(value, dict), "the selection does not say which run it is of"
    path.write_text(json.dumps(FIELDS[fault](value)))
    names_every_part(second)


# --- refusal 2: the sums at the join, and the whole of the rows -----------------------------------


def test_the_join_refuses_when_the_archives_are_no_longer_the_tested_ones(second):
    second.build("changed after the parts ran")
    code, text = second.join(2)
    assert code == 1 and "good: unproven" in text, text


def test_a_tool_that_changed_after_its_part_is_no_proof(first):
    first.flags = ["late-change"]
    first.inputs["netbird"] = "2"
    ran, code, text = first.attempt(2, "suites")
    assert "reach" in ran
    assert code == 1 and "reach: unproven" in text, text


@pytest.mark.parametrize(
    "name,parts",
    [
        ("browser", {"browser"} | ADMIN),
        ("package", {"browser"} | ADMIN),
        ("venv", MACHINE_PARTS),
        ("terminal", SUITES),
    ],
)
def test_a_part_runs_again_when_a_tool_it_uses_is_another_one(first, name, parts):
    first.inputs[name] = "2"
    ran, code, text = first.attempt(2, "suites")
    assert ran == parts | {"bad", "admin:cli"} | NEVER_REUSED
    assert receipt(code, text)["browser"] == (2 if "browser" in parts else 1)


def test_another_program_on_the_path_than_the_one_that_ships_is_never_green(first):
    first.flags = ["other-program"]
    ran, code, text = first.attempt(2, "suites")
    assert ran == MACHINE_PARTS
    assert code == 1 and "good: unproven" in text, text


@pytest.mark.skipif(os.geteuid() == 0, reason="root reads every folder")
def test_a_folder_of_rows_that_cannot_be_read_stops_the_join(second):
    newer = second.store / "suite-parts-3"
    shutil.copytree(second.store / "suite-parts-2", newer)
    for part in second.ran(3):
        edit_rows(newer, part, attempt=3, result="red", cause="failed")
    closed = []

    def close(folder):
        closed.append(folder / newer.name)
        closed[0].chmod(0)

    try:
        code, text = second.join(3, close)
    finally:
        closed[0].chmod(0o700)
    assert code == 1, text


@pytest.mark.parametrize("fault", ["cut-download", "no-answer", "cut-listing"])
def test_a_cut_listing_or_download_stops_the_join(second, fault):
    shutil.copytree(second.store / "suite-parts-2", second.store / "suite-parts-3")
    edit_rows(second.store / "suite-parts-3", "bad", attempt=3, result="red", cause="failed")
    for part in second.ran(3) - {"bad"}:
        edit_rows(second.store / "suite-parts-3", part, attempt=3)
    # the newer red is on the host, and did not arrive
    cut = lambda folder: shutil.rmtree(folder / "suite-parts-3")  # noqa: E731
    if fault != "cut-download":
        shutil.rmtree(second.store / "suite-parts-3")
    code, text = second.join(3, cut if fault == "cut-download" else fault)
    assert code == 1, text


def test_an_attempt_of_the_machine_without_its_rows_stops_the_join(second):
    second.attempt(3, "suites")
    shutil.rmtree(second.store / "suite-parts-3")
    code, text = second.join(3)
    assert code == 1 and "attempt 3" in text, text


def test_a_torn_old_file_does_not_block_a_later_green_and_never_counts(first):
    path = first.store / "suite-parts-1/rows.jsonl"
    path.write_text(path.read_text()[:-20])
    ran, code, text = first.attempt(2, "suites")
    assert ran == MACHINE_PARTS
    sources = receipt(code, text)
    assert sources == dict.fromkeys(MACHINE_PARTS, 2) | {SIDECARS: 1}


def test_a_torn_newest_file_is_no_green_though_the_older_ones_are(second):
    def tear(folder):
        path = folder / "suite-parts-2/rows.jsonl"
        path.write_text(path.read_text()[:-20])

    code, text = second.join(2, tear)
    assert code == 1 and "good: missing" in text, text


# --- refusal 3: nothing is left out ---------------------------------------------------------------


def step_of(jobs, job, words):
    return next(step for step in jobs[job]["steps"] if words in str(step))


def insert(jobs, job, place, step):
    jobs[job]["steps"].insert(place, step)


CHANGES = {
    "a step before the machine is ready": (
        "A new check",
        lambda jobs: insert(jobs, "suites", 1, {"name": "A new check", "run": "./check"}),
    ),
    "a step after it": (
        "A new check",
        lambda jobs: insert(jobs, "suites", 99, {"name": "A new check", "run": "true"}),
    ),
    "an action before it": (
        "example/check",
        lambda jobs: insert(jobs, "suites", 1, {"uses": "example/check@v1"}),
    ),
    "a command in a step that prepares": (
        "Codex submodule",
        lambda jobs: step_of(jobs, "suites", "git submodule").update(
            run="git submodule update --init --depth 1 codex\n./check"
        ),
    ),
    "a command in the page step": (
        "Ask in the candidate's web page",
        lambda jobs: step_of(jobs, "suites", "--only web-candidate").update(
            run="./check\n" + step_of(jobs, "suites", "--only web-candidate")["run"]
        ),
    ),
    "an end before the default suites": (
        "Env-gated suites",
        lambda jobs: step_of(jobs, "suites", '--only "$').update(
            run="exit 0\n" + step_of(jobs, "suites", '--only "$')["run"]
        ),
    ),
    "a step that may fail": (
        "Env-gated suites",
        lambda jobs: step_of(jobs, "suites", '--only "$').update({"continue-on-error": True}),
    ),
    "a check in the job of the join": (
        "A new check",
        lambda jobs: insert(
            jobs, JOIN, 1, {"name": "A new check", "run": f"{PROGRAM} list && ./check"}
        ),
    ),
    "a check in the gate": (
        "A new check",
        lambda jobs: insert(jobs, "required-suites", 1, {"name": "A new check", "run": "./check"}),
    ),
    "a job": (
        "new-job",
        lambda jobs: jobs.update({"new-job": {"runs-on": "x", "steps": [{"run": "true"}]}}),
    ),
    "a suite nobody declares": (
        "no-such-suite",
        lambda jobs: step_of(jobs, "suites", "--only web-candidate").update(
            run="python3 scripts/release_check_suites.py --only no-such-suite"
        ),
    ),
    "a matrix that cannot be read": (
        "live-sidecars",
        lambda jobs: jobs["live-sidecars"].update(strategy={"matrix": "${{ fromJSON(vars.X) }}"}),
    ),
    "a part started twice": (
        "duplicate part",
        lambda jobs: insert(jobs, "suites", 99, dict(step_of(jobs, "suites", "--only web-candidate"))),
    ),
}  # fmt: skip


@pytest.mark.parametrize("change", CHANGES)
def test_what_is_neither_a_part_nor_a_known_preparation_stops_the_list_by_name(tmp_path, change):
    host = Host(tmp_path / "run")
    assert host.listed().returncode == 0
    named, edit = CHANGES[change]
    host.change(edit)
    done = host.listed()
    assert done.returncode == 1 and not done.stdout and named in done.stderr, done


def test_the_called_check_keeps_rows_only_for_a_caller_that_names_its_part():
    """The dry run calls the same check once more in the same run: two artifacts of one name would fail."""
    called = yaml.safe_load((ROOT / WORKFLOWS / "search-service-conformance.yml").read_text())
    steps = [s for s in called["jobs"]["conformance"]["steps"] if "suite-parts" in str(s)]
    assert steps and all("inputs.part != ''" in step["if"] for step in steps)
    callers = []
    for path in (ROOT / WORKFLOWS).glob("*.y*ml"):
        for name, job in yaml.safe_load(path.read_text())["jobs"].items():
            if job.get("uses", "").endswith("/search-service-conformance.yml") and job.get(
                "with", {}
            ).get("part"):
                callers.append((path.name, name, job["with"]["part"]))
    assert callers == [(CHECK.name, "live-sidecars", "live-sidecars")]
