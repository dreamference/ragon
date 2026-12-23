"""Tests for the release-asset model downloader, with the registry and network mocked."""

import hashlib
import io
import sys
from pathlib import Path
from unittest import mock

import pytest

from dreamference.hardware import release_asset_downloader as module
from dreamference.hardware.release_asset_downloader import ReleaseAssetDownloader as Dl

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
