"""Unit tests for FasterWhisper CPU speech transcription."""

import contextlib
import io
import os
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

import pytest

import dreamference.chat.speech_faster_whisper as sfw
from dreamference.chat.speech_unavailable import SpeechUnavailable

ASSETS = ("model.bin", "config.json", "tokenizer.json")
# A path with no drive is not absolute on Windows, so the stand-in tree gets one there.
FAKE = Path("C:/srv" if os.name == "nt" else "/srv")
ROOT = FAKE / "node-a" / "whisper"
ROOT_FILES = {ROOT / name for name in ASSETS}


@contextlib.contextmanager
def _fake_tmp(rec, suffix=""):
    buf = io.BytesIO()
    rec["suffix"] = suffix
    yield SimpleNamespace(
        name=f"/srv/node-a/clip{suffix}",
        write=buf.write,
        flush=lambda: rec.update(audio=buf.getvalue(), flushed=True),
    )


def _patch_io(mp, files, resolved=None):
    real_file, real_res, mapping, rec = Path.is_file, Path.resolve, resolved or {}, {}

    def is_file(p):
        return p in files if p.is_relative_to(FAKE) else real_file(p)

    def resolve(p, strict=False):
        return mapping.get(p, p) if p.is_relative_to(FAKE) else real_res(p, strict=strict)

    mp.setattr(Path, "is_file", is_file)
    mp.setattr(Path, "resolve", resolve)
    mp.setattr(sfw.tempfile, "NamedTemporaryFile", lambda suffix="": _fake_tmp(rec, suffix))
    return rec


def _install_whisper(mp, texts=None, err=None):
    calls = []

    class FakeModel:
        def __init__(self, *args, **kwargs):
            calls.append(("init", args, kwargs))
            if err is not None:
                raise err

        def transcribe(self, path, **kwargs):
            calls.append(("transcribe", (path,), kwargs))
            return [SimpleNamespace(text=t) for t in (texts or [])], None

    mp.setitem(sys.modules, "faster_whisper", SimpleNamespace(WhisperModel=FakeModel))
    return calls


def _run(model_dir=str(ROOT), model=sfw.MODEL):
    return sfw.FasterWhisper(model=model, model_dir=model_dir).transcribe(b"x", "audio/wav")


def test_defaults_and_lazy_cached_transcribe(monkeypatch):
    assert sfw.FasterWhisper().model_name == sfw.MODEL and sfw.FasterWhisper().model_dir is None
    rec = _patch_io(monkeypatch, ROOT_FILES)
    calls = _install_whisper(monkeypatch, [" hello ", "node-a "])
    fw = sfw.FasterWhisper(model_dir=str(ROOT))
    assert fw.transcribe(b"RIFF", "audio/wav") == "hello node-a"
    assert fw.transcribe(b"W", "audio/webm") == "hello node-a"
    assert rec == {"suffix": ".audio", "audio": b"W", "flushed": True}
    expected = {"device": "cpu", "compute_type": "int8", "local_files_only": True}
    assert calls[0] == ("init", (str(ROOT),), expected)
    assert [kind for kind, _, _ in calls] == ["init", "transcribe", "transcribe"]


def test_hf_cache_resolution_and_failures(monkeypatch):
    snap = ROOT / "snapshots" / "rev1"
    _patch_io(monkeypatch, {snap / name for name in ASSETS})
    calls, hf_args = _install_whisper(monkeypatch, ["cached"]), []

    def load_ok(repo, fn, cache_dir):
        hf_args.append((repo, fn, cache_dir))
        return str(snap / "model.bin")

    hub_ok = SimpleNamespace(try_to_load_from_cache=load_ok)
    monkeypatch.setitem(sys.modules, "huggingface_hub", hub_ok)
    assert _run(model="example.invalid/m") == "cached" and calls[0][1] == (str(snap),)
    assert hf_args == [("example.invalid/m", "model.bin", str(ROOT))]
    for effect in (None, OSError("io"), ValueError("bad"), [object()]):
        hub = effect and SimpleNamespace(try_to_load_from_cache=Mock(side_effect=effect))
        monkeypatch.setitem(sys.modules, "huggingface_hub", hub)
        with pytest.raises(SpeechUnavailable, match="local speech weights are unavailable"):
            _run()


def test_load_validation_and_transcript_limits(monkeypatch):
    _patch_io(monkeypatch, ROOT_FILES)
    monkeypatch.setitem(sys.modules, "faster_whisper", None)
    with pytest.raises(SpeechUnavailable, match="not installed"):
        _run()
    _install_whisper(monkeypatch, err=RuntimeError("corrupt"))
    for bad_dir in (None, "", "relative/node-a"):
        with pytest.raises(SpeechUnavailable, match="weights are unavailable"):
            _run(model_dir=bad_dir)
    with pytest.raises(SpeechUnavailable, match="could not be loaded"):
        _run()
    for files, res in (
        ({ROOT / "model.bin", ROOT / "config.json"}, None),
        (ROOT_FILES, {ROOT / "tokenizer.json": FAKE / "other" / "tok.json"}),
    ):
        _patch_io(monkeypatch, files, res)
        with pytest.raises(SpeechUnavailable, match="tokenizer are unavailable"):
            _run()
    _patch_io(monkeypatch, ROOT_FILES)
    _install_whisper(monkeypatch, ["a" * sfw.MAX_TRANSCRIPT_CHARS])
    assert len(_run()) == sfw.MAX_TRANSCRIPT_CHARS
    _install_whisper(monkeypatch, [""] * sfw.MAX_SEGMENTS)
    assert _run() == ""
    limit = sfw.MAX_TRANSCRIPT_CHARS
    for over in ([limit * "a" + "b"], ["a" * (limit - 1), "b"], [""] * (sfw.MAX_SEGMENTS + 1)):
        _install_whisper(monkeypatch, over)
        with pytest.raises(SpeechUnavailable, match="exceeds the output limit"):
            _run()


def test_the_dictionary_prompt_is_the_initial_prompt(monkeypatch):
    _patch_io(monkeypatch, ROOT_FILES)
    calls = _install_whisper(monkeypatch, ["x"])
    fw = sfw.FasterWhisper(model_dir=str(ROOT))
    fw.transcribe(b"a", "audio/wav", "Ragon, Qwen")
    fw.transcribe(b"a", "audio/wav")
    assert [c[2] for c in calls if c[0] == "transcribe"] == [{"initial_prompt": "Ragon, Qwen"}, {}]
