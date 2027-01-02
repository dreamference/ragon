"""`logs mcp`, `desktop`, `gmail`, `run`, `clear` and `status` dispatch through run_cli, mocked."""

import os
import sqlite3
import sys
from pathlib import PurePosixPath, PureWindowsPath
from unittest.mock import MagicMock

import pytest

from dreamference.cli import dreamference_cli_controller as ctl
from dreamference.runner import CodexInstaller


def _go(tmp_path, *argv):
    with pytest.raises(SystemExit) as info:
        ctl.DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), *argv])
    return info.value.code


def _home(monkeypatch, tmp_path):
    monkeypatch.setattr(CodexInstaller, "home_dir", classmethod(lambda cls: str(tmp_path)))


def test_logs_mcp_without_a_database(monkeypatch, tmp_path, capsys):
    _home(monkeypatch, tmp_path)
    assert _go(tmp_path, "logs", "mcp") == 1
    assert "No ragon log database" in capsys.readouterr().out


def test_logs_mcp_unreadable_database(monkeypatch, tmp_path, capsys):
    _home(monkeypatch, tmp_path)
    (tmp_path / "logs_2.sqlite").write_text("not a database", encoding="utf-8")
    assert _go(tmp_path, "logs", "mcp") == 1
    assert "Could not read" in capsys.readouterr().out


@pytest.mark.parametrize(
    "directory",
    [
        "session%20logs",
        pytest.param(
            b"session-\xff",
            id="filesystem-bytes",
            marks=pytest.mark.skipif(
                sys.platform != "linux", reason="Linux filesystem-byte fixture"
            ),
        ),
    ],
)
def test_logs_mcp_lists_lifecycle_entries(monkeypatch, tmp_path, capsys, directory):
    home = tmp_path / os.fsdecode(directory)
    home.mkdir()
    _home(monkeypatch, home)
    conn = sqlite3.connect(home / "logs_2.sqlite")
    conn.execute("CREATE TABLE logs (msg TEXT)")
    for msg in (
        "server_name=alpha} Service initialized as client",
        "server_name=beta} task cancelled",
        "server_name=beta} task cancelled",
        "server_name=gamma} nothing of note",
        "unrelated",
    ):
        conn.execute("INSERT INTO logs VALUES (?)", (msg,))
    conn.commit()
    conn.close()
    assert _go(tmp_path, "logs", "mcp") == 0
    out = capsys.readouterr().out
    assert "alpha" in out and "task cancelled" in out and "gamma" not in out


@pytest.mark.parametrize(
    ("path", "uri"),
    [
        (PurePosixPath("/h/a%20b?c#d/l.db"), "file:///h/a%2520b%3Fc%23d/l.db?mode=ro"),
        (PureWindowsPath(r"C:\Users\a b\l.db"), "file:///C:/Users/a%20b/l.db?mode=ro"),
        # SQLite refuses a server name in the address, so a network path is all path.
        (PureWindowsPath(r"\\box\share\l.db"), "file:////box/share/l.db?mode=ro"),
    ],
)
def test_the_log_database_is_opened_read_only_wherever_it_is(path, uri):
    assert ctl._read_only_database(path) == uri


def test_logs_mcp_with_no_entries(monkeypatch, tmp_path, capsys):
    _home(monkeypatch, tmp_path)
    conn = sqlite3.connect(tmp_path / "logs_2.sqlite")
    conn.execute("CREATE TABLE logs (msg TEXT)")
    conn.commit()
    conn.close()
    assert _go(tmp_path, "logs", "mcp") == 0
    assert "No MCP lifecycle entries" in capsys.readouterr().out


@pytest.mark.parametrize("sub", ["install", "run", "build", "status"])
def test_desktop_subcommands(monkeypatch, tmp_path, sub):
    import dreamference.chat as chat
    from dreamference.node import NodeIdentity

    runner = MagicMock()
    for name in ("install", "run", "build", "status"):
        getattr(runner, name).return_value = 7
    monkeypatch.setattr(chat, "DesktopRunner", runner)
    monkeypatch.setattr(NodeIdentity, "ensure", classmethod(lambda cls: None))
    assert _go(tmp_path, "desktop", sub) == 7


def test_gmail_exit_code_comes_from_the_handler(monkeypatch, tmp_path):
    monkeypatch.setattr(
        ctl.DreamferenceCLIController, "handle_gmail", classmethod(lambda cls, a: 3)
    )
    assert _go(tmp_path, "gmail", "status") == 3


def test_clear_caches(monkeypatch, tmp_path):
    monkeypatch.setattr(ctl, "clear_model_cache", lambda: True)
    monkeypatch.setattr(ctl, "clear_tensorizer_cache", lambda: False)
    assert _go(tmp_path, "clear", "model-cache") == 0
    assert _go(tmp_path, "clear", "tensorize-cache") == 1
    assert _go(tmp_path, "clear-tensorize-cache") == 1


def test_clear_model_cache_and_tensorize_cache_remove_only_their_own_directories(
    monkeypatch, tmp_path
):
    # The CLI dispatch must reach the real cache removal (not a stand-in): with a temporary
    # cache directory, each command deletes the intended files and keeps the others.
    from dreamference.hardware import model_downloader

    hf = tmp_path / "huggingface"
    dream = tmp_path / "dreamference"
    for path in [hf / "hub" / "weights", dream / "tensorizer" / "tensors", dream / "vllm" / "f"]:
        path.mkdir(parents=True)
        (path / "f").write_text("x", encoding="utf-8")
    (hf / "token").write_text("hf_secret", encoding="utf-8")
    monkeypatch.setenv("HF_HOME", str(hf))
    monkeypatch.setattr(
        model_downloader.ModelDownloader, "TENSORIZER_CACHE_HOME", dream / "tensorizer"
    )

    # `clear tensorize-cache` removes the tensorizer cache only.
    assert _go(tmp_path, "clear", "tensorize-cache") == 0
    assert not (dream / "tensorizer").exists()
    assert (hf / "hub" / "weights" / "f").exists()
    assert (hf / "token").read_text(encoding="utf-8") == "hf_secret"
    assert (dream / "vllm" / "f").exists()

    # `clear model-cache` removes the hub and the tensorizer cache, but keeps the HF token
    # and the build caches that sit beside them.
    (dream / "tensorizer" / "tensors").mkdir(parents=True)
    (dream / "tensorizer" / "tensors" / "f").write_text("x", encoding="utf-8")
    assert _go(tmp_path, "clear", "model-cache") == 0
    assert not (hf / "hub").exists()
    assert not (dream / "tensorizer").exists()
    assert (hf / "token").read_text(encoding="utf-8") == "hf_secret"
    assert (dream / "vllm" / "f").exists()


def test_status_command(monkeypatch, tmp_path):
    called = []
    monkeypatch.setattr(
        ctl.DreamferenceCLIController,
        "handle_status",
        classmethod(lambda cls, config=None: called.append(config)),
    )
    ctl.DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "status"])
    assert [config.config_file_path for config in called] == [tmp_path / "d.toml"]


def _wheel_only(monkeypatch, tmp_path, *, source: bool, binary: bool):
    from dreamference.runner import codex_branded_builder as builder

    monkeypatch.setattr(builder, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder.CodexBrandedBuilder, "has_source", classmethod(lambda cls: source))
    if binary:
        (tmp_path / "install" / "bin").mkdir(parents=True)
        exe = tmp_path / "install" / "bin" / ("ragon" + builder.EXE_SUFFIX)
        exe.write_text("#!/bin/sh\n", encoding="utf-8")
        exe.chmod(0o755)


@pytest.mark.parametrize("command", ["init", "run", "status"])
def test_a_wheel_only_install_says_where_the_binaries_come_from(
    monkeypatch, tmp_path, capsys, command
):
    _wheel_only(monkeypatch, tmp_path, source=False, binary=False)
    from dreamference.vllm_server import SandboxPrerequisite

    monkeypatch.setattr(SandboxPrerequisite, "gate", classmethod(lambda cls, *a: False))
    assert _go(tmp_path, command, *(["x"] if command == "run" else [])) == 1
    err = capsys.readouterr().err
    assert err.count("not installed") == 1
    assert "releases/latest/download/install.sh" in err
    assert "releases/latest/download/install.ps1" in err


@pytest.mark.parametrize(("source", "binary"), [(True, False), (False, True), (True, True)])
def test_the_line_is_absent_with_a_checkout_or_installed_binaries(
    monkeypatch, tmp_path, capsys, source, binary
):
    _wheel_only(monkeypatch, tmp_path, source=source, binary=binary)
    from dreamference.vllm_server import SandboxPrerequisite

    monkeypatch.setattr(SandboxPrerequisite, "gate", classmethod(lambda cls, *a: False))
    assert _go(tmp_path, "status") == 1
    assert "not installed" not in capsys.readouterr().err


def test_other_commands_stay_silent_on_a_wheel_only_install(monkeypatch, tmp_path, capsys):
    _wheel_only(monkeypatch, tmp_path, source=False, binary=False)
    from dreamference.vllm_server import SandboxPrerequisite

    monkeypatch.setattr(SandboxPrerequisite, "gate", classmethod(lambda cls, *a: False))
    assert _go(tmp_path, "clear", "model-cache") == 1
    assert "not installed" not in capsys.readouterr().err


def _status_stubs(monkeypatch, tmp_path, *, healthy: bool, models: list[str]):
    """The machine, the model server and the agent installs as stand-ins, so `status` runs offline."""
    from rich.console import Console

    from dreamference.context_engine import ContextEngine
    from dreamference.vllm_server import SandboxPrerequisite, VLLMServerManager

    monkeypatch.setattr(ctl, "rich_console", lambda: Console(width=200))
    monkeypatch.setattr(
        ctl,
        "detect_gb10_hardware",
        lambda: {
            "is_gb10": True,
            "gpu_name": "NVIDIA GB10",
            "driver_version": "580.95.05",
            "total_unified_memory_gb": 128,
            "used_memory_gb": 9,
            "available_memory_gb": 119,
            "arch": "aarch64",
        },
    )
    status = {
        "host": "http://localhost:8000",
        "healthy": healthy,
        "models": models,
        "pid": None,
        "loading_status": None,
    }
    monkeypatch.setattr(VLLMServerManager, "get_server_status", lambda self: status, raising=False)
    monkeypatch.setattr(ctl.VLLMServerManager, "get_server_status", lambda self: status)
    monkeypatch.setattr(ContextEngine, "load_index", lambda self: False)
    for installer, probe in ((CodexInstaller, "is_installed"),):
        monkeypatch.setattr(installer, probe, classmethod(lambda cls: True))
    monkeypatch.setattr(SandboxPrerequisite, "gate", classmethod(lambda cls, *a: True))
    (tmp_path / "d.toml").write_text('vllm_host = "http://localhost:8000"\n', encoding="utf-8")


def test_status_shows_the_server_online_with_its_models_or_offline_without_them(
    monkeypatch, tmp_path, capsys
):
    """The real `status`, against a stopped and a running model server."""
    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    _status_stubs(monkeypatch, tmp_path, healthy=False, models=[])
    ctl.DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "status"])
    stopped = capsys.readouterr().out
    assert "Offline (http://localhost:8000)" in stopped
    assert "None (vLLM idle)" in stopped
    assert "Online" not in stopped

    _status_stubs(monkeypatch, tmp_path, healthy=True, models=["qwen3.8-27b-nvfp4-dflash2"])
    ctl.DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "status"])
    running = capsys.readouterr().out
    assert "Online (http://localhost:8000)" in running
    assert "qwen3.8-27b-nvfp4-dflash2" in running
