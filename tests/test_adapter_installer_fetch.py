"""How the adapter installer fetches a snapshot and removes one it no longer needs.

A missing library or a failed download is a refusal that names the repository and commit, never
a half-written path; the removal goes through the hub's cache API and touches only the one
revision of the one repository, and a cache it cannot scan is left alone.
"""

import shutil
import sys
import types

import pytest

from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.model_downloader import ModelDownloader
from tests.test_adapters import (  # noqa: F401  (fixtures)
    ADAPTER_REPO,
    base_snapshot,
    catalogued,
    keys,
    make_adapter,
    served,
    session_keys,
)
from tests.test_adapters import (
    COMMIT as PINNED,
)

COMMIT = "0123456789abcdef0123456789abcdef01234567"


def _hub(monkeypatch, **functions):
    monkeypatch.setitem(sys.modules, "huggingface_hub", types.SimpleNamespace(**functions))


def test_without_the_library_the_fetch_is_refused(monkeypatch):
    monkeypatch.setitem(sys.modules, "huggingface_hub", None)
    with pytest.raises(ValueError, match="huggingface_hub is not installed"):
        AdapterInstaller.fetch("org/adapter", COMMIT, ["adapter.safetensors"], None)


@pytest.mark.parametrize("error", [OSError("disk full"), ValueError("revision not found")])
def test_a_failed_download_is_refused_with_the_repository_and_commit(monkeypatch, error):
    def snapshot_download(**kwargs):
        raise error

    _hub(monkeypatch, snapshot_download=snapshot_download)
    with pytest.raises(ValueError) as refused:
        AdapterInstaller.fetch("org/adapter", COMMIT, ["adapter.safetensors"], None)
    assert str(refused.value) == f"the download from org/adapter@0123456789ab failed ({error})"


def test_a_download_fetches_only_the_named_files_at_the_commit(monkeypatch, tmp_path):
    calls = []

    def snapshot_download(**kwargs):
        calls.append(kwargs)
        return str(tmp_path / "snapshot")

    _hub(monkeypatch, snapshot_download=snapshot_download)
    folder = AdapterInstaller.fetch("org/adapter", COMMIT, ["adapter.safetensors"], "secret")
    assert folder == tmp_path / "snapshot"
    assert calls == [
        {
            "repo_id": "org/adapter",
            "revision": COMMIT,
            "allow_patterns": ["adapter.safetensors"],
            "token": "secret",
        }
    ]


class _Cache:
    def __init__(self, repos):
        self.repos = repos
        self.deleted = []

    def delete_revisions(self, *revisions):
        self.deleted.append(revisions)
        return types.SimpleNamespace(execute=lambda: self.deleted.append("executed"))


def _repo(repo_id, *commits):
    revisions = [types.SimpleNamespace(commit_hash=commit) for commit in commits]
    return types.SimpleNamespace(repo_id=repo_id, revisions=revisions)


@pytest.fixture
def cache(monkeypatch, tmp_path):
    monkeypatch.setattr(ModelDownloader, "get_hf_cache_dir", classmethod(lambda cls: tmp_path))
    found = _Cache(
        [
            _repo("org/adapter", COMMIT, "f" * 40),
            _repo("org/other", COMMIT),
        ]
    )
    scanned = []

    def scan_cache_dir(path):
        scanned.append(path)
        return found

    _hub(monkeypatch, scan_cache_dir=scan_cache_dir)
    found.scanned = scanned
    return found


def test_only_the_one_revision_of_the_one_repository_is_deleted(cache, tmp_path):
    AdapterInstaller.delete_snapshot("org/adapter", COMMIT)
    assert cache.scanned == [tmp_path]
    assert cache.deleted == [(COMMIT,), "executed"]


@pytest.mark.parametrize(("repo", "commit"), [("org/adapter", "e" * 40), ("org/missing", COMMIT)])
def test_without_a_matching_revision_nothing_is_deleted(cache, repo, commit):
    AdapterInstaller.delete_snapshot(repo, commit)
    assert cache.deleted == []


@pytest.mark.parametrize("error", [OSError("unreadable"), ValueError("not a cache")])
def test_a_cache_that_cannot_be_scanned_is_left_alone(monkeypatch, error):
    def scan_cache_dir(path):
        raise error

    _hub(monkeypatch, scan_cache_dir=scan_cache_dir)
    assert AdapterInstaller.delete_snapshot("org/adapter", COMMIT) is None


def test_without_the_library_nothing_is_deleted(monkeypatch):
    monkeypatch.setitem(sys.modules, "huggingface_hub", None)
    assert AdapterInstaller.delete_snapshot("org/adapter", COMMIT) is None


class Hub:
    """A revision-selecting local hub: it serves a folder only for the exact (repository, commit)."""

    def __init__(self, source):
        self.source = source
        self.revisions = {(ADAPTER_REPO, PINNED): source}
        self.calls = []

    def snapshot_download(self, repo_id, revision, allow_patterns, token):
        self.calls.append((repo_id, revision))
        source = self.revisions.get((repo_id, revision))
        if source is None:
            raise ValueError(f"revision {revision} of {repo_id} not found")
        snapshot = (
            ModelDownloader.get_hf_cache_dir()
            / f"models--{repo_id.replace('/', '--')}"
            / "snapshots"
            / revision
        )
        snapshot.mkdir(parents=True, exist_ok=True)
        for name in allow_patterns:
            if (source / name).is_file():
                shutil.copyfile(source / name, snapshot / name)
        return str(snapshot)


@pytest.fixture
def hub(tmp_path, monkeypatch):
    """A local folder standing in for the hub: the real `fetch` runs on a fake `snapshot_download`.

    Like the library with `allow_patterns`, it copies only the named files of the repository into
    the hub cache's snapshot folder, and only at the revision it holds.
    """
    fake = Hub(tmp_path / "hub")
    _hub(monkeypatch, snapshot_download=fake.snapshot_download)
    return fake


def _flip_one_byte(path):
    data = bytearray(path.read_bytes())
    data[-1] ^= 0x01
    path.write_bytes(bytes(data))


@pytest.mark.usefixtures("session_keys")
def test_a_flipped_byte_in_a_fetched_snapshot_stops_the_install_and_leaves_the_store_empty(
    request, hub
):
    request.getfixturevalue("catalogued")(make_adapter(hub.source, request.getfixturevalue("keys")))
    _flip_one_byte(hub.source / "adapter_model.safetensors")
    with pytest.raises(ValueError, match=r"adapter_model\.safetensors does not match"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert AdapterStore.entries() == {}
    assert not AdapterStore.path().exists()


@pytest.mark.usefixtures("session_keys")
def test_a_flipped_byte_in_an_installed_snapshot_is_refused_by_verify(request, hub):
    request.getfixturevalue("catalogued")(make_adapter(hub.source, request.getfixturevalue("keys")))
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert AdapterInstaller.verify(entry, served(base_snapshot())) is None
    _flip_one_byte(AdapterInstaller.folder_of(entry) / "adapter_model.safetensors")
    problem = AdapterInstaller.verify(entry, served(base_snapshot()))
    assert problem is not None and "does not match" in problem


@pytest.mark.usefixtures("session_keys")
def test_both_fetches_of_an_install_use_the_catalogues_pinned_revision(request, hub):
    request.getfixturevalue("catalogued")(make_adapter(hub.source, request.getfixturevalue("keys")))
    AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert hub.calls == [(ADAPTER_REPO, PINNED)] * 2


@pytest.mark.usefixtures("session_keys")
def test_a_revision_the_hub_does_not_hold_is_refused_and_installs_nothing(request, hub):
    request.getfixturevalue("catalogued")(make_adapter(hub.source, request.getfixturevalue("keys")))
    hub.revisions = {(ADAPTER_REPO, "f" * 40): hub.source}
    with pytest.raises(ValueError, match=r"download from .* failed"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert hub.calls == [(ADAPTER_REPO, PINNED)]
    assert AdapterStore.entries() == {}
    assert not AdapterStore.path().exists()


@pytest.mark.usefixtures("session_keys")
def test_verify_refuses_a_flipped_byte_and_keeps_the_installed_record_as_it_was(request, hub):
    request.getfixturevalue("catalogued")(make_adapter(hub.source, request.getfixturevalue("keys")))
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    before = AdapterStore.path().read_bytes()
    _flip_one_byte(AdapterInstaller.folder_of(entry) / "adapter_model.safetensors")
    assert "does not match" in (AdapterInstaller.verify(entry, served(base_snapshot())) or "")
    assert AdapterStore.path().read_bytes() == before
    assert AdapterStore.entries() == {"rust": entry}
