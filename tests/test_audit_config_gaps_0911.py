"""0.9.11 changes in audit and config that had no test: nested settings tables, key search,
the Windows lock path (run with a stand-in `msvcrt`), session stop and scratch-tree removal."""

from __future__ import annotations

import builtins
import json
import os
import stat
import subprocess
import sys
import types
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.audit import admin_audit, egress_audit
from dreamference.audit.admin_audit import AdminAudit, AuditEvent
from dreamference.config.admin_settings import SECTIONS, AdminSettings
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.host_mount_sources import HostMountSources

NOW = datetime(2026, 12, 1, 10, 0, 0, tzinfo=UTC)


def _event(**over):
    base = {
        "user": "ana",
        "user_id": "u-1",
        "client": "api",
        "origin": "lan",
        "node": "node-a",
        "action": "server.start",
        "risk": "change",
        "result": "ok",
    }
    base.update(over)
    return AuditEvent(**base)


# ---- admin_settings: the sidecars fields live in the nested table `sidecars.search` ----------


def test_sidecars_fields_are_stored_in_the_nested_search_table(tmp_path: Path):
    path = tmp_path / "config.toml"
    out = AdminSettings.set(
        "sidecars", {"searchGeneral": False, "searchCacheSeconds": 90}, path
    )
    assert "error" not in out
    data = ConfigFileStorageManager.load_config_dict(path)
    assert data["sidecars"]["search"] == {"general": False, "cache_seconds": 90}
    values = {f["name"]: f["value"] for f in AdminSettings.get("sidecars", path)["fields"]}
    assert values == {"searchGeneral": False, "searchVerticals": True, "searchCacheSeconds": 90}


def test_sidecars_defaults_apply_when_the_file_has_no_table(tmp_path: Path):
    got = AdminSettings.get("sidecars", tmp_path / "missing.toml")
    assert {f["name"]: f["value"] for f in got["fields"]} == {
        f.name: f.default for f in SECTIONS["sidecars"]
    }


def test_a_scalar_where_a_table_is_expected_is_refused_and_not_overwritten(tmp_path: Path):
    path = tmp_path / "config.toml"
    ConfigFileStorageManager.save_config_dict(path, {"sidecars": {"search": 5}})
    out = AdminSettings.set("sidecars", {"searchGeneral": False}, path)
    assert out["field"] == "searchGeneral" and "error" in out
    assert ConfigFileStorageManager.load_config_dict(path) == {"sidecars": {"search": 5}}
    # reading the same file falls back to the defaults instead of raising
    values = {f["name"]: f["value"] for f in AdminSettings.get("sidecars", path)["fields"]}
    assert values["searchCacheSeconds"] == 30


# ---- admin_audit: search by key id, the .lock file, the Windows lock path ---------------------


def test_search_who_matches_the_api_key_id(tmp_path: Path):
    audit = AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=lambda: NOW)
    audit.record(_event(via="apiKey", key="deploy-bot", job="j1"))
    audit.record(_event(job="j2"))
    assert [line["job"] for line in audit.search(who="deploy-bot")] == ["j1"]
    assert [line["job"] for line in audit.search(who="ana")] == ["j1", "j2"]


def test_a_lock_file_is_not_an_audit_file(tmp_path: Path):
    audit = AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=lambda: NOW)
    audit.record(_event())
    (tmp_path / "admin-audit.jsonl.lock").write_text("", encoding="utf-8")
    (tmp_path / "admin-audit.jsonl.prune").write_text("", encoding="utf-8")
    assert audit.files() == [audit.path]


@pytest.fixture
def windows_locking(monkeypatch):
    """Runs AdminAudit's Windows branch on POSIX: `os.name` check forced, `msvcrt` a recorder."""
    calls: list[int] = []
    fake = types.SimpleNamespace(
        LK_NBLCK=1,
        LK_UNLCK=0,
        locking=lambda fd, mode, nbytes: calls.append(mode),
    )
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr(admin_audit, "WINDOWS_OS", os.name)
    return calls


def test_the_windows_path_locks_a_side_file_and_appends(tmp_path: Path, windows_locking):
    audit = AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=lambda: NOW)
    audit.record(_event(job="a"))
    audit.record(_event(job="b"))
    # every lock is released before the next one is taken
    assert windows_locking[::2] == [1] * (len(windows_locking) // 2)
    assert windows_locking[1::2] == [0] * (len(windows_locking) // 2) and len(windows_locking) >= 4
    assert (tmp_path / "admin-audit.jsonl.lock").exists()
    lines = [json.loads(x) for x in audit.path.read_text(encoding="utf-8").splitlines()]
    assert [x["job"] for x in lines] == ["a", "b"]


def test_the_windows_path_still_rotates_when_the_file_is_full(tmp_path: Path, windows_locking):
    audit = AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=lambda: NOW, rotate_bytes=200)
    for index in range(6):
        audit.record(_event(job=f"j{index}"))
    assert len(audit.files()) > 1
    assert [line["job"] for line in audit.search()] == [f"j{index}" for index in range(6)]


def test_the_windows_lock_retries_while_another_process_holds_it(tmp_path: Path, monkeypatch):
    attempts: list[int] = []

    def locking(fd, mode, nbytes):
        attempts.append(mode)
        if mode == 1 and len(attempts) < 3:
            raise OSError("held")

    monkeypatch.setitem(
        sys.modules, "msvcrt", types.SimpleNamespace(LK_NBLCK=1, LK_UNLCK=0, locking=locking)
    )
    monkeypatch.setattr(admin_audit, "WINDOWS_OS", os.name)
    monkeypatch.setattr(admin_audit, "LOCK_RETRY_S", 0)
    audit = AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=lambda: NOW)
    audit.record(_event())
    assert attempts[:3] == [1, 1, 1] and attempts[-1] == 0


# ---- egress_audit: stopping a session process and removing the scratch tree on Windows --------


class _Proc:
    def __init__(self, stuck: int = 0) -> None:
        self.pid = 4242
        self.log: list[str] = []
        self.stuck = stuck

    def terminate(self):
        self.log.append("terminate")

    def kill(self):
        self.log.append("kill")

    def wait(self, timeout):
        self.log.append("wait")
        if self.stuck:
            self.stuck -= 1
            raise subprocess.TimeoutExpired("p", timeout)


def test_windows_stop_terminates_then_returns_when_it_exits(monkeypatch):
    monkeypatch.setattr(egress_audit, "WINDOWS_OS_NAME", os.name)
    proc = _Proc()
    egress_audit._stop_session_process(proc, 1)
    assert proc.log == ["terminate", "wait"]


def test_windows_stop_escalates_to_kill_when_terminate_is_ignored(monkeypatch):
    monkeypatch.setattr(egress_audit, "WINDOWS_OS_NAME", os.name)
    proc = _Proc(stuck=1)
    egress_audit._stop_session_process(proc, 1)
    assert proc.log == ["terminate", "wait", "kill", "wait"]


def test_posix_stop_signals_the_group_and_escalates(monkeypatch):
    monkeypatch.setattr(egress_audit, "WINDOWS_OS_NAME", "nt")
    sent: list[int] = []
    monkeypatch.setattr(egress_audit.os, "killpg", lambda pid, sig: sent.append(sig))
    proc = _Proc(stuck=1)
    egress_audit._stop_session_process(proc, 1)
    assert sent == [egress_audit.signal.SIGTERM, egress_audit.signal.SIGKILL]


def test_remove_work_dir_clears_read_only_files_on_windows(tmp_path: Path, monkeypatch):
    monkeypatch.setattr(egress_audit, "WINDOWS_OS_NAME", os.name)
    tree = tmp_path / "scratch"
    (tree / ".git" / "objects").mkdir(parents=True)
    obj = tree / ".git" / "objects" / "ab"
    obj.write_text("x", encoding="utf-8")
    obj.chmod(stat.S_IREAD)
    seen: list[str] = []
    real = Path.chmod

    def spy(self, mode, **kw):
        seen.append(self.name)
        return real(self, mode, **kw)

    monkeypatch.setattr(Path, "chmod", spy)
    egress_audit._remove_work_dir(str(tree))
    assert "ab" in seen and not tree.exists()


def test_remove_work_dir_ignores_a_missing_tree(tmp_path: Path):
    egress_audit._remove_work_dir(str(tmp_path / "nothing"))


# ---- host_mount_sources: a platform without pwd/grp gets a message, not an ImportError --------


def test_not_yours_message_without_pwd_and_grp(monkeypatch, tmp_path: Path):
    real = builtins.__import__

    def refuse(name, *args, **kw):
        if name in ("pwd", "grp"):
            raise ImportError(name)
        return real(name, *args, **kw)

    monkeypatch.setattr(builtins, "__import__", refuse)
    monkeypatch.setenv("USERNAME", "winuser")
    message = HostMountSources.not_yours_message(tmp_path)
    assert str(tmp_path) in message and "winuser" in message
    assert "chown" not in message
