"""T18 (build side): a release build contains the plugin mirror and its manifest.

The check passes on a machine with no route to the vendor. The network is mocked; nothing is
downloaded.
"""

import importlib.util
import json
import shutil
import socket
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
