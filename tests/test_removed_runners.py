"""Ragon 0.9.13 no longer has the Cline, Continue and OpenHands runners (tracker #5069)."""

import importlib.util
import io
import json
import os
import re
import subprocess
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.result_adapters import AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.advisor.native_model_server import NativeModelServer
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config import removed_runners
from dreamference.config.dreamference_config import DEFAULT_DIFFUSION_MODEL, DreamferenceConfig
from dreamference.hardware import ModelMatrixRegistry
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.runner.codex_installer import CodexInstaller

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


@pytest.mark.parametrize("source", ["file", "DREAMFERENCE_AGENT", "DREAMFERENCE_RUNNER"])
def test_the_command_that_said_it_hands_over_without_the_old_name(
    source: str,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """The native start says the notice too, so `ragon-admin run` must not make it say it again."""
    monkeypatch.delenv("DREAMFERENCE_AGENT", raising=False)
    monkeypatch.delenv("DREAMFERENCE_RUNNER", raising=False)
    config = tmp_path / "dreamference.toml"
    config.write_text('agent_runner = "cline"\n' if source == "file" else "")
    if source != "file":
        monkeypatch.setenv(source, "cline")
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: "ragon"))
    handed: list[dict[str, str]] = []
    monkeypatch.setattr(subprocess, "call", lambda cmd, env: handed.append(env) or 0)
    _run(["--config", str(config), "run", "hello"])
    assert capsys.readouterr().err.count(NOTICE) == 1
    assert [env.get("DREAMFERENCE_AGENT") for env in handed] == ["codex"]


def test_the_advisor_asks_the_native_server_without_the_old_name(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    _no_real_advisor_machine_folder,
) -> None:
    monkeypatch.setattr(
        NativeModelServer, "_command", staticmethod(_no_real_advisor_machine_folder)
    )
    monkeypatch.setattr(WindowsServiceManager, "node_folder", staticmethod(lambda: tmp_path))
    monkeypatch.setenv("DREAMFERENCE_AGENT", "cline")
    handed: list[dict[str, str]] = []

    def run(args: list[str], env: dict[str, str] | None = None, **_: Any) -> Any:
        handed.append(dict(os.environ) if env is None else env)
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    NativeModelServer._command("status")
    assert handed[0]["DREAMFERENCE_AGENT"] == "codex"


@pytest.mark.parametrize("name", [*REMOVED, "OpenHands"])
@pytest.mark.parametrize("overridden", [False, True])
def test_a_save_keeps_the_old_choice(
    name: str, overridden: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("DREAMFERENCE_RUNNER", raising=False)
    if overridden:
        monkeypatch.setenv("DREAMFERENCE_AGENT", "codex")
    else:
        monkeypatch.delenv("DREAMFERENCE_AGENT", raising=False)
    path = tmp_path / "dreamference.toml"
    path.write_text(f'agent_runner = "{name}"\nnum_speculative_tokens = 7\n')
    config = DreamferenceConfig(config_file=str(path))
    config.num_speculative_tokens = 9
    config.save_config()
    saved = path.read_text()
    assert f'agent_runner = "{name}"' in saved
    assert "num_speculative_tokens = 9" in saved


def test_a_blank_variable_names_no_runner(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A variable that is set, blank or not, wins over the file, as the native start reads it."""
    path = tmp_path / "dreamference.toml"
    path.write_text('agent_runner = "cline"\n')
    monkeypatch.setenv("DREAMFERENCE_RUNNER", "openhands")
    for value, removed in (("", None), ("codex", None), ("Continue", "continue")):
        monkeypatch.setenv("DREAMFERENCE_AGENT", value)
        assert DreamferenceConfig(config_file=str(path)).removed_runner == removed
    monkeypatch.delenv("DREAMFERENCE_AGENT")
    assert DreamferenceConfig(config_file=str(path)).removed_runner == "openhands"


def _admin(action: str, inputs: dict[str, Any]) -> dict[str, Any]:
    """One `ragon-admin admin-exec` request; stdout must hold its one JSON answer and no more."""
    stdout = io.StringIO()
    request = io.StringIO(json.dumps({"action": action, "inputs": inputs}))
    assert AdminRunner.main(request, stdout) == 0
    lines = stdout.getvalue().splitlines()
    assert len(lines) == 1
    answer: dict[str, Any] = json.loads(lines[0])
    assert answer["ok"] is True, answer
    return answer


@pytest.fixture
def admin_config(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The user's config file, naming a removed runner, as an Admin action reads it."""
    monkeypatch.delenv("DREAMFERENCE_AGENT", raising=False)
    monkeypatch.delenv("DREAMFERENCE_RUNNER", raising=False)
    path = tmp_path / "config.toml"
    path.write_text('agent_runner = "cline"\n')
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(path))
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: path),
    )
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda _cls: True))
    # No model server is asked.
    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda _cls, *_a: None))
    return path


@pytest.mark.parametrize(
    ("action", "kind", "inputs"),
    [
        ("diffusion-model.set", "Outcome", {"name": DEFAULT_DIFFUSION_MODEL}),
        ("adapter.list", "Report", {"available": False}),
    ],
)
def test_admin_says_it_once_and_keeps_the_choice(
    action: str,
    kind: str,
    inputs: dict[str, Any],
    admin_config: Path,
    capfd: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(AdminRunner, "platform_name", classmethod(lambda cls: "linux"))
    answer = _admin(action, inputs)
    shown = AdminResultAdapters.adapt(kind, answer, AdminResultAdapters.Context(action=action))
    assert json.dumps(shown).count(NOTICE) == 1
    assert "Cline" in shown["summary"]
    assert 'agent_runner = "cline"' in admin_config.read_text()
    printed = capfd.readouterr()
    assert NOTICE not in printed.out + printed.err
    # Once the choice is gone, so is the notice.
    admin_config.write_text("")
    assert NOTICE not in json.dumps(_admin(action, inputs))


def test_an_admin_action_that_runs_a_command_says_it_once(
    admin_config: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The command says it on the stderr that Admin keeps as the log; the summary is what shows."""
    monkeypatch.setattr(
        DreamferenceCLIController, "_run_google", classmethod(lambda _cls, _c: print("Stopped."))
    )
    answer = _admin("google.stop", {})
    assert answer["summary"].startswith("Stopped. The Cline ")
    assert json.dumps(answer).count(NOTICE) == 1
    assert answer["log"] == ["Stopped."]
    assert 'agent_runner = "cline"' in admin_config.read_text()


def test_a_queued_admin_job_says_it_too(
    admin_config: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def handler(_inputs: Any) -> dict[str, Any]:
        DreamferenceConfig()
        DreamferenceConfig()
        return {"ok": True, "summary": "Saved.", "fields": {}}

    monkeypatch.setattr(AdminRunner, "handler", classmethod(lambda _cls, _action: handler))
    summary = AdminRunner._run_queued_action("diffusion-model.set", {})["summary"]
    assert summary.startswith("Saved. ")
    assert summary.count(NOTICE) == 1


def test_the_native_start_has_the_same_names_and_words() -> None:
    """The launcher is built without the Python tree, so it holds a copy, compared here."""
    root = Path(__file__).resolve().parents[1]
    source = (root / "ragon-rs" / "src" / "removed_runners.rs").read_text(encoding="utf-8")
    table = source.split("REMOVED_RUNNERS", 1)[1].split(";\n", 1)[0]
    names = dict(re.findall(r'\("([^"]+)", "([^"]+)"\)', table))
    assert names == removed_runners.REMOVED_RUNNERS
    assert f'"{removed_runners.SAVED_MESSAGE}"' in source
