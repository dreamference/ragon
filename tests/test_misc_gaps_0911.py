"""Gap tests for 0.9.11: nested admin settings tables, issue-gate paths and lock, Windows branches."""

from __future__ import annotations

import os
import socket
from pathlib import Path
from unittest import mock

from dreamference.config import AdminSettings
from dreamference.config import host_mount_sources
from dreamference.config.host_mount_sources import HostMountSources
from dreamference.mcp_server.request_deadline import RequestDeadline
from dreamference.swe_bench import swe_bench_issue_gate
from dreamference.swe_bench.swe_bench_issue_gate import SweBenchIssueGate


def test_nested_table_settings_round_trip_under_sidecars_search(tmp_path: Path) -> None:
    path = tmp_path / "config.toml"
    out = AdminSettings.set(
        "sidecars", {"searchGeneral": False, "searchCacheSeconds": 90}, path
    )
    assert "error" not in out
    text = path.read_text(encoding="utf-8")
    assert "[sidecars.search]" in text or "[sidecars]" in text
    got = {f["name"]: f["value"] for f in AdminSettings.get("sidecars", path)["fields"]}
    assert got["searchGeneral"] is False
    assert got["searchCacheSeconds"] == 90
    assert got["searchVerticals"] is True  # untouched keeps its default


def test_nested_table_defaults_when_no_file(tmp_path: Path) -> None:
    got = {f["name"]: f["value"] for f in AdminSettings.get("sidecars", tmp_path / "none.toml")["fields"]}
    assert got == {"searchGeneral": True, "searchVerticals": True, "searchCacheSeconds": 30}


def test_nested_table_blocked_by_a_scalar_is_refused_and_nothing_written(tmp_path: Path) -> None:
    path = tmp_path / "config.toml"
    path.write_text("[sidecars]\nsearch = 5\n", encoding="utf-8")
    before = path.read_text(encoding="utf-8")
    out = AdminSettings.set("sidecars", {"searchGeneral": False}, path)
    assert out.get("field") == "searchGeneral" and "error" in out
    assert path.read_text(encoding="utf-8") == before
    # reading through the same scalar falls back to the default instead of raising
    got = {f["name"]: f["value"] for f in AdminSettings.get("sidecars", path)["fields"]}
    assert got["searchGeneral"] is True


def test_nested_cache_seconds_range_is_enforced(tmp_path: Path) -> None:
    out = AdminSettings.set("sidecars", {"searchCacheSeconds": 121}, tmp_path / "c.toml")
    assert "error" in out and out["field"] == "searchCacheSeconds"


def test_repository_file_returns_forward_slashes(tmp_path: Path) -> None:
    (tmp_path / "pkg").mkdir()
    (tmp_path / "pkg" / "a.py").write_text("x", encoding="utf-8")
    got = SweBenchIssueGate.repository_file("pkg/a.py", str(tmp_path), str(tmp_path))
    assert got == "pkg/a.py"
    assert SweBenchIssueGate.repository_file("pkg/missing.py", str(tmp_path), str(tmp_path)) is None


def test_words_rewrites_windows_drive_paths_only_on_nt() -> None:
    cmd = r"cat C:\repo\src\a.py"
    with mock.patch.object(swe_bench_issue_gate.os, "name", "nt"):
        assert SweBenchIssueGate.words(cmd) == ["cat", "C:/repo/src/a.py"]
    with mock.patch.object(swe_bench_issue_gate.os, "name", "posix"):
        assert SweBenchIssueGate.words(cmd) == ["cat", "C:reposrca.py"]


def test_windows_drive_regex_stops_at_shell_metacharacters() -> None:
    m = swe_bench_issue_gate.WIN_DRIVE_PATH.search(r"type C:\a\b.txt|more")
    assert m is not None and m.group(0) == r"C:\a\b.txt"


def test_locked_state_acquires_then_releases_the_lock(tmp_path: Path) -> None:
    calls: list[bool] = []
    with mock.patch.object(
        SweBenchIssueGate, "_lock_file", classmethod(lambda cls, h, acquire: calls.append(acquire))
    ):
        try:
            with SweBenchIssueGate._locked_state(tmp_path):
                assert calls == [True]
                raise RuntimeError("boom")
        except RuntimeError:
            pass
    assert calls == [True, False]


def test_not_yours_message_without_pwd_names_the_environment_user(tmp_path: Path) -> None:
    real = __import__
    def fake(name, *a, **k):
        if name in ("pwd", "grp"):
            raise ImportError(name)
        return real(name, *a, **k)
    with mock.patch("builtins.__import__", fake), mock.patch.dict(
        os.environ, {"USERNAME": "winuser"}
    ):
        msg = HostMountSources.not_yours_message(tmp_path)
    assert "winuser" in msg and str(tmp_path) in msg and "chown" not in msg


def test_volume_source_keeps_a_windows_drive_prefix() -> None:
    split = host_mount_sources._split_volume_source
    assert split(r"C:\data:/mnt") == r"C:\data"
    assert split("C:/data") == "C:/data"
    assert split("/srv/x:/mnt:ro") == "/srv/x"
    assert split("namedvol:/mnt") == "namedvol"
    assert host_mount_sources._is_host_source(r"\\server\share")
    assert not host_mount_sources._is_host_source("namedvol")
    assert not host_mount_sources._is_host_source("rel/path")


def test_shut_on_windows_closes_the_original_socket_too() -> None:
    a, b = socket.socketpair()
    dup = a.dup()
    with mock.patch("dreamference.mcp_server.request_deadline.os.name", "nt"):
        RequestDeadline._shut(dup, a)
    assert dup.fileno() == -1
    assert a.fileno() == -1
    b.close()
