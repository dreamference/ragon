"""Tests for `dreamference.hardware.adapter_base_digest`, the base-checkpoint digest.

The digest is `sha256` over the canonical listing of the base's weight and config files, one
line per file, `<sha256>  <path>`, sorted by path; weight files are hashed through their LFS
blob link, so the weights are never read.
"""

import hashlib
import json

from dreamference.hardware.adapter_base_digest import LFS_BLOB, AdapterBaseDigest

BLOB_A = "a" * 64
BLOB_B = "b" * 64


def make_snapshot(tmp_path):
    """A base snapshot: two LFS links, small files, and distractors."""
    snapshot = tmp_path / "node-a" / "rev1"
    snapshot.mkdir(parents=True)
    (snapshot / "model-00001-of-00002.safetensors").symlink_to(BLOB_A)
    (snapshot / "model-00002-of-00002.safetensors").symlink_to(BLOB_B)
    (snapshot / "config.json").write_text('{"arch": "example"}', encoding="utf-8")
    (snapshot / "tokenizer.json").write_text("{}", encoding="utf-8")
    (snapshot / "chat_template.jinja").write_text("{{ text }}", encoding="utf-8")
    (snapshot / "README.md").write_text("node-a @ example.invalid", encoding="utf-8")
    nested = snapshot / "sub"
    nested.mkdir()
    (nested / "notes.txt").write_text("ignored", encoding="utf-8")
    return snapshot


def test_listing_sorts_and_covers_only_covered_files(tmp_path):
    snapshot = make_snapshot(tmp_path)
    lines = AdapterBaseDigest.listing(snapshot, hashed=False)
    paths = [line.split("  ", 1)[1] for line in lines]
    assert paths == [
        "chat_template.jinja",
        "config.json",
        "model-00001-of-00002.safetensors",
        "model-00002-of-00002.safetensors",
        "tokenizer.json",
    ]
    assert all(line.startswith("-  ") for line in lines)


def test_file_hash_uses_blob_name_for_lfs_link(tmp_path):
    path = tmp_path / "weights.safetensors"
    path.symlink_to(BLOB_A)
    assert AdapterBaseDigest.file_hash(path) == BLOB_A
    assert LFS_BLOB.fullmatch(BLOB_B) is not None


def test_file_hash_reads_content_for_non_blob_links(tmp_path):
    other = tmp_path / "elsewhere"
    other.mkdir()
    target = other / "payload.bin"
    target.write_text("node-a", encoding="utf-8")
    link = tmp_path / "link.safetensors"
    link.symlink_to(target)
    assert AdapterBaseDigest.file_hash(link) == hashlib.sha256(b"node-a").hexdigest()


def test_file_hash_hashes_plain_file(tmp_path):
    path = tmp_path / "config.json"
    path.write_bytes(b"{}\n")  # bytes: write_text would turn the newline into CRLF on Windows
    assert AdapterBaseDigest.file_hash(path) == hashlib.sha256(b"{}\n").hexdigest()


def test_compute_is_stable_and_path_sensitive(tmp_path):
    snapshot = make_snapshot(tmp_path)
    digest = AdapterBaseDigest.compute(snapshot)
    assert (
        digest
        == "sha256:"
        + hashlib.sha256(
            ("\n".join(AdapterBaseDigest.listing(snapshot)) + "\n").encode("utf-8")
        ).hexdigest()
    )
    (snapshot / "tokenizer.json").unlink()
    assert AdapterBaseDigest.compute(snapshot) != digest


def test_of_caches_and_hits_on_second_call(tmp_path, monkeypatch):
    cache = tmp_path / "base-digests.json"
    monkeypatch.setattr(AdapterBaseDigest, "cache_path", classmethod(lambda cls: cache))
    snapshot = make_snapshot(tmp_path)
    names = "\n".join(
        line.split("  ", 1)[1] for line in AdapterBaseDigest.listing(snapshot, hashed=False)
    )
    key = f"node-a@rev1#{hashlib.sha256(names.encode('utf-8')).hexdigest()[:16]}"
    first = AdapterBaseDigest.of("node-a", "rev1", snapshot)
    stored = json.loads(cache.read_text(encoding="utf-8"))
    assert stored == {key: first}
    assert AdapterBaseDigest.of("node-a", "rev1", snapshot) == first


def test_of_recomputes_when_files_are_added(tmp_path):
    snapshot = make_snapshot(tmp_path)
    before = AdapterBaseDigest.of("node-a", "rev1", snapshot)
    (snapshot / "chat_template.html").write_text("{{ text }}", encoding="utf-8")
    after = AdapterBaseDigest.of("node-a", "rev1", snapshot)
    assert after != before


def test_read_cache_tolerates_missing_and_invalid(tmp_path, monkeypatch):
    cache = tmp_path / "base-digests.json"
    monkeypatch.setattr(AdapterBaseDigest, "cache_path", classmethod(lambda cls: cache))
    assert AdapterBaseDigest._read_cache() == {}
    cache.write_text("not json", encoding="utf-8")
    assert AdapterBaseDigest._read_cache() == {}
    cache.write_text("[1, 2]", encoding="utf-8")
    assert AdapterBaseDigest._read_cache() == {}
    cache.write_text('{"k": "sha256:x"}', encoding="utf-8")
    assert AdapterBaseDigest._read_cache() == {"k": "sha256:x"}


def test_write_cache_fails_closed(tmp_path, monkeypatch):
    # A cache path that is a directory makes `replace` raise IsADirectoryError;
    # `_write_cache` swallows the OSError and leaves the directory untouched.
    target = tmp_path / "base-digests.json"
    monkeypatch.setattr(AdapterBaseDigest, "cache_path", classmethod(lambda cls: target))
    target.mkdir()
    AdapterBaseDigest._write_cache({"k": "sha256:v"})
    assert target.is_dir() and not any(target.iterdir())
