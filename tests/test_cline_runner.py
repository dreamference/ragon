"""Unit tests for dreamference.runner.cline_runner."""

import subprocess

import pytest

from dreamference.config import DreamferenceConfig
from dreamference.runner import ClineInstaller, ClineRunner
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager

TEST_HOST = "http://node-a.example.invalid:8000"
SERVED_MODEL = "org/qwen-local-test"


@pytest.fixture
def cfg(monkeypatch, tmp_path):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        VLLMReadinessWaiter, "served_model", staticmethod(lambda mgr, model: SERVED_MODEL)
    )
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: True)
    monkeypatch.setattr(ClineInstaller, "is_vscode_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(ClineInstaller, "install_cline_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(ClineInstaller, "get_vscode_executable", classmethod(lambda cls: "codium"))
    return DreamferenceConfig(vllm_host=TEST_HOST, model="qwen3.8-27b-nvfp4-dflash2")


def test_init_defaults_and_explicit_config(monkeypatch):
    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    default_runner = ClineRunner()
    assert isinstance(default_runner.config, DreamferenceConfig)
    assert default_runner.vllm_manager.host == default_runner.config.vllm_host

    explicit = DreamferenceConfig(vllm_host=TEST_HOST)
    custom_runner = ClineRunner(config=explicit)
    assert custom_runner.config is explicit
    assert custom_runner.vllm_manager.host == TEST_HOST


def test_ensure_clinerules_writes_once_and_preserves_existing(cfg, tmp_path):
    runner = ClineRunner(config=cfg)
    rules_path = runner.ensure_clinerules()
    assert rules_path == tmp_path / ".clinerules"
    written = rules_path.read_text(encoding="utf-8")
    assert f"- Base URL: {TEST_HOST}/v1" in written
    assert f"- Model ID: {SERVED_MODEL}" in written
    assert "zero data egress" in written

    rules_path.write_text("# custom workspace rules\n", encoding="utf-8")
    assert runner.ensure_clinerules() == rules_path
    assert rules_path.read_text(encoding="utf-8") == "# custom workspace rules\n"


def test_run_session_returns_one_when_server_stays_offline(cfg, monkeypatch, tmp_path):
    checked = []
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: False)
    monkeypatch.setattr(VLLMReadinessWaiter, "wait_for_vllm", lambda self: False)
    monkeypatch.setattr(
        ClineInstaller, "is_vscode_installed", classmethod(lambda cls: checked.append(1) or True)
    )
    assert ClineRunner(config=cfg).run_session() == 1
    assert not checked
    assert not (tmp_path / ".clinerules").exists()


def test_run_session_waits_for_server_and_propagates_exit_code(cfg, monkeypatch, capsys, tmp_path):
    installed, launched = [], []
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: False)
    monkeypatch.setattr(VLLMReadinessWaiter, "wait_for_vllm", lambda self: True)
    monkeypatch.setattr(
        ClineInstaller,
        "install_cline_if_missing",
        classmethod(lambda cls: installed.append(True) or True),
    )
    monkeypatch.setattr(subprocess, "call", lambda cmd: launched.append(cmd) or 2)

    assert ClineRunner(config=cfg).run_session(prompt="add unit tests", debug=True) == 2
    out = capsys.readouterr().out
    assert "/apikey new" in out
    assert installed == [True]
    assert launched == [["codium", str(tmp_path)]]
    assert f"Base URL:     {TEST_HOST}/v1" in out
    assert f"Model ID:     {SERVED_MODEL}" in out
    assert "Prompt:       add unit tests" in out


def test_run_session_skips_waiter_when_healthy_and_omits_blank_prompt(cfg, monkeypatch, capsys):
    waited = []
    monkeypatch.setattr(VLLMReadinessWaiter, "wait_for_vllm", lambda self: waited.append(1) or True)
    monkeypatch.setattr(subprocess, "call", lambda cmd: 0)
    assert ClineRunner(config=cfg).run_session(prompt="") == 0
    assert not waited
    assert "Prompt:" not in capsys.readouterr().out


def test_run_session_returns_one_when_vscode_cli_missing(cfg, monkeypatch, capsys, tmp_path):
    monkeypatch.setattr(ClineInstaller, "is_vscode_installed", classmethod(lambda cls: False))
    assert ClineRunner(config=cfg).run_session() == 1
    assert "not installed or not in PATH" in capsys.readouterr().out
    assert not (tmp_path / ".clinerules").exists()


def test_run_session_handles_missing_binary_and_launch_oserror(cfg, monkeypatch, capsys):
    monkeypatch.setattr(ClineInstaller, "get_vscode_executable", classmethod(lambda cls: None))
    assert ClineRunner(config=cfg).run_session() == 1
    assert "Failed to launch VS Code" in capsys.readouterr().out

    def fail_launch(_cmd):
        raise PermissionError("denied")

    monkeypatch.setattr(ClineInstaller, "get_vscode_executable", classmethod(lambda cls: "codium"))
    monkeypatch.setattr(subprocess, "call", fail_launch)
    assert ClineRunner(config=cfg).run_session() == 1
    assert "Failed to launch VS Code: denied" in capsys.readouterr().out
