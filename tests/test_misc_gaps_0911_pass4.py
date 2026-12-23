"""The scratch's Windows code path (link-free component walk), run on any host."""

import os

import pytest

from dreamference.swe_bench import swe_bench_scratch as module
from dreamference.swe_bench.swe_bench_scratch import SweBenchScratch


@pytest.fixture
def windows(monkeypatch):
    """Makes the scratch take its Windows branches (NT equals this host's os.name)."""
    monkeypatch.setattr(module, "NT", os.name)


@pytest.mark.parametrize(
    "relative", ["C:/x", "a/../b", "..", "/abs", "dir/na:me", "\\\\srv\\share\\f", ""]
)
def test_windows_parts_refuse_drives_parents_and_streams(windows, relative):
    with pytest.raises(ValueError):
        SweBenchScratch.parts(relative)


def test_windows_parts_split_backslash_names(windows):
    assert SweBenchScratch.parts("a\\b/c.txt") == ["a", "b", "c.txt"]


def test_windows_write_then_read_round_trip_creates_directories(windows, tmp_path):
    SweBenchScratch.write_text(tmp_path, "sub/deep/out.txt", "héllo\n")
    assert SweBenchScratch.read_text(tmp_path, "sub/deep/out.txt") == "héllo\n"
    assert not [p for p in (tmp_path / "sub" / "deep").iterdir() if p.name.endswith(".tmp")]


def test_windows_read_refuses_a_link_leaf_and_a_link_directory(windows, tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "secret").write_text("k")
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    (scratch / "leaf").symlink_to(outside / "secret")
    (scratch / "dirlink").symlink_to(outside, target_is_directory=True)
    with pytest.raises(OSError):
        SweBenchScratch.open(scratch, "leaf")
    with pytest.raises(OSError):
        SweBenchScratch.open(scratch, "dirlink/secret")


def test_windows_read_refuses_a_directory_and_a_missing_file(windows, tmp_path):
    (tmp_path / "d").mkdir()
    with pytest.raises(OSError):
        SweBenchScratch.open(tmp_path, "d")
    with pytest.raises(FileNotFoundError):
        SweBenchScratch.open(tmp_path, "nope")


def test_windows_write_through_a_link_directory_is_refused(windows, tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    (scratch / "dirlink").symlink_to(outside, target_is_directory=True)
    with pytest.raises(OSError):
        SweBenchScratch.write_text(scratch, "dirlink/x.txt", "pwn")
    assert not (outside / "x.txt").exists()


def test_windows_write_cleans_staging_file_when_replace_fails(windows, tmp_path, monkeypatch):
    def boom(staging, target):
        raise PermissionError("locked")

    monkeypatch.setattr(SweBenchScratch, "_replace_windows", boom)
    with pytest.raises(PermissionError):
        SweBenchScratch.write_text(tmp_path, "f.txt", "x")
    assert list(tmp_path.iterdir()) == []


def test_windows_replace_removes_a_link_at_the_leaf_after_permission_error(tmp_path, monkeypatch):
    target = tmp_path / "t"
    target.symlink_to(tmp_path)
    staging = tmp_path / "s"
    staging.write_text("new")
    real = type(staging).replace
    calls = []

    def flaky(self, dest):
        calls.append(1)
        if len(calls) == 1:
            raise PermissionError("link")
        return real(self, dest)

    monkeypatch.setattr(type(staging), "replace", flaky)
    SweBenchScratch._replace_windows(staging, target)
    assert target.read_text() == "new" and not target.is_symlink()


def test_windows_replace_reraises_when_the_target_is_not_a_link(tmp_path, monkeypatch):
    staging = tmp_path / "s"
    staging.write_text("x")

    def deny(self, dest):
        raise PermissionError("busy")

    monkeypatch.setattr(type(staging), "replace", deny)
    with pytest.raises(PermissionError):
        SweBenchScratch._replace_windows(staging, tmp_path / "plain")


def test_windows_files_lists_recursively_and_skips_links(windows, tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "leak.txt").write_text("x")
    scratch = tmp_path / "scratch"
    (scratch / "a" / "b").mkdir(parents=True)
    (scratch / "a" / "one.txt").write_text("1")
    (scratch / "a" / "b" / "two.txt").write_text("2")
    (scratch / "a" / "skip.log").write_text("3")
    (scratch / "a" / "link").symlink_to(outside, target_is_directory=True)
    assert SweBenchScratch.files(scratch, "a", "*.txt", True) == ["a/b/two.txt", "a/one.txt"]
    assert SweBenchScratch.files(scratch, "a", "*.txt", False) == ["a/one.txt"]


def test_windows_files_of_a_link_or_missing_directory_is_empty(windows, tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    scratch = tmp_path / "scratch"
    scratch.mkdir()
    (scratch / "link").symlink_to(outside, target_is_directory=True)
    assert SweBenchScratch.files(scratch, "link", "*", True) == []
    assert SweBenchScratch.files(scratch, "missing", "*", True) == []


def test_windows_directory_descriptor_calls_are_not_implemented(windows, tmp_path):
    with pytest.raises(NotImplementedError):
        SweBenchScratch.open_directory(tmp_path, [])
