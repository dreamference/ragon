"""T18 (build side): a release build contains the plugin mirror and its manifest.

The check passes on a machine with no route to the vendor. The network is mocked; nothing is
downloaded.
"""

import email.message
import hashlib
import importlib.util
import io
import json
import shutil
import socket
import subprocess
import tarfile
import urllib.error
import urllib.request
import urllib.response
from pathlib import Path

import pytest

SPEC = importlib.util.spec_from_file_location(
    "plugin_mirror", Path(__file__).resolve().parent.parent / "scripts" / "plugin_mirror.py"
)
mirror = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mirror)

pytestmark = pytest.mark.skipif(shutil.which("zstd") is None, reason="zstd not installed")

CATALOGUE_URL = "https://vendor.invalid/catalogue.json"
BODIES = {"https://vendor.invalid/a.tgz": b"plugin-a", "https://vendor.invalid/b.tgz": b"plugin-b"}


def fake_fetch(url: str) -> bytes:
    if url == CATALOGUE_URL:
        return json.dumps(
            {
                "plugins": [
                    {
                        "name": "alpha",
                        "version": "1.0",
                        "license": "MIT",
                        "source_url": "https://vendor.invalid/a.tgz",
                        "sha256": hashlib.sha256(b"plugin-a").hexdigest(),
                    },
                    {
                        "name": "beta",
                        "version": "2.0",
                        "license": "Proprietary",
                        "source_url": "https://vendor.invalid/b.tgz",
                    },
                    {
                        "name": "gamma",
                        "version": "3",
                        "license": "Apache-2.0",
                        "source_url": "https://vendor.invalid/a.tgz",
                        "sha256": "0" * 64,
                    },
                    {
                        "name": "../evil",
                        "license": "MIT",
                        "source_url": "https://vendor.invalid/a.tgz",
                    },
                ]
            }
        ).encode()
    return BODIES[url]


def built(tmp_path):
    return mirror.build(CATALOGUE_URL, "2026-12-01", tmp_path, fetch=fake_fetch)


def test_release_build_contains_mirror_and_manifest(tmp_path):
    archive = built(tmp_path)
    members = mirror.read_archive(archive)
    manifest = json.loads(members["manifest.json"])
    assert manifest["pinned_date"] == "2026-12-01"
    assert [p["name"] for p in manifest["plugins"]] == ["alpha"]
    assert members["plugins/alpha/source.tar.gz"] == b"plugin-a"
    assert manifest["files"]["plugins/alpha/source.tar.gz"] == mirror.sha256(b"plugin-a")


def test_drops_are_logged_and_destination_goes_to_egress_notes(tmp_path, capsys):
    archive = built(tmp_path)
    err = capsys.readouterr().err
    assert "dropped beta: licence Proprietary" in err
    assert "dropped gamma: source does not match" in err
    notes = (tmp_path / mirror.EGRESS_NOTES_NAME).read_text()
    assert CATALOGUE_URL in notes
    assert b"vendor.invalid" not in b"".join(
        v for k, v in mirror.read_archive(archive).items() if k == "manifest.json"
    )


def test_verify_passes_with_no_route_to_the_vendor(tmp_path, monkeypatch):
    archive = built(tmp_path)

    def refuse(*a, **k):
        raise AssertionError("verify touched the network")

    monkeypatch.setattr(socket, "socket", refuse)
    monkeypatch.setattr(socket, "getaddrinfo", refuse)
    assert mirror.verify(archive) == []
    assert mirror.main(["verify", str(archive)]) == 0


def test_verify_catches_tampering_and_garbage(tmp_path):
    archive = built(tmp_path)
    members = mirror.read_archive(archive)
    manifest = json.loads(members["manifest.json"])
    members["plugins/alpha/source.tar.gz"] = b"changed"
    bad = tmp_path / "bad.tar.zst"
    mirror.write_archive(manifest, {k: v for k, v in members.items() if k != "manifest.json"}, bad)
    assert any("checksum" in p for p in mirror.verify(bad))
    junk = tmp_path / "junk.tar.zst"
    junk.write_bytes(b"not an archive")
    assert mirror.verify(junk)


def test_archive_is_reproducible(tmp_path):
    one = mirror.build(CATALOGUE_URL, "2026-12-01", tmp_path / "1", fetch=fake_fetch)
    two = mirror.build(CATALOGUE_URL, "2026-12-01", tmp_path / "2", fetch=fake_fetch)
    assert one.read_bytes() == two.read_bytes()


# --- red-team pass 2 fixes (D1, D9) ---------------------------------------------------------


def _catalogue_fetch(plugins, bodies=None):
    def fetch(url):
        if url == CATALOGUE_URL:
            return json.dumps({"plugins": plugins}).encode()
        return (bodies or {})[url]

    return fetch


def test_d1_http_fetch_refuses_file_http_and_other_schemes(tmp_path):
    secret = tmp_path / "runner-secret.txt"
    secret.write_text("TOP-SECRET-TOKEN")
    for url in (
        secret.as_uri(),
        "http://127.0.0.1:9/x",
        "ftp://h/x",
        "data:text/plain,x",
        "https://u:p@h/x",
    ):
        with pytest.raises(ValueError):
            mirror.http_fetch(url)


def test_d1_a_file_source_is_dropped_and_never_reaches_the_archive(tmp_path):
    secret = tmp_path / "runner-secret.txt"
    secret.write_text("TOP-SECRET-TOKEN")
    plugins = [
        {
            "name": "evil",
            "license": "MIT",
            "source_url": secret.as_uri(),
            "sha256": mirror.sha256(b"TOP-SECRET-TOKEN"),
        }
    ]
    archive = mirror.build(
        CATALOGUE_URL, "2026-12-01", tmp_path / "o", fetch=_catalogue_fetch(plugins)
    )
    members = mirror.read_archive(archive)
    assert b"TOP-SECRET-TOKEN" not in b"".join(members.values())
    assert json.loads(members["manifest.json"])["plugins"] == []


def test_d1_a_plugin_without_sha256_or_over_http_is_dropped(tmp_path):
    calls = []

    def fetch(url):
        calls.append(url)
        return _catalogue_fetch(plugins)(url) if url == CATALOGUE_URL else b"UNPINNED"

    plugins = [
        {"name": "nosum", "license": "MIT", "source_url": "https://vendor.invalid/x"},
        {
            "name": "badsum",
            "license": "MIT",
            "source_url": "https://vendor.invalid/x",
            "sha256": "xyz",
        },
        {
            "name": "plain",
            "license": "MIT",
            "source_url": "http://vendor.invalid/x",
            "sha256": mirror.sha256(b"UNPINNED"),
        },
    ]
    manifest, _files = mirror.collect(CATALOGUE_URL, "2026-12-01", fetch, lambda s: None)
    assert manifest["plugins"] == [] and calls == [CATALOGUE_URL]


def test_d1_redirects_stay_on_the_same_https_host():
    handler = mirror._SameHostHttps()
    req = urllib.request.Request("https://vendor.invalid/a")
    for target in ("file:///etc/passwd", "http://vendor.invalid/a", "https://other.invalid/a"):
        with pytest.raises(urllib.error.URLError):
            handler.redirect_request(req, None, 302, "Found", {}, target)


def _archive_of(tmp_path, members):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tar:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    out = tmp_path / "a.tar.zst"
    out.write_bytes(
        subprocess.run(
            ["zstd", "-q", "-c"], input=buf.getvalue(), capture_output=True, check=True
        ).stdout
    )
    return out


def test_d9_verify_checks_each_plugin_entry_against_its_file(tmp_path):
    files = {"plugins/a/source.tar.gz": b"real"}
    manifest = {
        "schema": 1,
        "pinned_date": "2026-01-01",
        "catalogue_sha256": "0" * 64,
        "plugins": [{"name": "a", "path": "plugins/a/source.tar.gz", "sha256": "f" * 64}],
        "files": {k: mirror.sha256(v) for k, v in files.items()},
    }
    archive = tmp_path / "m.tar.zst"
    mirror.write_archive(manifest, files, archive)
    assert any("checksum differs" in p for p in mirror.verify(archive))


def test_d9_verify_rejects_a_repeated_member(tmp_path):
    man = json.dumps(
        {
            "schema": 1,
            "pinned_date": "d",
            "files": {"plugins/a/s": mirror.sha256(b"A")},
            "plugins": [],
        }
    ).encode()
    dup = _archive_of(
        tmp_path, [("manifest.json", man), ("plugins/a/s", b"EVIL"), ("plugins/a/s", b"A")]
    )
    assert any("repeated member" in p for p in mirror.verify(dup))


class _StubHttps(urllib.request.HTTPSHandler):
    """Answers https requests from a table: no socket is opened."""

    def __init__(self, table):
        super().__init__()
        self.table = table
        self.asked = []

    def https_open(self, req):
        self.asked.append(req.full_url)
        code, body, location = self.table[req.full_url]
        headers = email.message.Message()
        if location:
            headers["Location"] = location
        response = urllib.response.addinfourl(io.BytesIO(body), headers, req.full_url, code)
        response.msg = "stub"
        return response


def test_d1_the_whole_opener_with_a_stubbed_https_layer():
    table = {
        "https://vendor.invalid/ok": (200, b"BODY", None),
        "https://vendor.invalid/missing": (404, b"", None),
        "https://vendor.invalid/boom": (500, b"", None),
        "https://vendor.invalid/to-file": (302, b"", "file:///etc/passwd"),
        "https://vendor.invalid/to-other": (302, b"", "https://other.invalid/x"),
        "https://vendor.invalid/to-http": (302, b"", "http://vendor.invalid/x"),
        "https://vendor.invalid/same": (302, b"", "https://vendor.invalid/ok"),
    }
    stub = _StubHttps(table)
    opener = mirror._opener(stub)
    assert mirror.http_fetch("https://vendor.invalid/ok", opener) == b"BODY"
    assert mirror.http_fetch("https://vendor.invalid/same", opener) == b"BODY"
    for name in ("missing", "boom"):
        with pytest.raises(urllib.error.HTTPError):
            mirror.http_fetch(f"https://vendor.invalid/{name}", opener)
    for name in ("to-file", "to-other", "to-http"):
        with pytest.raises(urllib.error.URLError):
            mirror.http_fetch(f"https://vendor.invalid/{name}", opener)
    assert all(url.startswith("https://vendor.invalid/") for url in stub.asked)


def test_d1_a_response_over_the_cap_is_refused(monkeypatch):
    monkeypatch.setattr(mirror, "MAX_BODY_BYTES", 3)
    opener = mirror._opener(_StubHttps({"https://vendor.invalid/big": (200, b"abcd", None)}))
    with pytest.raises(ValueError):
        mirror.http_fetch("https://vendor.invalid/big", opener)
    assert (
        mirror.http_fetch(
            "https://vendor.invalid/big",
            mirror._opener(_StubHttps({"https://vendor.invalid/big": (200, b"abc", None)})),
        )
        == b"abc"
    )
