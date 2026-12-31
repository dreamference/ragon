"""No release without a messenger result: what `scripts/messenger_release_gate.py` accepts (tracker #6868).

The receipts are the live runner's own (`scripts/messenger_live/run.py`), over halves that record
made-up results; the gate runs as the release would run it.
"""

from __future__ import annotations

import json
import os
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
    monkeypatch.setattr(signal_device, "other_daemon", lambda ragon: None, raising=False)
    monkeypatch.setattr(bridge, "RAGON", tmp_path / "ragon")

    def made(telegram, signal, *options) -> Path:
        monkeypatch.setattr(live, "run_telegram", telegram)
        monkeypatch.setattr(live, "run_signal", signal)
        argv = ["run.py", "run", "--ragon", str(tmp_path / "ragon"), "--commit", COMMIT, *options]
        monkeypatch.setattr(sys, "argv", argv)
        try:
            live.main()
        except SystemExit as err:
            pytest.fail(f"the runner cannot name the tested commit (exit {err.code})")
        return tmp_path / "cache" / "reports" / "receipt.json"

    return made


GREEN = (_half("telegram", "pass"), _half("signal", "pass", "rich answer (styles)"))


def _gate(path: Path | None = None, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
    named = ["--receipt", str(path)] if path else []
    clean = {k: v for k, v in os.environ.items() if k != "MESSENGER_LIVE_RECEIPT"}
    return subprocess.run(
        [sys.executable, "-I", str(GATE), *named, *(args or ("--commit", COMMIT))],
        capture_output=True,
        text=True,
        env={**clean, **env},
        timeout=60,
        check=False,
    )


def _refused(done: subprocess.CompletedProcess[str], why: str) -> None:
    assert done.returncode == 1, done.stdout + done.stderr
    assert why in done.stdout and "Traceback" not in done.stderr


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
def test_a_fresh_green_run_of_the_packaged_commit_is_accepted(receipt):
    path = receipt(*GREEN)
    done = _gate(path)
    assert done.returncode == 0, done.stdout + done.stderr
    # GitHub's runners cannot see the box: they get the receipt as a repository variable.
    assert _gate(None, MESSENGER_LIVE_RECEIPT=path.read_text()).returncode == 0


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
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


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
def test_a_run_of_another_commit_or_release_is_refused(receipt):
    path = receipt(*GREEN)
    _refused(_gate(path, "--commit", "b" * 40), "another build")
    _refused(_gate(path, "--release", "v9.9.9"), "another build")
    made = json.loads(path.read_text())
    made["build"] = {"source": "release", "release": "v9.9.9"}
    path.write_text(json.dumps(made))
    assert _gate(path, "--release", "v9.9.9").returncode == 0
    _refused(_gate(path), "another build")


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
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


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
@pytest.mark.parametrize("text", ["", "not json", "[]", "{}", '{"messengers": 5, "started": 7}'])
def test_no_result_is_a_refusal(tmp_path, text):
    path = tmp_path / "receipt.json"
    _refused(_gate(path), "no messenger result")
    _refused(_gate(None), "no messenger result")
    path.write_text(text)
    _refused(_gate(path), "no messenger result" if text != "{}" else "telegram: missing")


@pytest.mark.xfail(strict=True, reason="bug #6868: no gate")
def test_the_receipt_holds_verdicts_and_no_text(receipt):
    def half(run, *args):
        run.add(report.Result("telegram", "x", "bridge", "fail", detail="sk-made-up-key-0001"))

    made = json.loads(receipt(half, GREEN[1]).read_text())
    assert set(made) == {"started", "exit_code", "messengers", "build"}
    assert "sk-made-up-key-0001" not in json.dumps(made)


# The workflows' own part ----------------------------------------------------------------------------


def _workflow(name: str) -> dict:
    return yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))


@pytest.mark.xfail(strict=True, reason="bug #6868: release.yml does not call the gate yet")
def test_the_release_asks_the_gate_before_it_publishes():
    steps = _workflow("release.yml")["jobs"]["release"]["steps"]
    asks = [i for i, s in enumerate(steps) if "messenger_release_gate.py" in s.get("run", "")]
    publish = next(i for i, s in enumerate(steps) if s.get("name") == "Publish GitHub release")
    assert asks and asks[0] < publish
    assert "vars.MESSENGER_LIVE_RECEIPT" in json.dumps(steps[asks[0]].get("env", {}))
    assert "continue-on-error" not in steps[asks[0]]


@pytest.mark.xfail(strict=True, reason="bug #6868: the e2e job counts nothing yet")
def test_the_e2e_job_counts_its_tests_and_starts_on_every_change_it_depends_on():
    flow = _workflow("messengers-e2e.yml")
    # YAML reads the key `on` as true.
    assert {"codex-patches/**", "ragon-rs/**"} <= set(flow[True]["pull_request"]["paths"])
    [step] = [
        s for s in flow["jobs"]["messengers-e2e"]["steps"] if "cargo test" in s.get("run", "")
    ]
    assert step["env"].get("RAGON_RELEASE_GATE") == "1"
    assert " passed" in step["run"]
