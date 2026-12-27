"""Continue runner edge cases: config merging, unparseable user files and the server-down path.

Everything is mocked: no server, no VS Code and no home folder is touched.
"""

import json
import subprocess
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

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


def test_jsonc_migration_preserves_existing_backup(runner, tmp_path):
    settings = tmp_path / ".continue" / "config.json"
    settings.parent.mkdir()
    original = b'{\r\n  // local settings\r\n  "models": []\r\n}\r\n'
    settings.write_bytes(original)
    backup = settings.with_suffix(".json.bak")
    backup.write_bytes(b"previous settings")

    runner.ensure_continue_config()

    assert backup.read_bytes() == b"previous settings"
    assert original in [path.read_bytes() for path in settings.parent.glob("config.json.bak*")]
    assert json.loads(settings.read_bytes())["models"][0]["model"] == "example.invalid/node-a-27b"


def test_concurrent_jsonc_migrations_keep_both_backups(runner, tmp_path, monkeypatch):
    settings = tmp_path / ".continue" / "config.json"
    settings.parent.mkdir()
    original = b'{ // shared config\n"models": []}'
    settings.write_bytes(original)
    previous = settings.with_suffix(".json.bak")
    previous.write_bytes(b"previous settings")
    both_read = Barrier(2, timeout=10)
    save = runner._backup_config

    def save_together(path, content):
        both_read.wait()
        save(path, content)

    monkeypatch.setattr(runner, "_backup_config", save_together)
    with ThreadPoolExecutor(max_workers=2) as pool:
        launches = [pool.submit(runner.ensure_continue_config) for _ in range(2)]
        for launch in launches:
            assert launch.result() == settings

    assert previous.read_bytes() == b"previous settings"
    assert [path.read_bytes() for path in settings.parent.glob("config.json.bak.*")] == [
        original,
        original,
    ]
    assert json.loads(settings.read_bytes())["models"][0]["model"] == "example.invalid/node-a-27b"
