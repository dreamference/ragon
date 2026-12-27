"""The daily Windows QA fails when its checks fail or are skipped (fake-tests audit row 52)."""

import importlib.util
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
QA = ROOT / ".github" / "workflows" / "windows-qa.yml"


def _jobs():
    return yaml.safe_load(QA.read_text())["jobs"]


def test_no_gating_step_swallows_its_failure():
    for name, job in _jobs().items():
        for step in job.get("steps", []):
            assert not step.get("continue-on-error"), (
                f"{name}: {step.get('name')} swallows failures"
            )


def test_a_skipped_desktop_e2e_fails_unless_waived_by_name():
    steps = {s.get("name"): s for s in _jobs()["desktop"]["steps"]}
    step = steps["End-to-end tests"]
    run = step["run"]
    assert "npm run e2e" in run
    assert "throw $note" in run and "E2E_SKIP_OK" in run
    # the skip path ends in a throw, not in an exit 0, unless the named waiver is set
    skip_path = run.split("$note = ", 1)[1]
    assert "exit 0" not in skip_path


def test_install_job_tests_the_checkout_install_script():
    job = _jobs()["install"]
    assert any(s.get("uses", "").startswith("actions/checkout@") for s in job["steps"])
    text = QA.read_text()
    assert "releases/latest/download/install.ps1" not in text
    assert 'Join-Path $env:GITHUB_WORKSPACE "install.ps1"' in text


def test_issue_closes_only_when_every_job_passed():
    for job in ("gate", "python", "desktop", "install", "launcher", "launcher-tests"):
        assert f"needs.{job}.result == 'success'" in QA.read_text()


def test_the_python_job_gates_on_the_suite_and_the_report_depends_on_it():
    jobs = _jobs()
    steps = {s.get("name"): s for s in jobs["python"]["steps"]}
    run = steps["Test suite"]["run"]
    assert "-m pytest tests/" in run
    assert "set -o pipefail" in run and "code=${PIPESTATUS[0]}" in run
    assert 'exit "$code"' in run
    report = next(j for j in jobs.values() if "PASSED" in str(j.get("env", {})))
    assert "python" in report["needs"]
    assert "needs.python.result == 'success'" in report["env"]["PASSED"]


def _qa_script(name: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / "qa" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _box_proofs():
    return _qa_script("box_proofs")


def _gating_parts(job: dict) -> list[str]:
    """Return the job's parts: 1/N to N/N, each once, none cancelled, waived or left out for another."""
    strategy = job["strategy"]
    # One red part must not end the others before they have counted their own failures.
    assert strategy["fail-fast"] is False
    assert list(strategy["matrix"]) == ["part"], "an include or exclude would hide or add a part"
    parts = strategy["matrix"]["part"]
    assert len(parts) > 1
    assert parts == [f"{n}/{len(parts)}" for n in range(1, len(parts) + 1)]
    # On a matrix job this one makes needs.<job>.result a success over a red part.
    assert "continue-on-error" not in job
    assert "matrix" not in str(job["if"])
    return parts


def test_every_python_test_file_is_in_exactly_one_gating_part(capsys):
    """Tracker #2781: the suite needs two hours on hosted Windows and its one step ended after 40 minutes."""
    job = _jobs()["python"]
    parts = _gating_parts(job)
    steps = {s.get("name"): s for s in job["steps"]}
    names = list(steps)
    assert names.index("Files of this part") < names.index("Test suite")
    select, suite = steps["Files of this part"], steps["Test suite"]
    assert "if" not in select and "if" not in suite
    assert job["env"]["PART"] == "${{ matrix.part }}"
    assert (
        'scripts/qa/windows_qa_parts.py "$PART" > "$RUNNER_TEMP/pytest-part.txt"' in select["run"]
    )
    assert "set -euo pipefail" in select["run"]
    assert '3< "$RUNNER_TEMP/pytest-part.txt"' in suite["run"]

    script = _qa_script("windows_qa_parts")
    on_disk = {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "tests").rglob("*.py")
        if path.name.startswith("test_") or path.name.endswith("_test.py")
    }
    assert "tests/browser_sites/test_browser_sites.py" in on_disk
    runs = []
    for part in parts:
        script.main([part])
        runs += [f"tests/{file}" for file in capsys.readouterr().out.splitlines()]
    assert sorted(runs) == sorted(on_disk)

    # Room for a slow machine: 1.8 times the measured time fits the step, and the step fits the job.
    slowest = max(script.seconds(files) for files in script.split(script.test_files(), len(parts)))
    assert slowest * 1.8 < suite["timeout-minutes"] * 60
    assert suite["timeout-minutes"] + 15 <= job["timeout-minutes"]


def test_every_desktop_e2e_file_is_in_exactly_one_gating_part():
    """Tracker #2784: 65 of 212 end-to-end tests never ran, the job ended at its limit of 45 minutes."""
    job = _jobs()["desktop"]
    parts = _gating_parts(job)
    assert job["timeout-minutes"] == 45
    steps = {s.get("name"): s for s in job["steps"]}
    e2e = steps["End-to-end tests"]
    # Playwright's own split: each file it finds is in one shard, so a new one cannot fall out.
    assert e2e["env"]["PART"] == "${{ matrix.part }}"
    assert 'cmd /c "npm run e2e -- --shard=$env:PART"' in e2e["run"]
    assert e2e["run"].count("npm run e2e") == 1
    # Without fullyParallel a shard takes whole files.
    config = (ROOT / "desktop/electron/e2e/playwright.config.ts").read_text(encoding="utf-8")
    assert "fullyParallel" not in config and "shard" not in config

    # The unit tests need no split: the part with the fewest seconds of end-to-end tests runs them.
    once = {name: step["if"] for name, step in steps.items() if "if" in step}
    assert once == dict.fromkeys(
        ("Work window frontend tests", "Main process unit tests", "Bundle tests"),
        f"${{{{ matrix.part == '{parts[-1]}' }}}}",
    )
    for name, command in (
        ("Work window frontend tests", "npm test"),
        ("Main process unit tests", "npm test"),
        ("Bundle tests", "npm run test:bundles"),
    ):
        assert command in steps[name]["run"].splitlines(), name


def test_a_new_python_test_file_is_in_exactly_one_part(tmp_path):
    script = _qa_script("windows_qa_parts")
    for name in ("test_new.py", "test_swe_bench.py", "sub/test_deep.py", "sub/late_test.py"):
        (tmp_path / name).parent.mkdir(exist_ok=True)
        (tmp_path / name).touch()
    (tmp_path / "conftest.py").touch()
    split = script.split(script.test_files(tmp_path), 3)
    assert sorted(file for part in split for file in part) == [
        "sub/late_test.py",
        "sub/test_deep.py",
        "test_new.py",
        "test_swe_bench.py",
    ]


@pytest.mark.parametrize("argv", [[], ["0/6"], ["7/6"], ["6"], [""], ["1/6", "2/6"]])
def test_a_part_that_does_not_exist_is_an_error(argv):
    with pytest.raises(SystemExit, match="usage"):
        _qa_script("windows_qa_parts").main(argv)


# A stand-in for cargo that prints what libtest prints; the exit codes are libtest's own: a name
# that matches nothing, or that is only listed as ignored, exits 0.
FAKE_CARGO = """
import sys
name = sys.argv[-1]
assert sys.argv[1:] == ["test", "--release", "-p", "ragon-launcher", "--lib", "--", "--ignored", "--exact", name]
mode = {mode!r}
counts = {{"ok": (1, 0, 0), "red": (0, 1, 0), "skipped": (0, 0, 1), "missing": (0, 0, 0)}}.get(mode)
if mode == "broken":
    sys.exit("error: could not compile")
word = {{"ok": "ok", "red": "FAILED", "skipped": "ignored, needs a box"}}.get(mode)
if word:
    print("test " + name + " ... " + word)
total = "FAILED" if mode == "red" else "ok"
print("test result: %s. %d passed; %d failed; %d ignored; 0 measured; 900 filtered out" % (total, *counts))
sys.exit(101 if mode == "red" else 0)
"""


@pytest.mark.parametrize(
    "mode, says",
    [("skipped", "skipped"), ("missing", "missing"), ("red", "red"), ("broken", "no test result")],
)
def test_a_box_proof_that_did_not_run_and_pass_is_an_error(tmp_path, capsys, mode, says):
    fake = tmp_path / "cargo.py"
    fake.write_text(FAKE_CARGO.format(mode=mode))
    proofs = _box_proofs()
    with pytest.raises(proofs.ProofFailed, match=says):
        proofs.run_named(proofs.LAN_DISCOVERY, tmp_path, (sys.executable, str(fake)))
    assert f"error: box proof {proofs.LAN_DISCOVERY}: {says}" in capsys.readouterr().out


def test_a_box_proof_that_ran_and_passed_is_accepted(tmp_path):
    fake = tmp_path / "cargo.py"
    fake.write_text(FAKE_CARGO.format(mode="ok"))
    proofs = _box_proofs()
    proofs.run_named(proofs.LAN_DISCOVERY, tmp_path, (sys.executable, str(fake)))


def test_the_box_proofs_run_on_a_throwaway_runner_and_gate_the_report():
    jobs = _jobs()
    job = jobs["box-proofs"]
    # They install and remove a real service: never the self-hosted runner, whatever the input says.
    assert job["runs-on"] == "windows-2025"
    assert [s for s in job["steps"] if s.get("run") == "python scripts/qa/box_proofs.py windows"]
    # No step may be passed over: a skipped step leaves its job green.
    assert not [s for s in job["steps"] if "if" in s]
    report = next(j for j in jobs.values() if "PASSED" in str(j.get("env", {})))
    assert "box-proofs" in report["needs"]
    assert "needs.box-proofs.result == 'success'" in report["env"]["PASSED"]


def _git_bash() -> str:
    if os.name != "nt":
        return shutil.which("bash") or "bash"
    git_bin = shutil.which("git")
    roots = [
        *([Path(git_bin).resolve().parents[1]] if git_bin else []),
        Path(os.environ.get("PROGRAMFILES", r"C:\Program Files")) / "Git",
    ]
    candidates = [
        root.joinpath(*rel)
        for root in roots
        for rel in (("bin", "bash.exe"), ("usr", "bin", "bash.exe"))
    ]
    return next((str(c) for c in candidates if c.is_file()), "bash")


def _run_suite_step(work: Path, runner_temp: Path, c_temp: Path, summary: Path, files: list[str]):
    """Run the job's own "Test suite" step in `work` for a part of these files."""
    steps = {s.get("name"): s for s in _jobs()["python"]["steps"]}
    scripts_dir = runner_temp / "qa-venv" / "Scripts"
    scripts_dir.mkdir(parents=True, exist_ok=True)
    # Windows's Python ends the lines of a redirected list with CR LF.
    (runner_temp / "pytest-part.txt").write_bytes("".join(f"{f}\r\n" for f in files).encode())
    helper = scripts_dir / "py_forward.py"
    helper.write_text(
        "import importlib.util, subprocess, sys\n"
        "argv = sys.argv[1:]\n"
        "if importlib.util.find_spec('pytest_timeout') is None and '--timeout' in argv:\n"
        "    idx = argv.index('--timeout')\n"
        "    del argv[idx : idx + 2]\n"
        f"raise SystemExit(subprocess.call([{sys.executable!r}, *argv]))\n",
        encoding="utf-8",
    )
    wrapper = scripts_dir / "python"
    wrapper.write_text(
        f'#!/bin/sh\nexec "{Path(sys.executable).as_posix()}" "{helper.as_posix()}" "$@"\n',
        encoding="utf-8",
        newline="\n",
    )
    wrapper.chmod(wrapper.stat().st_mode | stat.S_IXUSR)

    script = runner_temp / "step.sh"
    script.write_text(str(steps["Test suite"]["run"]), encoding="utf-8", newline="\n")
    env = dict(
        os.environ,
        RUNNER_TEMP=str(runner_temp),
        TMP=str(c_temp),
        TEMP=str(c_temp),
        TMPDIR=str(c_temp),
        GITHUB_STEP_SUMMARY=str(summary),
    )
    # The options GitHub gives a step with `shell: bash`.
    return subprocess.run(
        [_git_bash(), "--noprofile", "--norc", "-eo", "pipefail", script.as_posix()],
        cwd=work,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def test_the_python_job_places_temp_files_under_runner_temp_and_drops_passed_tmp_paths(
    tmp_path: Path,
) -> None:
    work = tmp_path / "work"
    (work / "tests").mkdir(parents=True)
    (work / "tests" / "test_sample.py").write_text(
        "import pathlib, tempfile\n\n"
        "def test_passed_writes_temp_and_tmp_path(tmp_path: pathlib.Path) -> None:\n"
        "    (tmp_path / 'probe.txt').write_text('payload', encoding='utf-8')\n"
        "    with tempfile.NamedTemporaryFile(delete=False) as handle:\n"
        "        temp_file = pathlib.Path(handle.name)\n"
        "    temp_file.unlink(missing_ok=True)\n"
        "    pathlib.Path('seen_tempdir.txt').write_text(str(temp_file.parent), encoding='utf-8')\n"
        "    pathlib.Path('passed_tmp_path.txt').write_text(str(tmp_path), encoding='utf-8')\n\n"
        "def test_second_passed(tmp_path: pathlib.Path) -> None:\n"
        "    assert (tmp_path / 'x').exists() is False\n",
        encoding="utf-8",
        newline="\n",
    )
    # A file of another part, which this part must not run.
    (work / "tests" / "test_other.py").write_text("raise SystemError\n", encoding="utf-8")
    c_temp = tmp_path / "c_system_temp"
    c_temp.mkdir()
    runner_temp = tmp_path / "d_runner_temp"
    summary = tmp_path / "step_summary.md"
    result = _run_suite_step(work, runner_temp, c_temp, summary, ["test_sample.py"])
    assert result.returncode == 0, result.stdout + result.stderr
    assert "2 passed" in summary.read_text(encoding="utf-8")
    assert list(c_temp.iterdir()) == []

    seen_temp = Path((work / "seen_tempdir.txt").read_text(encoding="utf-8").strip()).resolve()
    assert seen_temp.is_relative_to(runner_temp.resolve())
    passed_tmp = Path((work / "passed_tmp_path.txt").read_text(encoding="utf-8").strip())
    assert passed_tmp.resolve().is_relative_to(runner_temp.resolve())
    assert not passed_tmp.exists()


def test_a_file_that_ends_its_pytest_costs_neither_the_others_nor_the_count(tmp_path: Path) -> None:
    """On Windows a test past pytest-timeout's limit ends the whole pytest process, with no count."""
    work, runner_temp, c_temp = (tmp_path / name for name in ("work", "runner_temp", "c_temp"))
    (work / "tests").mkdir(parents=True)
    c_temp.mkdir()
    for name, text in {
        "test_a_killed.py": "import os\n\ndef test_hangs():\n    os._exit(1)\n",
        "test_b_red.py": "def test_red():\n    assert 0\n\ndef test_green():\n    pass\n",
        "test_c_empty.py": "",
        "test_c_skipped.py": "import pytest\n\npytest.skip('elsewhere', allow_module_level=True)\n",
        "test_c_warned.py": "import warnings\n\nwarnings.warn('nothing to run here')\n",
        "test_d_green.py": "def test_one():\n    pass\n\ndef test_two():\n    pass\n",
    }.items():
        (work / "tests" / name).write_text(text, encoding="utf-8")
    summary = tmp_path / "summary.md"
    files = sorted(path.name for path in (work / "tests").iterdir())
    result = _run_suite_step(work, runner_temp, c_temp, summary, files)
    assert result.returncode == 1, result.stdout + result.stderr
    total = (
        "TOTAL 3 passed, 1 failed, 0 errors, 1 skipped; 6 files, 4 red, 1 of them without a count"
    )
    for told in (result.stdout, summary.read_text(encoding="utf-8")):
        assert "UNFINISHED tests/test_a_killed.py (exit 1)" in told
        assert "FAILED tests/test_b_red.py::test_red" in told
        # A file in which nothing ran and nothing was skipped proves nothing (#2832).
        assert "RED tests/test_c_empty.py (exit 5)" in told
        # So does one whose last line counts only a warning (#3831).
        assert "RED tests/test_c_warned.py (exit 5)" in told
        assert "RED tests/test_c_skipped.py" not in told
        assert total in told
    # No part may be empty and green.
    assert _run_suite_step(work, runner_temp, c_temp, summary, []).returncode == 1


def test_the_launcher_tests_job_installs_what_the_pairing_test_starts(tmp_path: Path) -> None:
    """ragon-rs/tests/pairing_live.rs starts the accounts service, which needs argon2 (#2950)."""
    steps = _jobs()["launcher-tests"]["steps"]
    install = next(s for s in steps if s.get("name") == "Install the builder")["run"]
    assert "-r .github/ci-requirements/launcher-tests.txt" in install
    pinned = (ROOT / ".github/ci-requirements/launcher-tests.txt").read_text(encoding="utf-8")
    assert re.search(r"(?m)^argon2[-_]cffi==", pinned)
