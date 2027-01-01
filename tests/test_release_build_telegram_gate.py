"""No release without a messenger result: what `scripts/messenger_release_gate.py` accepts (tracker #6868).

The receipts are the live runner's own (`scripts/messenger_live/run.py`), over halves that record
made-up results; the gate runs as the release would run it.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest
import yaml
from test_messenger_live import _load_suite_run

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "messenger_live"))
from mlive import bridge, gate, report, signal_device  # noqa: E402

GATE = ROOT / "scripts" / "messenger_release_gate.py"
COMMIT = "a" * 40
HOUR = 3600


def _half(messenger: str, status: str, check: str = "rich answer"):
    return lambda run, *args: run.add(report.Result(messenger, check, "bridge", status))


@pytest.fixture
def receipt(tmp_path, monkeypatch):
    """`receipt(telegram, signal, *options)`: the runner's receipt for the build at COMMIT."""
    live = _load_suite_run()
    for name in ("telegram", "signal", "cache"):
        monkeypatch.setattr(live.paths, f"{name}_dir", lambda name=name: tmp_path / name)
    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(signal_device, "other_daemon", lambda *args: None, raising=False)
    monkeypatch.setattr(bridge, "RAGON", tmp_path / "ragon")

    monkeypatch.setattr(live, "tested_build", lambda cache: {"source": "release"})

    def made(telegram, signal, *options, published=False) -> Path:
        monkeypatch.setattr(live, "run_telegram", telegram)
        monkeypatch.setattr(live, "run_signal", signal)
        build = [] if published else ["--ragon", str(tmp_path / "ragon"), "--commit", COMMIT]
        monkeypatch.setattr(sys, "argv", ["run.py", "run", *build, *options])
        try:
            live.main()
        except SystemExit as err:
            pytest.fail(f"the runner cannot name the tested commit (exit {err.code})")
        return tmp_path / "cache" / "reports" / "receipt.json"

    return made


GREEN = (_half("telegram", "pass"), _half("signal", "pass", "rich answer (styles)"))


# Runs the gate at the time the tests' clock shows, which a waiting run moves on.
AT = "import runpy, sys, time; now = float(sys.argv.pop(1)); time.time = lambda: now; "
AT += "sys.argv.pop(0); runpy.run_path(sys.argv[0], run_name='__main__')"


def _gate(path: Path | None = None, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
    named = ["--receipt", str(path)] if path else []
    clean = {k: v for k, v in os.environ.items() if k != "MESSENGER_LIVE_RECEIPT"}
    return subprocess.run(
        [
            sys.executable,
            "-I",
            "-c",
            AT,
            str(time.time()),
            str(GATE),
            *named,
            *(args or ("--commit", COMMIT)),
        ],
        capture_output=True,
        text=True,
        env={**clean, **env},
        timeout=60,
        check=False,
    )


def _handed(text: str, seconds: int = HOUR) -> str:
    """The receipt as the runner hands it over, good for this long."""
    until = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + seconds))
    return json.dumps({**json.loads(text), "valid_until": until})


def _refused(done: subprocess.CompletedProcess[str], why: str) -> None:
    assert done.returncode == 1, done.stdout + done.stderr
    assert why in done.stdout and "Traceback" not in done.stderr


def test_a_fresh_green_run_of_the_packaged_commit_is_accepted(receipt):
    path = receipt(*GREEN)
    done = _gate(path)
    assert done.returncode == 0, done.stdout + done.stderr
    # GitHub's runners cannot see the box: they get the receipt as a repository variable.
    assert _gate(None, MESSENGER_LIVE_RECEIPT=_handed(path.read_text())).returncode == 0
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=_handed(path.read_text(), -1)), "not stood by it")
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=path.read_text()), "until when")


@pytest.mark.parametrize(
    ("telegram", "signal", "options", "why"),
    [
        (_half("telegram", "fail"), GREEN[1], (), "telegram: fail"),
        (GREEN[0], _half("signal", "fail"), (), "signal: fail"),
        (_half("telegram", "observed"), GREEN[1], (), "telegram: missing"),
        (_half("telegram", "pass", "/new makes a topic"), GREEN[1], (), "telegram: missing"),
        (
            lambda run, *args: run.blocked.update(telegram="owner step"),
            GREEN[1],
            (),
            "telegram: blocked",
        ),
        (*GREEN, ("--only", "signal"), "telegram: missing"),
        (*GREEN, ("--only", "telegram"), "signal: missing"),
    ],
)
def test_a_red_or_partial_run_is_refused(receipt, telegram, signal, options, why):
    _refused(_gate(receipt(telegram, signal, *options)), why)


def test_a_run_of_another_commit_or_release_is_refused(receipt):
    path = receipt(*GREEN)
    _refused(_gate(path, "--commit", "b" * 40), "another build")
    _refused(_gate(path, "--release", "v9.9.9"), "another build")
    made = json.loads(path.read_text())
    made["build"] = {"source": "release", "release": "v9.9.9"}
    path.write_text(json.dumps(made))
    assert _gate(path, "--release", "v9.9.9").returncode == 0
    _refused(_gate(path), "another build")


@pytest.mark.parametrize(("hours", "ok"), [(29, True), (31, False), (-2, False)])
def test_a_result_older_than_a_day_and_a_margin_is_refused(receipt, hours, ok):
    path = receipt(*GREEN)
    made = json.loads(path.read_text())
    made["started"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - hours * HOUR))
    path.write_text(json.dumps(made))
    if ok:
        assert _gate(path).returncode == 0
    else:
        _refused(_gate(path), "hours old")


@pytest.mark.parametrize("text", ["", "not json", "[]", "{}", '{"messengers": 5, "started": 7}'])
def test_no_result_is_a_refusal(tmp_path, text):
    path = tmp_path / "receipt.json"
    _refused(_gate(path), "no messenger result")
    _refused(_gate(None), "no messenger result")
    path.write_text(text)
    _refused(_gate(path), "no messenger result" if text != "{}" else "telegram: missing")


def test_the_receipt_holds_verdicts_and_no_text(receipt):
    def half(run, *args):
        run.add(report.Result("telegram", "x", "bridge", "fail", detail="sk-made-up-key-0001"))

    made = json.loads(receipt(half, GREEN[1]).read_text())
    assert set(made) == {"started", "exit_code", "messengers", "build"}
    assert "sk-made-up-key-0001" not in json.dumps(made)


# The latest result reaches the release ---------------------------------------------------------------


@pytest.fixture
def variable(tmp_path, monkeypatch):
    """GitHub's side: a stand-in `gh` that keeps every value the repository variable was given."""
    bin_dir, values = tmp_path / "bin", tmp_path / "values"
    bin_dir.mkdir()
    values.mkdir()
    (bin_dir / "gh").write_text(
        "#!/bin/sh\n"
        f"[ -e {tmp_path}/offline ] && exit 1\n"
        '[ "$*" = "variable set MESSENGER_LIVE_RECEIPT --repo example/product" ] || exit 9\n'
        f"n=$(ls {values} | wc -l); cat > {values}/$(printf %03d $n)\n"
    )
    (bin_dir / "gh").chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    # Nobody waits here: a sleep moves the clock on.
    real, slept = time.time, []
    monkeypatch.setattr(time, "time", lambda: real() + sum(slept))
    monkeypatch.setattr(time, "sleep", slept.append)
    (tmp_path / "state").mkdir()
    (tmp_path / "state" / "receipt-repo").write_text("example/product\n")
    return lambda: [p.read_text() for p in sorted(values.iterdir())]


def test_a_later_red_of_the_same_commit_takes_the_green_away(receipt, variable):
    assert _gate(receipt(*GREEN)).returncode == 0
    assert _gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]).returncode == 0
    path = receipt(_half("telegram", "fail"), GREEN[1])
    _refused(_gate(path), "telegram: fail")
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]), "telegram: fail")


@pytest.mark.parametrize("legacy", [False, True])
def test_an_outstanding_daily_red_blocks_a_green_candidate(receipt, variable, legacy):
    receipt(_half("telegram", "fail"), GREEN[1], published=True)
    marker = gate.marker_path()
    assert marker.exists()
    if legacy:
        marker.write_text(
            "Live messenger test failed\nfailed: telegram: rich answer\nsource: release\n"
        )

    candidate = receipt(*GREEN)
    assert marker.exists()
    assert json.loads((candidate.parent / "latest.json").read_text())["exit_code"] == 0
    handed = variable()[-1]
    assert json.loads(handed)["messengers"] == {"telegram": "pass", "signal": "pass"}
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=handed), "exit 1")
    _refused(_gate(candidate), "exit 1")
    assert not (gate.state_dir() / gate.HANDED_OVER).exists(), "no green to renew"

    receipt(*GREEN, published=True)
    assert not marker.exists()
    candidate = receipt(*GREEN)
    assert _gate(candidate).returncode == 0
    assert _gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]).returncode == 0


def test_a_run_withdraws_the_last_green_before_it_asks_anything(receipt, variable):
    receipt(*GREEN)
    during = []

    def half(run, *args):
        during.append(variable()[-1])
        raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        receipt(half, GREEN[1])
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=during[0]), "telegram: missing")
    assert variable()[-1] == during[0], "a killed run leaves no green behind"


@pytest.mark.parametrize("telegram", ["pass", "fail"])
def test_a_green_that_cannot_be_withdrawn_lets_no_release_out(
    receipt, variable, tmp_path, telegram
):
    receipt(*GREEN)
    (tmp_path / "offline").touch()
    while_asked = []

    def half(run, *args):
        while_asked.append(_gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]))
        _half("telegram", telegram)(run)

    path = receipt(half, GREEN[1])
    _refused(_gate(path), "exit 1")
    # The repository still holds the older green of this very commit, unchanged.
    [older] = {text for text in variable() if '"telegram": "pass"' in text}
    assert variable()[-1] == older
    _refused(while_asked[0], "not stood by it")
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]), "not stood by it")


def test_a_run_waits_for_a_copy_of_the_green_that_a_release_job_holds(receipt, variable):
    receipt(*GREEN)
    copy, asked = variable()[-1], []
    assert _gate(None, MESSENGER_LIVE_RECEIPT=copy).returncode == 0

    def half(run, *args):
        asked.append(_gate(None, MESSENGER_LIVE_RECEIPT=copy))

    receipt(half, GREEN[1])
    _refused(asked[0], "not stood by it")


def _tick(monkeypatch, minutes: int) -> None:
    """The quarter-hourly timer's turn, this many minutes on."""
    time.sleep(minutes * 60)
    monkeypatch.setattr(gate.AfterMerge, "check", lambda self, start: 0)
    monkeypatch.setattr(sys, "argv", ["run.py", "after-merge"])
    assert _load_suite_run().main() == 0


def test_the_box_stands_by_its_green_until_a_later_run_begins(
    receipt, variable, tmp_path, monkeypatch
):
    receipt(*GREEN)
    for _ in range(8):
        _tick(monkeypatch, 15)
        assert _gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]).returncode == 0

    def killed(run, *args):
        raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        receipt(killed, GREEN[1])
    _tick(monkeypatch, 15)
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]), "telegram: missing")


def test_a_green_that_was_not_taken_is_handed_over_at_the_next_turn(
    receipt, variable, tmp_path, monkeypatch
):
    def offline_after(run, *args):
        (tmp_path / "offline").touch()
        GREEN[1](run)

    receipt(GREEN[0], offline_after)
    _refused(_gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]), "telegram: missing")
    _tick(monkeypatch, 15)
    (tmp_path / "offline").unlink()
    _tick(monkeypatch, 15)
    assert _gate(None, MESSENGER_LIVE_RECEIPT=variable()[-1]).returncode == 0


def test_without_a_named_repository_nothing_leaves_the_box(receipt, variable, tmp_path):
    (tmp_path / "state" / "receipt-repo").unlink()
    assert _gate(receipt(*GREEN)).returncode == 0
    assert variable() == []


# The workflows' own part ----------------------------------------------------------------------------


WORKFLOWS = ROOT / ".github" / "workflows"
GATE_STEP = "Require a green messenger result for this commit"
E2E_TARGET = re.compile(r"\b(real_\w+):(\d+)")


def _workflow(name: str) -> dict:
    return yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))


def _release_steps() -> list[dict]:
    return _workflow("release.yml")["jobs"]["release"]["steps"]


def _bash(script: str, cwd: Path, **env: str) -> subprocess.CompletedProcess[str]:
    """Runs a step's script as GitHub does without a `shell:`."""
    return subprocess.run(
        ["bash", "-e", "-c", script],
        cwd=cwd,
        env={"PATH": os.environ["PATH"], **env},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def test_the_release_asks_the_gate_before_it_publishes():
    steps = _release_steps()
    asks = [i for i, s in enumerate(steps) if "messenger_release_gate.py" in s.get("run", "")]
    publish = next(i for i, s in enumerate(steps) if s.get("name") == "Publish GitHub release")
    # Right before: what happens after the question is not in its answer.
    assert asks == [publish - 1]
    assert "vars.MESSENGER_LIVE_RECEIPT" in json.dumps(steps[asks[0]].get("env", {}))
    assert "continue-on-error" not in steps[asks[0]]
    # A pre-release is what the check is run against; nothing else goes out without it.
    assert steps[asks[0]].get("if") == "${{ !inputs.prerelease }}"


@pytest.mark.skipif(sys.platform == "win32", reason="the release job's shell")
def test_the_release_step_stops_on_every_result_but_a_green_one(receipt, tmp_path):
    steps = _release_steps()
    [script] = [s["run"] for s in steps if s.get("name") == GATE_STEP]
    checkout = next(s for s in steps if s.get("with", {}).get("path") == "source")
    job = tmp_path / "job"
    # Only what the job checks out is there.
    for name in checkout["with"]["sparse-checkout"].split():
        if (ROOT / name).is_file():
            (job / "source" / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, job / "source" / name)
    (job / "python3").symlink_to(sys.executable)
    env = {"GITHUB_SHA": COMMIT, "PATH": f"{job}{os.pathsep}{os.environ['PATH']}"}
    green = _handed(receipt(*GREEN).read_text())
    assert _bash(script, job, **env, MESSENGER_LIVE_RECEIPT=green).returncode == 0
    red = _handed(receipt(_half("telegram", "fail"), GREEN[1]).read_text())
    for value in ("", red, _handed(green, -1), green.replace(COMMIT, "b" * 40)):
        done = _bash(script, job, **env, MESSENGER_LIVE_RECEIPT=value)
        assert done.returncode == 1 and "messengers:" in done.stdout, done.stdout + done.stderr


def test_every_workflow_that_publishes_a_release_asks_the_gate():
    """Both stable publication entry points need a messenger receipt check."""
    publishes = re.compile(r"gh release (?:create|edit)(?![^\n]*--draft(?:\s|$))[^\n]*")
    open_paths = []
    for path in sorted(WORKFLOWS.glob("*.y*ml")):
        for name, job in (_workflow(path.name).get("jobs") or {}).items():
            runs = [s.get("run", "") for s in job.get("steps", [])]
            publishing = [
                i
                for i, run in enumerate(runs)
                for call in publishes.findall(run)
                if "gh release create" in call or "--draft=false" in call
            ]
            asked = [i for i, run in enumerate(runs) if "messenger_release_gate.py" in run]
            if publishing and not (asked and asked[0] < publishing[0]):
                if "candidate-0.9.12-" not in "".join(runs):
                    open_paths.append((path.name, name))
    assert open_paths == []


@pytest.mark.skipif(sys.platform == "win32", reason="the promotion job's shell")
def test_new_candidate_publication_needs_a_green_messenger_result(receipt, tmp_path):
    steps = _workflow("release-promote.yml")["jobs"]["publish"]["steps"]
    publish = next(
        i for i, step in enumerate(steps) if step.get("name") == "Publish the verified draft"
    )
    gate = steps[publish - 1]
    assert gate["name"] == GATE_STEP
    assert (
        gate["if"]
        == "${{ steps.receipt.outputs.phase != 'published' && !(inputs.version == '0.9.12') }}"
    )
    assert gate["env"]["MESSENGER_LIVE_RECEIPT"] == "${{ vars.MESSENGER_LIVE_RECEIPT }}"
    assert "continue-on-error" not in gate

    shutil.copytree(ROOT / "scripts", tmp_path / "scripts")
    env = {
        "PATH": f"{Path(sys.executable).parent}{os.pathsep}{os.environ['PATH']}",
        "CANDIDATE_SHA": COMMIT,
    }
    green = _handed(receipt(*GREEN).read_text())
    assert _bash(gate["run"], tmp_path, **env, MESSENGER_LIVE_RECEIPT=green).returncode == 0
    for value in ("", green.replace(COMMIT, "b" * 40)):
        assert _bash(gate["run"], tmp_path, **env, MESSENGER_LIVE_RECEIPT=value).returncode == 1


def _e2e_step() -> dict:
    steps = _workflow("messengers-e2e.yml")["jobs"]["messengers-e2e"]["steps"]
    [step] = [s for s in steps if "cargo test" in s.get("run", "")]
    return step


def test_the_e2e_job_counts_its_tests_and_starts_on_every_change_it_depends_on():
    flow = _workflow("messengers-e2e.yml")
    # YAML reads the key `on` as true.
    wanted = {"codex-patches/**", "ragon-rs/**", "dreamference/accounts/**"}
    wanted.add(".github/workflows/messengers-e2e.yml")
    assert wanted <= set(flow[True]["pull_request"]["paths"])
    # A landing is a fast-forward push, which no pull request event sees.
    assert "main" in flow[True]["push"]["branches"]
    assert flow[True]["push"]["paths"] == flow[True]["pull_request"]["paths"]
    step = _e2e_step()
    assert step["env"].get("RAGON_RELEASE_GATE") == "1"
    assert " passed" in step["run"]
    # real_browser.rs needs the built ragon and a Chromium: the release build runs it by itself.
    written = {
        path.stem: len(
            re.findall(r"^#\[(?:tokio::)?test\b", path.read_text(encoding="utf-8"), re.MULTILINE)
        )
        for path in (ROOT / "ragon-rs" / "chat" / "tests").glob("real_*.rs")
        if "enabled()" in path.read_text(encoding="utf-8")
    }
    assert {name: int(n) for name, n in E2E_TARGET.findall(step["run"])} == written


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for cargo")
@pytest.mark.parametrize(
    ("case", "ok"), [("all", True), ("fewer", False), ("ignored", False), ("red", False)]
)
def test_the_e2e_step_needs_every_test_of_every_target(tmp_path, case, ok):
    step = _e2e_step()
    counts = dict(E2E_TARGET.findall(step["run"]))
    lines = []
    for name, count in counts.items():
        last = name == list(counts)[-1]
        passed = int(count) - (last and case == "fewer")
        said = f"test result: ok. {passed} passed; 0 failed; {int(last and case == 'ignored')} ignored; 0"
        # The crash comes after the summary: only the exit status shows it.
        lines.append(f'*"--test {name} "*) echo "{said}"; exit {int(last and case == "red")};;')
    cargo = tmp_path / "bin" / "cargo"
    cargo.parent.mkdir()
    cargo.write_text('#!/bin/sh\ncase "$* " in\n' + "\n".join(lines) + "\nesac\nexit 9\n")
    cargo.chmod(0o755)
    path = f"{cargo.parent}{os.pathsep}{os.environ['PATH']}"
    done = _bash(step["run"], tmp_path, PATH=path, RUNNER_TEMP=str(tmp_path))
    assert counts and (done.returncode == 0) == ok, done.stdout + done.stderr
