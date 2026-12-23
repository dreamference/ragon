"""How the adapter installer fetches a snapshot and removes one it no longer needs.

A missing library or a failed download is a refusal that names the repository and commit, never
a half-written path; the removal goes through the hub's cache API and touches only the one
revision of the one repository, and a cache it cannot scan is left alone.
"""

import hashlib
import json
import shutil
import sys
import threading
import types
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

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


class _Endpoint(BaseHTTPRequestHandler):
    """The Hub's HTTP interface for one repository at one commit, on a local folder."""

    def log_message(self, *args):
        """Keeps the test output free of request lines."""

    def _send(self, code, body=b"", **headers):
        self.send_response(code)
        for key, value in headers.items():
            self.send_header(key.replace("_", "-"), value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        path = unquote(urlsplit(self.path).path)
        self.server.requested.append(path)
        files = {file.name: file.read_bytes() for file in self.server.source.iterdir()}
        oids = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
        name = path.removeprefix(f"/{ADAPTER_REPO}/resolve/{PINNED}/")
        if path == f"/api/models/{ADAPTER_REPO}/revision/{PINNED}":
            info = {
                "id": ADAPTER_REPO,
                "sha": PINNED,
                "siblings": [{"rfilename": n} for n in files],
            }
            self._send(200, json.dumps(info).encode(), Content_Type="application/json")
        elif path.startswith(f"/api/models/{ADAPTER_REPO}/tree/{PINNED}"):
            tree = [
                {"type": "file", "path": n, "size": len(data), "oid": oids[n]}
                for n, data in files.items()
            ]
            self._send(200, json.dumps(tree).encode(), Content_Type="application/json")
        elif name in files:
            self._send(200, files[name], ETag=f'"{oids[name]}"', X_Repo_Commit=PINNED)
        else:
            self._send(404, b"{}", X_Error_Code="RevisionNotFound")


@pytest.fixture
def endpoint(monkeypatch, tmp_path):
    """The real `huggingface_hub`, pointed at a loopback Hub and an empty cache."""
    constants = pytest.importorskip("huggingface_hub.constants")
    cache = tmp_path / "hub-cache"
    monkeypatch.setenv("HF_HUB_CACHE", str(cache))
    with ThreadingHTTPServer(("127.0.0.1", 0), _Endpoint) as server:
        server.source = tmp_path / "published"
        server.requested = []
        # The library reads its environment once, when it is imported.
        address = f"http://127.0.0.1:{server.server_port}"
        monkeypatch.setattr(constants, "ENDPOINT", address)
        monkeypatch.setattr(
            constants,
            "HUGGINGFACE_CO_URL_TEMPLATE",
            address + "/{repo_id}/resolve/{revision}/{filename}",
        )
        monkeypatch.setattr(constants, "HF_HUB_CACHE", str(cache))
        monkeypatch.setattr(constants, "HF_HUB_OFFLINE", False)
        monkeypatch.setenv("NO_PROXY", "127.0.0.1")
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


@pytest.mark.usefixtures("session_keys")
def test_the_real_library_installs_the_pinned_snapshot_and_verify_refuses_a_flipped_byte(
    request, endpoint
):
    manifest = make_adapter(endpoint.source, request.getfixturevalue("keys"))
    request.getfixturevalue("catalogued")(manifest)
    entry = AdapterInstaller.install("rust", None, served(base_snapshot()))
    weights = AdapterInstaller.folder_of(entry) / "adapter_model.safetensors"
    assert weights.parent.name == PINNED
    assert weights.read_bytes() == (endpoint.source / weights.name).read_bytes()
    assert f"/{ADAPTER_REPO}/resolve/{PINNED}/{weights.name}" in endpoint.requested
    assert AdapterInstaller.verify(entry, served(base_snapshot())) is None
    _flip_one_byte(weights)
    assert "does not match" in (AdapterInstaller.verify(entry, served(base_snapshot())) or "")


@pytest.mark.usefixtures("session_keys")
def test_a_flipped_byte_the_real_library_downloads_stops_the_install(request, endpoint):
    manifest = make_adapter(endpoint.source, request.getfixturevalue("keys"))
    request.getfixturevalue("catalogued")(manifest)
    _flip_one_byte(endpoint.source / "adapter_model.safetensors")
    with pytest.raises(ValueError, match=r"adapter_model\.safetensors does not match"):
        AdapterInstaller.install("rust", None, served(base_snapshot()))
    assert f"/{ADAPTER_REPO}/resolve/{PINNED}/adapter_model.safetensors" in endpoint.requested
    assert AdapterStore.entries() == {}
    assert not AdapterStore.path().exists()
