"""Builds the W3 voice reference corpus from LibriSpeech test-clean (read speech, CC BY 4.0).

Usage: python w3_corpus.py <test-clean root> <output dir>   (needs the soundfile package)
Only the manifest is committed; the audio is rebuilt from the public archive.

WAV convention (what every wav digest in the manifest covers): mono, 16000 Hz, PCM16
little-endian, the canonical 44-byte header; each decoded float sample is clipped to
[-1, 1], multiplied by 32767 and truncated toward zero. Source files are identified by
the SHA-256 of the original .flac bytes.
"""

import hashlib
import json
import random
import struct
import sys
from pathlib import Path

SEED = 11
UTTERANCES = 100
CLIP_SECONDS = (10, 30)
RATE = 16000
CONVENTION = (
    "wav: mono, 16000 Hz, PCM16 little-endian, 44-byte header; float samples clipped to "
    "[-1, 1], times 32767, truncated toward zero. source flac: sha256 of the original file bytes."
)
# Utterances whose reading names a person (real or fictional), a deity or a title with a
# name; they are never drawn, so no manifest text carries a name.
EXCLUDED = frozenset(
    "1089-134686-0017 1089-134691-0009 1188-133604-0034 121-127105-0000 1221-135767-0004 "
    "1221-135767-0013 1221-135767-0024 1284-1180-0015 1320-122612-0010 1320-122617-0020 "
    "1320-122617-0033 1580-141084-0019 1580-141084-0033 1580-141084-0047 1995-1826-0020 "
    "2300-131720-0035 237-126133-0004 237-134500-0013 2830-3979-0010 2830-3980-0007 "
    "2830-3980-0011 2961-960-0008 2961-960-0015 3575-170457-0027 3575-170457-0033 "
    "3575-170457-0055 3729-6852-0005 4446-2271-0008 4446-2271-0011 4446-2275-0030 "
    "4992-41797-0009 5142-33396-0000 5683-32866-0007 5683-32879-0012 61-70968-0050 "
    "61-70970-0034 61-70970-0035 6829-68769-0004 6829-68771-0014 6930-75918-0009 "
    "7127-75946-0005 7127-75947-0021 7176-92135-0045 8224-274381-0008 8455-210777-0001 "
    "8463-294828-0001 8463-294828-0034 8555-284447-0024".split()
)


def pcm16_wav(samples):
    data = b"".join(struct.pack("<h", int(max(-1.0, min(1.0, float(s))) * 32767)) for s in samples)
    header = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, RATE, RATE * 2, 2, 16)
    return header + b"data" + struct.pack("<I", len(data)) + data


def _sha(data):
    return hashlib.sha256(data).hexdigest()


def read_flac(path):
    import soundfile

    samples, rate = soundfile.read(str(path))
    return samples, rate


def build(root, out, read_audio=read_flac):
    root, out = Path(root), Path(out)
    (out / "wav").mkdir(parents=True, exist_ok=True)
    refs = {}
    for trans in sorted(root.glob("*/*/*.trans.txt")):
        for line in trans.read_text().splitlines():
            uid, text = line.split(" ", 1)
            refs[uid] = (trans.parent / f"{uid}.flac", text)
    ids = sorted(i for i in refs if i not in EXCLUDED)
    random.Random(SEED).shuffle(ids)

    def decode(uid):
        samples, rate = read_audio(refs[uid][0])
        assert rate == RATE
        return samples

    manifest = {"source": "LibriSpeech test-clean (CC BY 4.0, read speech)", "seed": SEED,
                "convention": CONVENTION, "utterances": [], "clips": []}
    for uid in ids[:UTTERANCES]:
        samples = decode(uid)
        wav = pcm16_wav(samples)
        (out / "wav" / f"{uid}.wav").write_bytes(wav)
        manifest["utterances"].append({
            "id": uid, "seconds": round(len(samples) / RATE, 3), "source_flac_sha256": _sha(refs[uid][0].read_bytes()),
            "sha256": _sha(wav), "text": refs[uid][1]})
    rest, k = ids[UTTERANCES:], 0
    for target in CLIP_SECONDS:
        parts, used = [], []
        while sum(len(p) for p in parts) < target * RATE:
            parts.append(list(decode(rest[k])))
            used.append(rest[k])
            k += 1
        wav = pcm16_wav([s for p in parts for s in p][: target * RATE])
        (out / "wav" / f"clip{target}.wav").write_bytes(wav)
        manifest["clips"].append({"name": f"clip{target}", "seconds": target, "sha256": _sha(wav), "from": used,
                                  "note": "ordered concatenation of the sources, cut at the length; no reference text"})
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    names = [f"{out}/wav/{u['id']}.wav\n" for u in manifest["utterances"]]
    (out / "utt.list").write_text("".join(names))
    for target in CLIP_SECONDS:
        (out / f"warm{target}.list").write_text(f"{out}/wav/clip{target}.wav\n" * 7)
    return manifest


if __name__ == "__main__":
    build(sys.argv[1], sys.argv[2])
