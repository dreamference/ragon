"""Tests for 0.9.11 error paths of the scratch's Windows walk and the request deadline's targets."""

from __future__ import annotations

import os
import socket
from pathlib import Path

import pytest

from dreamference.mcp_server.request_deadline import RequestDeadline
from dreamference.swe_bench import swe_bench_scratch as module
from dreamference.swe_bench.swe_bench_scratch import SweBenchScratch


@pytest.fixture
def windows(monkeypatch):
    """Makes the scratch take its Windows branches on this host."""
    monkeypatch.setattr(module, "NT", os.name)


def test_resolve_directory_refuses_a_root_that_is_not_a_directory(tmp_path: Path) -> None:
    root = tmp_path / "file"
    root.write_text("x")
    with pytest.raises(NotADirectoryError):
        SweBenchScratch._resolve_directory(root, ["a"])


def test_resolve_directory_refuses_a_file_in_the_middle_of_the_path(tmp_path: Path) -> None:
    (tmp_path / "a").write_text("x")
    with pytest.raises(NotADirectoryError):
        SweBenchScratch._resolve_directory(tmp_path, ["a", "b"])
    with pytest.raises(FileNotFoundError):
        SweBenchScratch._resolve_directory(tmp_path, ["missing"])


def test_resolve_directory_create_makes_each_missing_part_and_accepts_existing(
    tmp_path: Path,
) -> None:
    (tmp_path / "a").mkdir()
    got = SweBenchScratch._resolve_directory(tmp_path, ["a", "b", "c"], create=True)
    assert got == tmp_path / "a" / "b" / "c" and got.is_dir()


def test_windows_files_filters_by_pattern_and_stays_flat_unless_recursive(
    windows, tmp_path: Path
) -> None:
    (tmp_path / "d" / "sub").mkdir(parents=True)
    (tmp_path / "d" / "a.py").write_text("")
    (tmp_path / "d" / "b.txt").write_text("")
    (tmp_path / "d" / "sub" / "c.py").write_text("")
    assert SweBenchScratch.files(tmp_path, "d", "*.py") == ["d/a.py"]
    assert SweBenchScratch.files(tmp_path, "d", "*.py", recursive=True) == [
        "d/a.py",
        "d/sub/c.py",
    ]
    assert SweBenchScratch.files(tmp_path, "d", "*.rs", recursive=True) == []


def test_is_entry_directory_falls_back_when_the_entry_cannot_be_stat(tmp_path: Path) -> None:
    class Entry:
        def __init__(self, link: bool) -> None:
            self.link = link

        def is_dir(self) -> bool:
            raise OSError("boom")

        def is_symlink(self) -> bool:
            return self.link

        def is_junction(self) -> bool:
            return False

    assert SweBenchScratch._is_entry_directory(Entry(False)) is True  # type: ignore[arg-type]
    assert SweBenchScratch._is_entry_directory(Entry(True)) is False  # type: ignore[arg-type]


def test_exit_forgets_the_targets_so_a_late_expiry_touches_nothing() -> None:
    a, b = socket.socketpair()
    try:
        deadline = RequestDeadline(60)
        with deadline:
            deadline.attach(a)
            assert deadline._targets == [a]
        assert deadline._targets == [] and deadline._sockets == []
        deadline._expire()
        assert deadline.expired.is_set()
        assert a.fileno() != -1  # the original socket stayed open
    finally:
        a.close()
        b.close()
