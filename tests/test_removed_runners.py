"""Ragon 0.9.13 no longer has the Cline, Continue and OpenHands runners (tracker #5069)."""

import importlib.util
import os
from pathlib import Path

import pytest

from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.dreamference_config import DreamferenceConfig

REMOVED = ("cline", "continue", "openhands")
NOTICE = "runner was removed in Ragon 0.9.13"


@pytest.fixture
def sessions(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Records which runner `ragon-admin run` started, without starting any agent."""
    started: list[str] = []
    for name in ("CodexRunner", "ClineRunner", "ContinueRunner", "OpenHandsRunner"):
        runner = getattr(controller, name, None)
        if runner is not None:
            monkeypatch.setattr(
                runner,
                "run_session",
                lambda self, prompt, debug=False, **k: started.append(type(self).__name__) or 0,
            )
    monkeypatch.delenv("DREAMFERENCE_AGENT", raising=False)
    monkeypatch.delenv("DREAMFERENCE_RUNNER", raising=False)
    return started


def _run(argv: list[str]) -> None:
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(argv)


def test_the_runner_modules_are_gone() -> None:
    for name in REMOVED:
        for part in ("runner", "installer"):
            assert importlib.util.find_spec(f"dreamference.runner.{name}_{part}") is None


@pytest.mark.parametrize("name", [*REMOVED, "Cline"])
@pytest.mark.parametrize(
    "argv",
    [["--agent", "{}", "status"], ["init", "--agent", "{}"], ["run", "x", "--agent", "{}"]],
    ids=["global", "init", "run"],
)
def test_the_agent_option_refuses_a_removed_runner(
    name: str, argv: list[str], capsys: pytest.CaptureFixture[str]
) -> None:
    with pytest.raises(SystemExit) as refused:
        DreamferenceCLIController.build_parser().parse_args([a.format(name) for a in argv])
    assert refused.value.code == 2
    error = capsys.readouterr().err
    assert NOTICE in error
    assert "--agent codex" in error


@pytest.mark.parametrize("name", [*REMOVED, "OpenHands"])
@pytest.mark.parametrize("source", ["file", "DREAMFERENCE_AGENT", "DREAMFERENCE_RUNNER"])
def test_a_saved_choice_of_a_removed_runner_says_so_and_starts_ragon(
    name: str,
    source: str,
    sessions: list[str],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    config = tmp_path / "dreamference.toml"
    config.write_text(f'agent_runner = "{name}"\n' if source == "file" else "")
    if source != "file":
        monkeypatch.setenv(source, name)
    _run(["--config", str(config), "run", "hello"])
    printed = capsys.readouterr()
    assert sessions == ["CodexRunner"]
    assert printed.err.count(NOTICE) == 1
    assert "Traceback" not in printed.err
    # stdout belongs to the command (and to a protocol, for `mcp`).
    assert NOTICE not in printed.out


def test_the_default_is_ragon_and_says_nothing(
    sessions: list[str], tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    config = tmp_path / "dreamference.toml"
    config.write_text("")
    _run(["--config", str(config), "run", "hello"])
    assert sessions == ["CodexRunner"]
    assert NOTICE not in capsys.readouterr().err
    assert DreamferenceConfig(config_file=str(config)).agent_runner == "codex"
    assert controller._AGENT_CHOICES == ["codex"]


def test_the_other_programs_and_their_settings_are_left_alone(
    sessions: list[str],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    home = Path(os.environ["HOME"])
    work = tmp_path / "work"
    bin_dir = tmp_path / "bin"
    for folder in (home / ".continue", home / ".openhands", work, bin_dir):
        folder.mkdir(parents=True, exist_ok=True)
    settings = [
        home / ".continue" / "config.json",
        home / ".openhands" / "settings.json",
        work / ".clinerules",
    ]
    for path in settings:
        path.write_text("mine\n")
        os.utime(path, (1_000_000, 1_000_000))
    called = tmp_path / "called"
    for program in ("code", "codium", "docker"):
        script = bin_dir / program
        script.write_text(f'#!/bin/sh\necho "{program} $*" >> "{called}"\nexit 1\n')
        script.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.chdir(work)
    try:  # Gone with the runners; before that, it would wait ten minutes for a model server.
        from dreamference.runner import vllm_readiness_waiter as waiter

        monkeypatch.setattr(waiter.VLLMReadinessWaiter, "wait_for_vllm", lambda *a, **k: False)
    except ImportError:
        pass
    for name in REMOVED:
        monkeypatch.setenv("DREAMFERENCE_AGENT", name)
        _run(["run", "hello"])
    assert sessions == ["CodexRunner"] * 3
    assert not called.exists() or "openhands" not in called.read_text().lower()
    assert not called.exists() or not any(
        line.startswith(("code ", "codium ")) for line in called.read_text().splitlines()
    )
    for path in settings:
        assert path.read_text() == "mine\n"
        assert path.stat().st_mtime == 1_000_000
    assert not (home / ".continue" / "config.json.bak").exists()


def test_status_offers_none_of_them(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from rich.console import Console

    offline = {"healthy": False, "models": []}
    monkeypatch.setattr(controller, "rich_console", lambda: Console(width=200))
    console = Console(width=200)
    console.print(DreamferenceCLIController._agent_status_table(DreamferenceConfig(), offline))
    rows = capsys.readouterr().out
    assert "ragon agent" in rows
    for word in ("Cline", "Continue", "OpenHands"):
        assert word not in rows
    help_text = DreamferenceCLIController.build_parser().format_help()
    for word in ("Cline", "Continue and", "OpenHands"):
        assert word not in help_text
