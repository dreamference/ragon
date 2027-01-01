"""The release build resumes a local session with the built ragon; a skip fails (#2000)."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
WORKFLOW: Final[Path] = ROOT / ".github" / "workflows" / "release-build.yml"
STEP: Final[str] = "Resume a local session with the built ragon"
TARGET_TEST: Final[str] = "tests/test_local_session_resume_built.py"


def _steps() -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    assert isinstance(steps, list)
    return steps


def _index(name: str) -> int:
    found = [i for i, step in enumerate(_steps()) if step.get("name") == name]
    assert len(found) == 1, f"expected one step named {name!r}, found {len(found)}"
    return found[0]


def test_the_step_runs_after_the_build_and_before_packaging_and_cannot_be_skipped() -> None:
    """The Linux release ragon job runs the local-session resume check unconditionally."""
    assert _index("Build ragon") < _index(STEP) < _index("Package")
    step = _steps()[_index(STEP)]
    assert "if" not in step and "continue-on-error" not in step
    assert TARGET_TEST in step["run"]


def _run_suite_without_binary(tmp_path: Path, **switches: str) -> str:
    clean_paths = [
        entry
        for entry in os.environ.get("PATH", "").split(os.pathsep)
        if entry
        and not (Path(entry) / "ragon").exists()
        and not (Path(entry) / "ragon.exe").exists()
    ]
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in {"PYTEST_ADDOPTS", "RAGON_BIN", "RAGON_E2E_RAGON", "RAGON_RELEASE_GATE"}
    }
    env["HOME"] = str(tmp_path)
    env["PATH"] = os.pathsep.join(clean_paths)
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", TARGET_TEST],
        cwd=ROOT,
        env={**env, **switches},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    return done.stdout.strip().splitlines()[-1]


def test_without_a_binary_both_cases_skip_and_fail_under_the_gate(tmp_path: Path) -> None:
    """Without a built binary plain pytest skips both cases, while RAGON_RELEASE_GATE=1 fails."""
    assert _run_suite_without_binary(tmp_path / "plain").startswith("2 skipped")
    assert _run_suite_without_binary(tmp_path / "gated", RAGON_RELEASE_GATE="1").startswith(
        "2 failed"
    )


def _run_step(tmp_path: Path, summary: str, status: int = 0, binary: str = "/bin/sh") -> int:
    python = tmp_path / "bin" / "python"
    python.parent.mkdir(parents=True)
    python.write_text(
        "#!/bin/sh\n"
        f'[ "$1" = -c ] && {{ echo {binary}; exit 0; }}\n'
        '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_BIN" ] || exit 9\n'
        f'case "$*" in *{TARGET_TEST}*) echo "{summary}"; exit {status};; esac\nexit 9\n',
        encoding="utf-8",
    )
    python.chmod(0o755)
    env = {"RUNNER_TEMP": str(tmp_path), "PATH": f"{python.parent}:{os.environ['PATH']}"}
    script = _steps()[_index(STEP)]["run"]
    return subprocess.run(
        ["bash", "-e", "-c", script],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        timeout=60,
        check=False,
    ).returncode


@pytest.mark.skipif(sys.platform == "win32", reason="runs a Linux release-build.yml shell step")
def test_the_step_needs_both_cases_passed(tmp_path: Path) -> None:
    """Any skipped, failed, or missing-binary run fails the release build step."""
    assert _run_step(tmp_path / "both", "2 passed in 4.10s") == 0
    assert _run_step(tmp_path / "skipped", "2 skipped in 0.14s") != 0
    assert _run_step(tmp_path / "one-skipped", "1 passed, 1 skipped in 2.00s") != 0
    assert _run_step(tmp_path / "failed", "2 failed in 3.00s", status=1) != 0
    assert _run_step(tmp_path / "crash", "2 passed in 4.10s", status=1) != 0
    assert _run_step(tmp_path / "no-binary", "2 passed in 4.10s", binary="/nonexistent") != 0


@pytest.mark.skipif(sys.platform == "win32", reason="uses a POSIX stand-in executable")
@pytest.mark.parametrize("keep_history", [True, False])
def test_built_session_resume_check_detects_missing_prior_turn_history(
    tmp_path: Path,
    keep_history: bool,
) -> None:
    """A binary that replays saved rollout turns passes; one that drops prior turns fails."""
    driver = tmp_path / "fake_ragon_driver.py"
    driver.write_text(
        "import json, os, sys, urllib.request, uuid\n"
        "from pathlib import Path\n"
        f"keep = {keep_history!r}\n"
        "args = sys.argv[1:]\n"
        'assert args[:1] == ["exec"], args\n'
        'codex_home = Path(os.environ["CODEX_HOME"])\n'
        'sessions = codex_home / "sessions"\n'
        "sessions.mkdir(parents=True, exist_ok=True)\n"
        'host = os.environ["DREAMFERENCE_VLLM_HOST"]\n'
        'if not host.startswith("http"):\n'
        '    host = f"http://{host}"\n'
        'urllib.request.urlopen(f"{host}/v1/models", timeout=5).read()\n'
        'if args[1:2] == ["resume"]:\n'
        '    rest = [a for a in args[2:] if a != "--skip-git-repo-check"]\n'
        '    if rest[0] == "--last":\n'
        '        files = sorted(sessions.glob("rollout-*.jsonl"))\n'
        "        if not files:\n"
        '            sys.stderr.write("error: no saved session\\n")\n'
        "            sys.exit(1)\n"
        "        rollout = files[-1]\n"
        "        prompt = rest[1]\n"
        "    else:\n"
        "        sid, prompt = rest[0], rest[1]\n"
        '        rollout = sessions / f"rollout-{sid}.jsonl"\n'
        "        if not rollout.is_file():\n"
        '            sys.stderr.write(f"error: unknown session {sid}\\n")\n'
        "            sys.exit(1)\n"
        '    lines = [json.loads(line) for line in rollout.read_text(encoding="utf-8").splitlines()]\n'
        "    history = lines[1:] if keep else []\n"
        "else:\n"
        '    rest = [a for a in args[1:] if a != "--skip-git-repo-check"]\n'
        "    prompt = rest[0]\n"
        "    sid = str(uuid.uuid4())\n"
        '    rollout = sessions / f"rollout-{sid}.jsonl"\n'
        '    rollout.write_text(json.dumps({"payload": {"id": sid}}) + "\\n", encoding="utf-8")\n'
        "    history = []\n"
        "items = [\n"
        '    {"type": "message", "role": row["role"], "content": [{"type": "input_text", "text": row["text"]}]}\n'
        "    for row in history\n"
        "]\n"
        'items.append({"type": "message", "role": "user", "content": [{"type": "input_text", "text": prompt}]})\n'
        'data = json.dumps({"model": "mock", "input": items}).encode()\n'
        "req = urllib.request.Request(\n"
        '    f"{host}/v1/responses",\n'
        "    data=data,\n"
        '    headers={"Content-Type": "application/json"},\n'
        '    method="POST",\n'
        ")\n"
        'raw = urllib.request.urlopen(req, timeout=10).read().decode("utf-8")\n'
        'reply = ""\n'
        "for line in raw.splitlines():\n"
        '    if line.startswith("data: "):\n'
        "        ev = json.loads(line[6:])\n"
        '        if ev.get("type") == "response.output_item.done":\n'
        '            reply = ev["item"]["content"][0]["text"]\n'
        'with rollout.open("a", encoding="utf-8") as fh:\n'
        '    fh.write(json.dumps({"role": "user", "text": prompt}) + "\\n")\n'
        '    fh.write(json.dumps({"role": "assistant", "text": reply}) + "\\n")\n'
        "print(reply)\n",
        encoding="utf-8",
    )
    fake_bin = tmp_path / "ragon"
    fake_bin.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{driver}" "$@"\n', encoding="utf-8")
    fake_bin.chmod(0o755)

    env = {k: v for k, v in os.environ.items() if k not in {"PYTEST_ADDOPTS", "RAGON_E2E_RAGON"}}
    env["RAGON_BIN"] = str(fake_bin)
    env["RAGON_RELEASE_GATE"] = "1"
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", TARGET_TEST],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if keep_history:
        assert done.returncode == 0, done.stdout + done.stderr
    else:
        assert done.returncode != 0, done.stdout + done.stderr


def test_release_browser_proof_uses_the_installed_web_process() -> None:
    """The release must exercise the installed launcher and web process."""
    workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    step = next(
        step
        for job in workflow["jobs"].values()
        for step in job.get("steps", [])
        if step.get("name") == "Test the web pages in a real browser"
    )
    assert "RAGON_BROWSER_E2E_INSTALLED=1" in step["run"]


@pytest.mark.parametrize("outcome", ["passed", "missing", "skipped", "failure", "error"])
def test_candidate_browser_receipt_requires_both_named_cases(tmp_path: Path, outcome: str) -> None:
    """A missing or non-passing candidate case cannot count as a successful run."""
    from scripts.release_check_suites import WEB_CANDIDATE_CASES, web_candidate_receipt_error

    ask, admin = WEB_CANDIDATE_CASES
    case = '<testcase classname="tests.test_web_ask_browser_gated" name="{}">{}</testcase>'
    outcome_xml = "" if outcome in {"passed", "missing"} else f"<{outcome}/>"
    rows = case.format(ask, "") + case.format("unrelated", "")
    if outcome != "missing":
        rows += case.format(admin, outcome_xml)
    report = tmp_path / "junit.xml"
    report.write_text(f"<testsuites><testsuite>{rows}</testsuite></testsuites>", encoding="utf-8")
    result = web_candidate_receipt_error(report)
    if outcome == "passed":
        assert result is None
    else:
        assert result and admin in result
