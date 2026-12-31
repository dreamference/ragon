"""Tests for the release-asset model downloader, with the registry and network mocked."""

import errno
import hashlib
import io
import os
import shutil
import sys
import threading
from pathlib import Path
from unittest import mock

import pytest

from dreamference.hardware import release_asset_downloader as module
from dreamference.hardware.release_asset_downloader import ReleaseAssetDownloader as Dl
from dreamference.link_or_copy import hard_link_or_copy, link_or_copy

DATA = b"node-a payload"
SHA = hashlib.sha256(DATA).hexdigest()
URL = "https://example.invalid/node-a.bin"
SOURCE = {"revision": "rev1", "files": {"w.bin": {"url": URL, "sha256": SHA}}}


@pytest.fixture(autouse=True)
def _real_downloader(monkeypatch):
    real = sys.modules["conftest"]
    for name in ("ensure", "download", "_fetch"):
        monkeypatch.setattr(Dl, name, getattr(real, "REAL_RELEASE_" + name.strip("_").upper()))


class _Resp(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()


def _patch(tmp_path: Path, source=SOURCE):
    return (
        mock.patch.object(Dl, "folder", lambda repo: tmp_path / ("models--" + repo)),
        mock.patch.object(module.ModelMatrixRegistry, "get_release_source", return_value=source),
        mock.patch.object(module.ModelMatrixRegistry, "resolve_hf_repo", return_value="node-a"),
        mock.patch.object(Dl, "_say"),
    )


def _run(tmp_path, fn, *args, opener=None, source=SOURCE):
    p1, p2, p3, p4 = _patch(tmp_path, source)
    with p1, p2, p3, p4, mock.patch.object(module.urllib.request, "urlopen", opener):
        return fn(*args)


def test_folder_maps_repo_name(tmp_path):
    with mock.patch.object(module.ModelDownloader, "get_hf_cache_dir", return_value=tmp_path):
        assert Dl.folder("org/name") == tmp_path / "models--org--name"


def test_unknown_model_is_absent_and_not_downloaded(tmp_path):
    assert _run(tmp_path, Dl.is_present, "x", source=None) is False
    assert _run(tmp_path, Dl.download, "x", source=None) is False


def test_download_then_present_and_ensure_skips_network(tmp_path):
    opener = mock.Mock(side_effect=lambda *a, **k: _Resp(DATA))
    assert _run(tmp_path, Dl.download, "m", opener=opener) is True
    link = tmp_path / "models--node-a" / "snapshots" / "rev1" / "w.bin"
    assert link.read_bytes() == DATA
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert (link.parent.parent.parent / "blobs" / SHA).stat().st_mode & 0o777 == 0o644
    assert _run(tmp_path, Dl.is_present, "m") is True
    assert _run(tmp_path, Dl.ensure, "m", opener=opener) is True
    assert opener.call_count == 1
    link.unlink()
    assert _run(tmp_path, Dl.is_present, "m") is False


def test_download_without_the_symlink_privilege(tmp_path, no_symlinks):
    """Bug #1380: an ordinary Windows account may not make a symbolic link."""
    opener = mock.Mock(side_effect=lambda *a, **k: _Resp(DATA))
    assert _run(tmp_path, Dl.download, "m", opener=opener) is True
    snapshot = tmp_path / "models--node-a" / "snapshots" / "rev1"
    assert [path.name for path in snapshot.iterdir()] == ["w.bin"]
    assert (snapshot / "w.bin").samefile(tmp_path / "models--node-a" / "blobs" / SHA)
    assert _run(tmp_path, Dl.ensure, "m", opener=opener) is True
    assert opener.call_count == 1


def test_hash_mismatch_leaves_no_blob(tmp_path):
    opener = mock.Mock(side_effect=lambda *a, **k: _Resp(b"tampered"))
    assert _run(tmp_path, Dl.download, "m", opener=opener) is False
    blobs = tmp_path / "models--node-a" / "blobs"
    assert list(blobs.iterdir()) == []


def test_network_error_returns_false(tmp_path):
    opener = mock.Mock(side_effect=OSError("down"))
    assert _run(tmp_path, Dl.download, "m", opener=opener) is False
    assert list((tmp_path / "models--node-a" / "blobs").iterdir()) == []


def test_incomplete_read_returns_false(tmp_path):
    err = module.http.client.IncompleteRead(b"x")
    assert _run(tmp_path, Dl.download, "m", opener=mock.Mock(side_effect=err)) is False


def test_mkstemp_failure_returns_false(tmp_path):
    with mock.patch.object(module.tempfile, "mkstemp", side_effect=OSError("full")):
        assert _run(tmp_path, Dl.download, "m", opener=mock.Mock()) is False


@pytest.mark.parametrize("fails", ["the disk is full", "the start is stopped"])
def test_a_copy_that_does_not_finish_leaves_no_file_under_the_name(
    tmp_path, monkeypatch, no_symlinks, fails
):
    """#1380: without links a file is copied, and its name never holds part of it."""
    source, name = tmp_path / "blob", tmp_path / "snapshot" / "weights"
    source.write_bytes(b"x" * 4096)
    name.parent.mkdir()

    def not_linked(*_args, **_kwargs):
        raise OSError(errno.EXDEV, os.strerror(errno.EXDEV))

    def half(_source, target, **_kwargs):
        Path(target).write_bytes(b"x" * 100)
        if fails == "the start is stopped":
            raise KeyboardInterrupt
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))

    monkeypatch.setattr(os, "link", not_linked)
    with monkeypatch.context() as patch:
        patch.setattr(shutil, "copyfile", half)
        with pytest.raises((OSError, KeyboardInterrupt)) as raised:
            link_or_copy(name, source)
        if fails == "the disk is full":
            assert "neither linked nor copied" in str(raised.value)
    assert list(name.parent.iterdir()) == []
    link_or_copy(name, source)
    assert name.read_bytes() == source.read_bytes()


def test_two_copies_to_one_name_at_once_each_publish_a_whole_file(tmp_path, monkeypatch):
    """ragon-tracker#4060: the second copy runs from start to end while the first is half done."""
    source, name = tmp_path / "blob", tmp_path / "snapshot" / "weights"
    source.write_bytes(b"x" * 4096)
    other = tmp_path / "other"
    other.write_bytes(b"y" * 4096)
    name.parent.mkdir()
    half_done, go_on, raised = threading.Event(), threading.Event(), []

    def not_linked(*_args, **_kwargs):
        raise OSError(errno.EXDEV, os.strerror(errno.EXDEV))

    def slow(source_, target, **_kwargs):
        data = Path(source_).read_bytes()
        with Path(target).open("wb") as out:
            out.write(data[:100])
            out.flush()
            if threading.current_thread().name == "first":
                half_done.set()
                assert go_on.wait(10)
            out.write(data[100:])

    def first():
        try:
            hard_link_or_copy(name, source)
        except (AssertionError, OSError) as error:  # also what `slow` asserts
            raised.append(error)

    monkeypatch.setattr(os, "link", not_linked)
    monkeypatch.setattr(shutil, "copyfile", slow)
    worker = threading.Thread(target=first, name="first")
    worker.start()
    try:
        assert half_done.wait(10)
        assert not name.exists(), "half a copy has the public name"
        hard_link_or_copy(name, other)
        assert name.read_bytes() == other.read_bytes()
    finally:
        go_on.set()
        worker.join(10)
    assert not worker.is_alive()
    assert raised == [] and name.read_bytes() == source.read_bytes()
    assert list(name.parent.iterdir()) == [name]


def test_a_copy_whose_staging_name_is_taken_leaves_the_other_copy_whole(tmp_path, monkeypatch):
    """ragon-tracker#4060: the name is another copy's, half done; that one still publishes."""
    source, name = tmp_path / "blob", tmp_path / "snapshot" / "weights"
    source.write_bytes(b"x" * 4096)
    name.parent.mkdir()
    refused = []

    def not_linked(*_args, **_kwargs):
        raise OSError(errno.EXDEV, os.strerror(errno.EXDEV))

    real = shutil.copyfile

    def slow(source_, target, **_kwargs):
        real(source_, target)
        with pytest.raises(OSError, match="neither linked nor copied") as second:
            hard_link_or_copy(name, source)
        refused.append(second.value.errno)

    monkeypatch.setattr(os, "link", not_linked)
    monkeypatch.setattr(shutil, "copyfile", slow)
    monkeypatch.setattr("dreamference.link_or_copy.secrets.token_hex", lambda size: "e" * 2 * size)
    hard_link_or_copy(name, source)
    assert refused == [errno.EEXIST]
    assert name.read_bytes() == source.read_bytes() and list(name.parent.iterdir()) == [name]


def test_a_staging_file_that_cannot_be_made_removes_nothing(tmp_path, monkeypatch):
    """ragon-tracker#4060: Windows may say "denied" of a name that another copy holds open."""
    source, name = tmp_path / "blob", tmp_path / "snapshot" / "weights"
    source.write_bytes(b"x")
    name.parent.mkdir()
    theirs = name.with_name(f".{'e' * 16}.part")
    theirs.write_bytes(b"theirs")

    def denied(*_args, **_kwargs):
        raise PermissionError(errno.EACCES, os.strerror(errno.EACCES))

    monkeypatch.setattr(os, "link", denied)
    monkeypatch.setattr(Path, "touch", denied)
    monkeypatch.setattr("dreamference.link_or_copy.secrets.token_hex", lambda size: "e" * 2 * size)
    with pytest.raises(OSError, match="neither linked nor copied"):
        hard_link_or_copy(name, source)
    assert theirs.read_bytes() == b"theirs"
