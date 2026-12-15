"""The W3 voice corpus builder and its committed manifest (rel11-w-linref)."""

import hashlib
import json
import struct
import sys
import wave
from pathlib import Path

import pytest

W3 = Path(__file__).parent / "data" / "sidecar_conformance" / "w3"
sys.path.insert(0, str(W3))
import w3_corpus  # noqa: E402

MANIFEST = json.loads((W3 / "librispeech-test-clean-manifest.json").read_text())


def test_the_wav_conversion_follows_the_documented_convention(tmp_path):
    wav = w3_corpus.pcm16_wav([0.0, 1.0, -1.0, 0.5, -0.5, 2.0, 0.99999])
    path = tmp_path / "a.wav"
    path.write_bytes(wav)
    with wave.open(str(path)) as reader:
        assert (reader.getnchannels(), reader.getsampwidth(), reader.getframerate()) == (1, 2, 16000)
        frames = reader.readframes(reader.getnframes())
    assert len(wav) == 44 + len(frames)
    assert list(struct.unpack("<7h", frames)) == [0, 32767, -32767, 16383, -16383, 32767, 32766]


def _synthetic_tree(root, count):
    reads = {}
    for n in range(count):
        speaker, chapter = f"{100 + n % 7}", f"{n % 3}"
        folder = root / speaker / chapter
        folder.mkdir(parents=True, exist_ok=True)
        uid = f"{speaker}-{chapter}-{n:04d}"
        (folder / f"{uid}.flac").write_bytes(f"flac{n}".encode())
        with (folder / f"{speaker}-{chapter}.trans.txt").open("a") as handle:
            handle.write(f"{uid} WORDS NUMBER {n}\n")
        reads[folder / f"{uid}.flac"] = [((n + i) % 20 - 10) / 10.0 for i in range(16000 * 3)]
    return reads


def test_build_draws_name_free_utterances_and_records_the_digest_bytes(tmp_path, monkeypatch):
    root, out = tmp_path / "tc", tmp_path / "out"
    reads = _synthetic_tree(root, 160)
    banned = sorted(path.stem for path in list(reads)[:5])
    monkeypatch.setattr(w3_corpus, "EXCLUDED", frozenset(banned))
    manifest = w3_corpus.build(root, out, read_audio=lambda path: (reads[path], 16000))
    ids = [u["id"] for u in manifest["utterances"]]
    assert len(ids) == len(set(ids)) == 100 and not set(ids) & set(banned)
    first = manifest["utterances"][0]
    wav = (out / "wav" / f"{first['id']}.wav").read_bytes()
    assert first["sha256"] == hashlib.sha256(wav).hexdigest()
    flac = next(p for p in reads if p.stem == first["id"])
    assert first["source_flac_sha256"] == hashlib.sha256(flac.read_bytes()).hexdigest()
    assert manifest["convention"] == w3_corpus.CONVENTION
    for clip in manifest["clips"]:
        data = (out / "wav" / f"{clip['name']}.wav").read_bytes()
        assert clip["sha256"] == hashlib.sha256(data).hexdigest()
        assert len(data) == 44 + clip["seconds"] * 16000 * 2 and not set(clip["from"]) & (set(ids) | set(banned))
    assert json.loads((out / "manifest.json").read_text()) == manifest


def test_the_committed_manifest_is_complete_and_name_free_by_construction():
    ids = [u["id"] for u in MANIFEST["utterances"]]
    assert len(ids) == len(set(ids)) == 100
    assert not set(ids) & w3_corpus.EXCLUDED
    for clip in MANIFEST["clips"]:
        assert not set(clip["from"]) & (w3_corpus.EXCLUDED | set(ids))
    for field in [u["sha256"] for u in MANIFEST["utterances"]] + [u["source_flac_sha256"] for u in MANIFEST["utterances"]]:
        assert len(field) == 64 and int(field, 16) >= 0
    assert MANIFEST["convention"] == w3_corpus.CONVENTION
