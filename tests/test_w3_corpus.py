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

MANIFEST = json.loads((W3 / "librispeech-test-clean-manifest.json").read_text(encoding="utf-8"))


def test_the_wav_conversion_follows_the_documented_convention(tmp_path):
    wav = w3_corpus.pcm16_wav([0.0, 1.0, -1.0, 0.5, -0.5, 2.0, 0.99999])
    path = tmp_path / "a.wav"
    path.write_bytes(wav)
    with wave.open(str(path)) as reader:
        assert (reader.getnchannels(), reader.getsampwidth(), reader.getframerate()) == (
            1,
            2,
            16000,
        )
        frames = reader.readframes(reader.getnframes())
    assert len(wav) == 44 + len(frames)
    assert list(struct.unpack("<7h", frames)) == [0, 32767, -32767, 16383, -16383, 32767, 32766]


def _hash(word):
    return hashlib.sha256(word.lower().encode()).hexdigest()


def _synthetic_tree(root, ids):
    reads = {}
    for n, uid in enumerate(ids):
        speaker, chapter, _ = uid.split("-")
        folder = root / speaker / chapter
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"{uid}.flac").write_bytes(f"flac{n}".encode())
        with (folder / f"{speaker}-{chapter}.trans.txt").open("a", encoding="utf-8") as handle:
            handle.write(f"{uid} WORDS NUMBER {n}\n")
        reads[folder / f"{uid}.flac"] = [((n + i) % 20 - 10) / 10.0 for i in range(16000 * 3)]
    return reads


def test_build_draws_exactly_the_audited_ids_and_records_the_digest_bytes(tmp_path):
    root, out = tmp_path / "tc", tmp_path / "out"
    reads = _synthetic_tree(
        root, list(w3_corpus.UTTERANCE_IDS) + list(w3_corpus.CLIP_SOURCE_IDS) + ["1-2-0003"]
    )
    manifest = w3_corpus.build(root, out, read_audio=lambda path: (reads[path], 16000))
    ids = [u["id"] for u in manifest["utterances"]]
    assert ids == list(w3_corpus.UTTERANCE_IDS) and "1-2-0003" not in ids
    first = manifest["utterances"][0]
    wav = (out / "wav" / f"{first['id']}.wav").read_bytes()
    assert first["sha256"] == hashlib.sha256(wav).hexdigest()
    flac = next(p for p in reads if p.stem == first["id"])
    assert first["source_flac_sha256"] == hashlib.sha256(flac.read_bytes()).hexdigest()
    assert manifest["convention"] == w3_corpus.CONVENTION
    for clip in manifest["clips"]:
        data = (out / "wav" / f"{clip['name']}.wav").read_bytes()
        assert clip["sha256"] == hashlib.sha256(data).hexdigest()
        assert len(data) == 44 + clip["seconds"] * 16000 * 2
        assert set(clip["from"]) <= set(w3_corpus.CLIP_SOURCE_IDS)
    assert json.loads((out / "manifest.json").read_text(encoding="utf-8")) == manifest


def test_build_refuses_an_archive_missing_an_audited_id(tmp_path):
    reads = _synthetic_tree(tmp_path / "tc", list(w3_corpus.UTTERANCE_IDS)[:-1])
    with pytest.raises(SystemExit):
        w3_corpus.build(
            tmp_path / "tc", tmp_path / "out", read_audio=lambda path: (reads[path], 16000)
        )


def test_the_committed_manifest_is_exactly_the_audited_selection():
    assert [u["id"] for u in MANIFEST["utterances"]] == list(w3_corpus.UTTERANCE_IDS)
    assert len(set(w3_corpus.UTTERANCE_IDS) | set(w3_corpus.CLIP_SOURCE_IDS)) == len(
        w3_corpus.UTTERANCE_IDS
    ) + len(w3_corpus.CLIP_SOURCE_IDS)
    used = [i for c in MANIFEST["clips"] for i in c["from"]]
    assert used == list(w3_corpus.CLIP_SOURCE_IDS)[: len(used)]
    assert MANIFEST["convention"] == w3_corpus.CONVENTION
    for u in MANIFEST["utterances"]:
        for field in (u["sha256"], u["source_flac_sha256"]):
            assert len(field) == 64 and int(field, 16) >= 0


def test_no_committed_word_is_a_known_name_token():
    known = set(w3_corpus.NAME_TOKEN_HASHES)
    assert len(known) > 50
    words = [w for u in MANIFEST["utterances"] for w in u["text"].split()]
    assert len(words) > 1500
    assert [w for w in words if _hash(w) in known] == []
    assert _hash("pearl") in known  # the guard recognises a name it was given
