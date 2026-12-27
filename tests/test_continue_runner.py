"""Continue runner edge cases: config merging, unparseable user files and the server-down path.

Everything is mocked: no server, no VS Code and no home folder is touched.
"""

import concurrent.futures
import json
import subprocess
import threading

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


def test_jsonc_migration_preserves_existing_backup(runner, tmp_path):
    continue_dir = tmp_path / ".continue"
    continue_dir.mkdir(parents=True)
    first_backup = b'{\n  "saved": "original-backup",\n  "apiKey": "keep-first"\n}\n'
    second_jsonc = b'{\n  // valid Continue JSONC with comment\n  "customKey": "keep-second"\n}\n'
    third_jsonc = b'{\n  /* third JSONC config */\n  "customKey": "keep-third"\n}\n'
    (continue_dir / "config.json.bak").write_bytes(first_backup)
    (continue_dir / "config.json").write_bytes(second_jsonc)

    runner.ensure_continue_config()

    assert (continue_dir / "config.json.bak").read_bytes() == first_backup
    assert (continue_dir / "config.json.bak.1").read_bytes() == second_jsonc
    active = json.loads((continue_dir / "config.json").read_text(encoding="utf-8"))
    assert active["models"][0]["model"] == "example.invalid/node-a-27b"

    (continue_dir / "config.json").write_bytes(third_jsonc)
    runner.ensure_continue_config()

    assert (continue_dir / "config.json.bak").read_bytes() == first_backup
    assert (continue_dir / "config.json.bak.1").read_bytes() == second_jsonc
    assert (continue_dir / "config.json.bak.2").read_bytes() == third_jsonc


def test_concurrent_jsonc_migrations_preserve_backups_and_write_valid_config(runner, tmp_path):
    continue_dir = tmp_path / ".continue"
    continue_dir.mkdir(parents=True)
    first_backup = b'{\n  "saved": "original-backup"\n}\n'
    incoming_jsonc = b'{\n  // concurrent JSONC launch\n  "userSetting": true\n}\n'
    (continue_dir / "config.json.bak").write_bytes(first_backup)
    (continue_dir / "config.json").write_bytes(incoming_jsonc)

    workers = 4
    barrier = threading.Barrier(workers)

    def launch() -> None:
        barrier.wait(timeout=5.0)
        runner.ensure_continue_config()

    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(launch) for _ in range(workers)]
        for future in futures:
            future.result()

    assert (continue_dir / "config.json.bak").read_bytes() == first_backup
    extra_backups = sorted(continue_dir.glob("config.json.bak.*"))
    assert extra_backups
    assert any(path.read_bytes() == incoming_jsonc for path in extra_backups)
    assert all(path.read_bytes() == incoming_jsonc for path in extra_backups)
    assert not list(continue_dir.glob("*.tmp"))
    active = json.loads((continue_dir / "config.json").read_text(encoding="utf-8"))
    assert active["models"][0]["model"] == "example.invalid/node-a-27b"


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
