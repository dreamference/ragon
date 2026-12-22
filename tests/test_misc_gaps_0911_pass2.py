"""Windows branches of the scratch and the log sink, run on any host by presenting os.name as nt."""

import os
from pathlib import Path
from unittest import mock

import pytest

from dreamference.config.log_file_sink import LogFileSink
from dreamference.swe_bench.swe_bench_scratch import SweBenchScratch


@pytest.fixture
def as_windows():
    with mock.patch.object(os, "name", "nt"):
        yield


@pytest.mark.parametrize(
    "bad", ["", "..", "a/../b", "/abs", "C:/x", "a/b:stream", "\\root", "a\\..\\b"]
)
def test_windows_parts_refuses_escapes(as_windows, bad) -> None:
    with pytest.raises(ValueError):
        SweBenchScratch.parts(bad)


def test_windows_parts_accepts_backslash_and_slash(as_windows) -> None:
    assert SweBenchScratch.parts("a/b.txt") == ["a", "b.txt"]
    assert SweBenchScratch.parts("a\\b.txt") == ["a", "b.txt"]


def test_windows_dir_fd_helpers_are_not_implemented(as_windows, tmp_path: Path) -> None:
    with pytest.raises(NotImplementedError):
        SweBenchScratch.open_directory(tmp_path, [])
    with pytest.raises(NotImplementedError):
        SweBenchScratch.make_directory(0, "x")


def test_windows_write_then_open_round_trip(as_windows, tmp_path: Path) -> None:
    SweBenchScratch.write_text(tmp_path, "d/e/f.txt", "héllo")
    with SweBenchScratch.open(tmp_path, "d/e/f.txt") as handle:
        assert handle.read() == "héllo".encode()
    assert [p.name for p in (tmp_path / "d" / "e").iterdir()] == ["f.txt"]  # no staging left


def test_windows_open_refuses_a_link_leaf_and_a_link_directory(as_windows, tmp_path: Path) -> None:
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "secret").write_text("k")
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    (scratch / "leaf").symlink_to(outside / "secret")
    (scratch / "dir").symlink_to(outside, target_is_directory=True)
    with pytest.raises(OSError):
        SweBenchScratch.open(scratch, "leaf")
    with pytest.raises(OSError):
        SweBenchScratch.open(scratch, "dir/secret")
    with pytest.raises(OSError):
        SweBenchScratch.write_text(scratch, "dir/new", "x")
    assert not (outside / "new").exists()


def test_windows_open_refuses_a_directory_as_a_file(as_windows, tmp_path: Path) -> None:
    (tmp_path / "sub").mkdir()
    with pytest.raises(OSError):
        SweBenchScratch.open(tmp_path, "sub")


def test_windows_write_removes_staging_when_the_replace_fails(as_windows, tmp_path: Path) -> None:
    with (
        mock.patch.object(
            SweBenchScratch, "_replace_windows", side_effect=PermissionError("locked")
        ),
        pytest.raises(PermissionError),
    ):
        SweBenchScratch.write_text(tmp_path, "f.txt", "x")
    assert list(tmp_path.iterdir()) == []


def test_windows_replace_unlinks_a_link_target_on_permission_error(tmp_path: Path) -> None:
    real = tmp_path / "real"
    real.mkdir()
    target = tmp_path / "t"
    target.symlink_to(real, target_is_directory=True)
    staging = tmp_path / "s"
    staging.write_text("new")
    original = Path.replace
    calls = []

    def flaky(self, dest):
        calls.append(1)
        if len(calls) == 1:
            raise PermissionError("dir link")
        return original(self, dest)

    with mock.patch.object(Path, "replace", flaky):
        SweBenchScratch._replace_windows(staging, target)
    assert target.read_text() == "new" and real.is_dir()


def test_windows_replace_reraises_for_a_plain_target(tmp_path: Path) -> None:
    staging = tmp_path / "s"
    staging.write_text("x")
    with (
        mock.patch.object(Path, "replace", side_effect=PermissionError("busy")),
        pytest.raises(PermissionError),
    ):
        SweBenchScratch._replace_windows(staging, tmp_path / "plain")


def test_windows_files_lists_without_entering_links(as_windows, tmp_path: Path) -> None:
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "leak.log").write_text("x")
    scratch = tmp_path / "scratch"
    (scratch / "d" / "sub").mkdir(parents=True)
    (scratch / "d" / "a.log").write_text("1")
    (scratch / "d" / "b.txt").write_text("2")
    (scratch / "d" / "sub" / "c.log").write_text("3")
    (scratch / "d" / "link").symlink_to(outside, target_is_directory=True)
    assert SweBenchScratch.files(scratch, "d", "*.log") == ["d/a.log"]
    assert SweBenchScratch.files(scratch, "d", "*.log", recursive=True) == [
        "d/a.log",
        "d/sub/c.log",
    ]


def test_windows_files_is_empty_for_a_bad_or_missing_directory(as_windows, tmp_path: Path) -> None:
    assert SweBenchScratch.files(tmp_path, "nope", "*") == []
    assert SweBenchScratch.files(tmp_path, "../x", "*") == []


def test_log_sink_on_windows_closes_before_rotating(tmp_path: Path) -> None:
    sink = LogFileSink(tmp_path, "comp", max_bytes=10)
    (tmp_path / "comp.log").write_text("x" * 20)
    order: list[str] = []
    with (
        mock.patch.object(os, "name", "nt"),
        mock.patch.object(LogFileSink, "close", lambda self: order.append("close")),
        mock.patch.object(LogFileSink, "_shift", lambda self: order.append("shift")),
        mock.patch.object(LogFileSink, "_open", lambda self: order.append("open")),
    ):
        assert sink.rotate() is True
    assert order == ["close", "shift", "open"]


def test_log_sink_on_posix_does_not_close_before_shifting(tmp_path: Path) -> None:
    sink = LogFileSink(tmp_path, "comp", max_bytes=10)
    (tmp_path / "comp.log").write_text("x" * 20)
    order: list[str] = []
    with (
        mock.patch.object(os, "name", "posix"),
        mock.patch.object(LogFileSink, "close", lambda self: order.append("close")),
        mock.patch.object(LogFileSink, "_shift", lambda self: order.append("shift")),
        mock.patch.object(LogFileSink, "_open", lambda self: order.append("open")),
    ):
        assert sink.rotate() is True
    assert order == ["shift", "open"]


def test_log_sink_open_on_windows_uses_the_handle_opener(tmp_path: Path) -> None:
    real = os.open(tmp_path / "w.log", os.O_WRONLY | os.O_CREAT)
    sink = LogFileSink(tmp_path, "comp")
    with (
        mock.patch.object(os, "name", "nt"),
        mock.patch.object(LogFileSink, "_open_windows", return_value=real) as opener,
    ):
        sink._open()
    opener.assert_called_once()
    sink.close()
