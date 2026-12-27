"""Continue runner edge cases: config merging, unparseable user files and the server-down path.

Everything is mocked: no server, no VS Code and no home folder is touched.
"""

import errno
import json
import os
import shutil
import stat
import subprocess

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


class _QuotaExceededHandle:
    def __init__(self, inner, *, fail_on: str) -> None:
        self._inner = inner
        self._fail_on = fail_on
        self._failed = False

    def __enter__(self):
        self._inner.__enter__()
        return self

    def __exit__(self, exc_type, exc, tb) -> bool:
        self._inner.__exit__(exc_type, exc, tb)
        if not self._failed and exc_type is None:
            self._fail()
        return False

    def _fail(self) -> None:
        self._failed = True
        raise OSError(errno.ENOSPC, "No space left on device")

    def write(self, text: str) -> int:
        if self._fail_on == "write":
            self._inner.write(text[:10])
            self._inner.flush()
            self._fail()
        return len(text)

    def flush(self) -> None:
        self._fail()

    def fileno(self) -> int:
        return self._inner.fileno()


def _install_enospc_after_open(monkeypatch, path_cls, *, fail_on: str) -> None:
    real_open = path_cls.open

    def enospc_open(path, *args, **kwargs):
        handle = real_open(path, *args, **kwargs)
        file_mode = kwargs.get("mode", args[0] if args else "r")
        if "w" in str(file_mode):
            return _QuotaExceededHandle(handle, fail_on=fail_on)
        return handle

    monkeypatch.setattr(path_cls, "open", enospc_open)


@pytest.mark.parametrize("fail_on", ["write", "flush", "fsync"])
def test_failed_write_preserves_valid_settings(runner, tmp_path, monkeypatch, fail_on):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    original_bytes = (
        b'{\n    "allowAnonymousTelemetry": false,\n'
        b'    "models": [{"title": "old"}],\n'
        b'    "userKey": 42\n}\n'
    )
    user_file.write_bytes(original_bytes)
    if os.name != "nt":
        user_file.chmod(0o640)
    if fail_on == "fsync":
        monkeypatch.setattr(
            os,
            "fsync",
            lambda _fd: (_ for _ in ()).throw(OSError(errno.ENOSPC, "Disk quota exceeded")),
        )
    else:
        _install_enospc_after_open(monkeypatch, type(user_file), fail_on=fail_on)

    with pytest.raises(OSError) as exc_info:
        runner.ensure_continue_config()

    assert exc_info.value.errno == errno.ENOSPC
    assert user_file.read_bytes() == original_bytes
    assert json.loads(user_file.read_text(encoding="utf-8"))["userKey"] == 42
    if os.name != "nt":
        assert stat.S_IMODE(user_file.stat().st_mode) == 0o640
    assert [entry.name for entry in user_file.parent.iterdir()] == ["config.json"]


def test_successful_merge_preserves_existing_permissions(runner, tmp_path):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    user_file.write_text(
        json.dumps({"models": [{"title": "old"}], "userKey": 42}), encoding="utf-8"
    )
    if os.name != "nt":
        user_file.chmod(0o640)

    runner.ensure_continue_config()

    data = json.loads(user_file.read_text(encoding="utf-8"))
    assert data["userKey"] == 42
    assert data["models"][0]["model"] == "example.invalid/node-a-27b"
    if os.name != "nt":
        assert stat.S_IMODE(user_file.stat().st_mode) == 0o640
    assert [entry.name for entry in user_file.parent.iterdir()] == ["config.json"]


def test_failed_backup_preserves_unparseable_file_and_previous_backup(
    runner, tmp_path, monkeypatch
):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    backup_file = tmp_path / ".continue" / "config.json.bak"
    user_file.write_text("// newest comments\n", encoding="utf-8")
    backup_file.write_text("// older backup\n", encoding="utf-8")

    def enospc_copy2(_src, dst, *args, **kwargs):
        type(user_file)(dst).write_bytes(b"// part")
        raise OSError(errno.ENOSPC, "No space left on device")

    monkeypatch.setattr(shutil, "copy2", enospc_copy2)

    with pytest.raises(OSError) as exc_info:
        runner.ensure_continue_config()

    assert exc_info.value.errno == errno.ENOSPC
    assert user_file.read_text(encoding="utf-8") == "// newest comments\n"
    assert backup_file.read_text(encoding="utf-8") == "// older backup\n"
    assert sorted(entry.name for entry in user_file.parent.iterdir()) == [
        "config.json",
        "config.json.bak",
    ]


def test_failed_write_in_run_session_preserves_valid_settings(runner, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    original_bytes = b'{\n  "customCommands": [{"name": "check"}],\n  "userKey": 42\n}\n'
    user_file.write_bytes(original_bytes)
    monkeypatch.setattr(VLLMServerManager, "check_health", lambda self: True)
    monkeypatch.setattr(ContinueInstaller, "is_vscode_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ContinueInstaller, "install_continue_if_missing", classmethod(lambda cls: True)
    )
    monkeypatch.setattr(ContinueInstaller, "get_vscode_executable", classmethod(lambda cls: "code"))
    launched = []
    monkeypatch.setattr(subprocess, "call", lambda cmd: launched.append(cmd) or 0)
    _install_enospc_after_open(monkeypatch, type(user_file), fail_on="flush")

    with pytest.raises(OSError) as exc_info:
        runner.run_session(prompt="check")

    assert exc_info.value.errno == errno.ENOSPC
    assert launched == []
    assert user_file.read_bytes() == original_bytes
    assert json.loads(user_file.read_text(encoding="utf-8"))["userKey"] == 42


def test_failed_write_after_open_preserves_unparseable_file(runner, tmp_path, monkeypatch):
    user_file = tmp_path / ".continue" / "config.json"
    user_file.parent.mkdir(parents=True)
    original = '{\n  // user comment\n  "userKey": 42\n}\n'
    user_file.write_text(original, encoding="utf-8")
    _install_enospc_after_open(monkeypatch, type(user_file), fail_on="write")

    with pytest.raises(OSError) as exc_info:
        runner.ensure_continue_config()

    assert exc_info.value.errno == errno.ENOSPC
    assert user_file.read_text(encoding="utf-8") == original
    assert (tmp_path / ".continue" / "config.json.bak").read_text(encoding="utf-8") == original
    assert sorted(entry.name for entry in user_file.parent.iterdir()) == [
        "config.json",
        "config.json.bak",
    ]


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
