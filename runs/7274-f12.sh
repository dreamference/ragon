#!/usr/bin/env bash
# est_minutes=2
# The parts of the release check and their join (piece F12): offline, on a checkout with the test packages.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
tmp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$tmp"' EXIT
if "${PYTHON:-python3}" -m pytest -q --basetemp "$tmp/pytest" \
    tests/test_suite_parts.py tests/test_release_check_steps.py &&
    "${PYTHON:-python3}" - "$tmp" <<'PY'
# The workflow's own shell, two attempts of one run, on a copy of this checkout: the machine script and the
# suites are stand-ins, the programs and the steps are the real ones.
import json, os, re, shutil, subprocess, sys
from pathlib import Path

import yaml

work = Path(sys.argv[1])
copy = work / "copy"
runner = Path("scripts/release_check_suites.py")
workflow = Path(".github/workflows/release-check-suites.yml")
for name in (runner, workflow, Path("scripts/suite_parts.py")):
    (copy / name).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(name, copy / name)
source = (copy / runner).read_text()
start = source.index("SUITES: tuple[Suite, ...] = (")
suites = """SUITES: tuple[Suite, ...] = (
    Suite("good", ("tests/test_good.py",)),
    Suite("bad", ("tests/test_bad.py",)),
    Suite("makes-its-own", ("tests/test_good.py",), makes=("made.tar",)),
    Suite("web-candidate", ("tests/test_web_ask_browser_gated.py",), explicit_only=True),
)"""
(copy / runner).write_text(source[:start] + suites + source[source.index("\n\n\nFILE_SWITCHES") :])
(copy / "tests").mkdir()
(copy / "pytest.ini").write_text("[pytest]\n")
(copy / "tests/test_good.py").write_text("def test_a():\n    pass\n")
(copy / "tests/test_bad.py").write_text(
    "import os\n\ndef test_a():\n    assert os.environ['GITHUB_RUN_ATTEMPT'] != '1'\n"
)
names = re.findall(r'^    "(test_\w+)",$', source, re.M)
assert len(names) == 2
(copy / "tests/test_web_ask_browser_gated.py").write_text(
    "".join(f"def {name}():\n    pass\n\n" for name in names)
)
machine = copy / ".github/scripts/release_check_machine.sh"
machine.parent.mkdir()
machine.write_text('[[ "$2:$GITHUB_RUN_ATTEMPT" != cli:1 ]] || exit 10\n')
jobs = yaml.safe_load(workflow.read_text())["jobs"]
store = work / "artifacts"


def shell(job, name, env, values):
    """One step as the host runs it; its expressions come from `values`."""
    (step,) = [step for step in jobs[job]["steps"] if step.get("name") == name]
    own = {
        key: re.sub(r"\$\{\{ (.*?) \}\}", lambda found: values.get(found[1], ""), str(value))
        for key, value in step.get("env", {}).items()
    }
    done = subprocess.run(
        ["bash", "-e", "-c", step["run"]], cwd=copy, env={**env, **own}, text=True, capture_output=True
    )
    return done.returncode, done.stdout + done.stderr


def pairs(path):
    return dict(line.split("=", 1) for line in path.read_text().splitlines())


def attempt(number, sidecars, programs=b"candidate"):
    """One attempt; which parts ran, the exits of the three check steps, and the join."""
    temp = work / f"temp-{number}"
    (temp / "candidate").mkdir(parents=True)
    (temp / "app").mkdir()
    (temp / "candidate/ragon").write_bytes(programs)
    (temp / "app/Ragon").write_bytes(b"app")
    if store.exists():
        shutil.copytree(store, temp / "suite-parts-earlier")
    env = {
        "PATH": f"{Path(sys.executable).parent}:{os.environ['PATH']}",
        "HOME": str(temp),
        "RUNNER_TEMP": str(temp),
        "RAGON_E2E_RAGON": str(temp / "candidate/ragon"),
        "RAGON_GATE_APP": str(temp / "app/Ragon"),
        "GITHUB_RUN_ID": "120",
        "GITHUB_SHA": "a" * 40,
        "GITHUB_RUN_ATTEMPT": str(number),
        "GITHUB_OUTPUT": str(temp / "output"),
        "GITHUB_ENV": str(temp / "env"),
    }
    code, text = shell("suites", "The parts that still have to run", env, {})
    assert code == 0, text
    values = {f"steps.parts.outputs.{k}": v for k, v in pairs(temp / "output").items()}
    values["inputs.version"] = "9.9.9"
    env |= pairs(temp / "env")
    exits = []
    for name in (
        "Env-gated suites, switched on",
        "Check packaged Admin entry on the disposable primaries",
        "Ask in the candidate's web page on the real engine",
    ):
        exits.append(shell("suites", name, env, values)[0])
    rows = temp / "suite-parts/rows.jsonl"
    ran = {row["part"] for row in map(json.loads, rows.read_text().splitlines())}
    saved = store / f"suite-parts-{number}"
    saved.mkdir(parents=True)
    shutil.copy(rows, saved)
    shutil.copy(temp / "suite-parts/sums.json", saved)
    for job, name, folder in (
        ("required-jobs-rows", "Write the rows", f"suite-parts-{number}-jobs"),
        ("required-parts", "Join the parts of all attempts", None),
    ):
        other = work / f"other-{number}-{job}"
        other.mkdir()
        if folder is None:
            shutil.copytree(store, other / "suite-parts")
        elif sidecars is None:
            continue
        needs = {"toJSON(needs)": json.dumps({"live-sidecars": {"result": sidecars}})}
        code, text = shell(job, name, {**env, "RUNNER_TEMP": str(other)}, needs)
        if folder:
            assert code == 0, text
            shutil.copytree(other / "suite-parts", store / folder)
    return ran, exits, code, text


every = {"good", "bad", "makes-its-own", "web-candidate"}
every |= {f"admin:{name}" for name in ("restart", "cli", "company", "local")}
ran, exits, code, text = attempt(1, "success")
assert (ran, exits, code) == (every, [1, 1, 0], 1), (ran, exits, text)
assert "bad: red in attempt 1" in text and "admin:cli: red in attempt 1" in text, text
ran, exits, code, text = attempt(2, None)
assert (ran, exits, code) == ({"bad", "admin:cli", "makes-its-own"}, [0, 0, 0], 0), (ran, exits, text)
sources = {row["part"]: row["attempt"] for row in json.loads(text)}
assert sources == {part: 2 if part in ran else 1 for part in every | {"job:live-sidecars"}}
ran, exits, code, text = attempt(3, None, b"another candidate")
assert (ran, exits, code) == (every, [0, 0, 0], 0), (ran, exits, text)


def listed(change):
    """`list` on the copy with a changed workflow."""
    data = yaml.safe_load(workflow.read_text())
    change(data["jobs"])
    (copy / workflow).write_text(yaml.safe_dump(data))
    return subprocess.run(
        [sys.executable, "scripts/suite_parts.py", "list"], cwd=copy, text=True, capture_output=True
    )


def page(jobs):
    return next(s for s in jobs["suites"]["steps"] if "--only web-candidate" in s.get("run", ""))


assert listed(lambda jobs: None).returncode == 0
for named, change in {
    "A new check": lambda jobs: jobs["suites"]["steps"].append({"name": "A new check", "run": "true"}),
    "new-job": lambda jobs: jobs.update({"new-job": {"runs-on": "x", "steps": [{"run": "true"}]}}),
    "no-such-suite": lambda jobs: page(jobs).update(
        run="python3 scripts/release_check_suites.py --only no-such-suite"
    ),
    "live-sidecars": lambda jobs: jobs["live-sidecars"].update(
        strategy={"matrix": "${{ fromJSON(vars.X) }}"}
    ),
    "duplicate part": lambda jobs: jobs["suites"]["steps"].append(dict(page(jobs))),
}.items():
    done = listed(change)
    assert done.returncode == 1 and not done.stdout and named in done.stderr, (named, done)
print("two attempts through the workflow's own steps: only the pending parts ran, and the join holds")
PY
then
    result=PASS
fi
printf 'RUN-RESULT issue=7274 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
