"""Continue runner edge cases: config merging, unparseable user files and the server-down path.

Everything is mocked: no server, no VS Code and no home folder is touched.
"""

import errno
import json
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.config import DreamferenceConfig
from dreamference.runner import ContinueInstaller, ContinueRunner
from dreamference.runner.continue_runner import _say
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import VLLMServerManager


@pytest.fixture
def runner(tmp_path, monkeypatch):
    """A ContinueRunner whose home and server live in tmp_path."""
    monkeypatch.setattr("pathlib.Path.home", classmethod(lambda cls: tmp_path))
    monkeypatch.setattr(
        VLLMServerManager, "get_models", lambda self, timeout=2.0: ["example.invalid/node-a-27b"]
    )
    return ContinueRunner(config=DreamferenceConfig(vllm_host="http://node-a:8000/"))


def test_say_writes_one_line(capsys):
    _say("hello")
    assert capsys.readouterr().out == "hello\n"


def test_config_written_with_trailing_slash_stripped(runner):
    path = runner.ensure_continue_config()
    data = json.loads(path.read_text(encoding="utf-8"))
    assert data["models"][0]["apiBase"] == "http://node-a:8000/v1/"
    assert data["models"][0]["model"] == "example.invalid/node-a-27b"
    assert data["tabAutocompleteModel"]["model"] == data["models"][0]["model"]
    assert data["tabAutocompleteModel"]["apiBase"] == "http://node-a:8000/v1/"


def test_existing_user_keys_survive_and_models_are_replaced(runner, tmp_path):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    user_file.write_text(
        json.dumps({"models": [{"title": "old"}], "userKey": 42}), encoding="utf-8"
    )
    runner.ensure_continue_config()
    data = json.loads(user_file.read_text(encoding="utf-8"))
    assert data["userKey"] == 42
    assert len(data["models"]) == 1
    assert data["models"][0]["model"] == "example.invalid/node-a-27b"


def test_non_dict_file_is_replaced_but_backed_up(runner, tmp_path):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    user_file.write_text('["just", "a", "list"]', encoding="utf-8")
    runner.ensure_continue_config()
    data = json.loads(user_file.read_text(encoding="utf-8"))
    assert data["models"][0]["model"] == "example.invalid/node-a-27b"
    assert (tmp_path / ".continue" / "config.json.bak").read_text(
        encoding="utf-8"
    ) == '["just", "a", "list"]'


def test_unreadable_file_is_kept_and_backed_up(runner, tmp_path, monkeypatch):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    user_file.write_text("not json at all", encoding="utf-8")
    real_open = type(user_file).open

    def broken_open(path, *args, **kwargs):
        kwargs = dict(kwargs)
        mode = kwargs.get("mode", args[0] if args else "r")
        if "w" in str(mode):
            raise OSError("disk full")
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(type(user_file), "open", broken_open)
    with pytest.raises(OSError, match="disk full"):
        runner.ensure_continue_config()
    assert user_file.read_text(encoding="utf-8") == "not json at all"
    assert (tmp_path / ".continue" / "config.json.bak").read_text(
        encoding="utf-8"
    ) == "not json at all"


def _valid_user_file(tmp_path, padding=0):
    """A valid config.json with a key that is not ours, and its bytes."""
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    user_file.write_text(
        json.dumps({"models": [{"title": "old"}], "userKey": "kept" + "x" * padding}),
        encoding="utf-8",
    )
    return user_file, user_file.read_bytes()


def test_failed_write_preserves_valid_settings(runner, tmp_path, monkeypatch):
    """Bug #4825: a full disk after the output is open must not cost the user their settings."""
    user_file, before = _valid_user_file(tmp_path)

    def disk_full_midway(data, handle, **kwargs):
        handle.write('{"models": [')
        handle.flush()
        raise OSError(errno.ENOSPC, "No space left on device")

    monkeypatch.setattr(json, "dump", disk_full_midway)
    with pytest.raises(OSError, match="No space left"):
        runner.ensure_continue_config()
    assert user_file.read_bytes() == before
    assert [entry.name for entry in user_file.parent.iterdir()] == ["config.json"]


@pytest.mark.skipif(sys.platform == "win32", reason="needs a file size limit of the system")
def test_write_refused_by_the_system_preserves_valid_settings(runner, tmp_path):
    """Bug #4825 with a real failed write: the system stops the file at 1024 bytes."""
    import resource

    user_file, before = _valid_user_file(tmp_path, padding=8192)
    soft, hard = resource.getrlimit(resource.RLIMIT_FSIZE)
    resource.setrlimit(resource.RLIMIT_FSIZE, (1024, hard))
    try:
        with pytest.raises(OSError) as failure:
            runner.ensure_continue_config()
    finally:
        resource.setrlimit(resource.RLIMIT_FSIZE, (soft, hard))
    assert failure.value.errno == errno.EFBIG
    assert user_file.read_bytes() == before
    assert [entry.name for entry in user_file.parent.iterdir()] == ["config.json"]


def test_failed_replace_preserves_valid_settings(runner, tmp_path, monkeypatch):
    user_file, before = _valid_user_file(tmp_path)

    def refused(self, target):
        raise PermissionError("in use")

    monkeypatch.setattr(Path, "replace", refused)
    with pytest.raises(PermissionError, match="in use"):
        runner.ensure_continue_config()
    assert user_file.read_bytes() == before
    assert [entry.name for entry in user_file.parent.iterdir()] == ["config.json"]


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX file modes and symlinks")
def test_rewrite_keeps_the_mode_and_the_symlink(runner, tmp_path):
    user_file, _ = _valid_user_file(tmp_path)
    dotfiles = tmp_path / "dotfiles"
    dotfiles.mkdir()
    target = user_file.rename(dotfiles / "continue.json")
    target.chmod(0o600)
    user_file.symlink_to(target)
    runner.ensure_continue_config()
    assert user_file.is_symlink()
    assert stat.S_IMODE(target.stat().st_mode) == 0o600
    data = json.loads(target.read_text(encoding="utf-8"))
    assert data["userKey"] == "kept"
    assert data["models"][0]["model"] == "example.invalid/node-a-27b"


def test_read_only_file_is_still_refused(runner, tmp_path):
    user_file, before = _valid_user_file(tmp_path)
    user_file.chmod(0o444)
    try:
        with pytest.raises(PermissionError):
            runner.ensure_continue_config()
    finally:
        user_file.chmod(0o644)
    assert user_file.read_bytes() == before


def test_session_returns_1_when_the_server_stays_down(runner, monkeypatch, capsys):
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: False)
    monkeypatch.setattr(VLLMReadinessWaiter, "wait_for_vllm", lambda self, **kwargs: False)
    assert runner.run_session() == 1
    assert "❌" not in capsys.readouterr().out


def test_session_returns_1_when_vscode_is_missing(runner, monkeypatch, capsys):
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: True)
    monkeypatch.setattr(ContinueInstaller, "is_vscode_installed", classmethod(lambda cls: False))
    assert runner.run_session() == 1
    out = capsys.readouterr().out
    assert "❌" in out and "💡" in out


def test_session_returns_vscode_exit_code_and_installs(runner, monkeypatch, tmp_path, capsys):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: True)
    installed = []
    monkeypatch.setattr(ContinueInstaller, "is_vscode_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ContinueInstaller,
        "install_continue_if_missing",
        classmethod(lambda cls: installed.append(1) or True),
    )
    monkeypatch.setattr(ContinueInstaller, "get_vscode_executable", classmethod(lambda cls: "code"))
    launched = []
    monkeypatch.setattr(subprocess, "call", lambda cmd: launched.append(cmd) or 3)
    assert runner.run_session(prompt="p") == 3
    assert installed == [1]
    assert launched == [["code", str(tmp_path)]]
    assert "✅" in capsys.readouterr().out


def test_session_returns_1_when_vscode_binary_disappears(runner, monkeypatch, capsys):
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: True)
    monkeypatch.setattr(ContinueInstaller, "is_vscode_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ContinueInstaller, "install_continue_if_missing", classmethod(lambda cls: True)
    )
    monkeypatch.setattr(ContinueInstaller, "get_vscode_executable", classmethod(lambda cls: None))
    assert runner.run_session() == 1
    assert "❌ Failed to launch" in capsys.readouterr().out
