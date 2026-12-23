"""Platform caps, the packed SearXNG layout and the stand-in transcriber (0.9.11 gaps)."""

import os
import sys

import pytest

from dreamference.chat import mac_platform_caps as caps
from dreamference.chat.mac_cap_error import CapError
from dreamference.chat.searxng_macos_layout import Layout, LayoutError
from dreamference.chat.speech_stand_in import StandInTranscriber


def test_caps_default_when_entry_missing_or_without_caps():
    assert caps.PlatformCaps.parse(None).limits == caps.DEFAULT_CAPS
    assert caps.PlatformCaps.parse({"platform": "darwin"}).limits == caps.DEFAULT_CAPS
    assert caps.PlatformCaps.parse({"sidecar_memory_bytes": None}).limits == caps.DEFAULT_CAPS


def test_caps_override_one_sidecar_and_total_sums():
    parsed = caps.PlatformCaps.parse({"sidecar_memory_bytes": {caps.IMAGES: caps.GIB}})
    assert parsed.limits[caps.IMAGES] == caps.GIB
    assert parsed.limits[caps.SEARXNG] == caps.DEFAULT_CAPS[caps.SEARXNG]
    assert parsed.total == sum(parsed.limits.values())
    assert caps.PlatformCaps.parse({"sidecar_memory_bytes": {caps.SPEECH: caps.MAX_CAP_BYTES}})


@pytest.mark.parametrize(
    "entry",
    [
        [],
        {"platform": "linux"},
        {"sidecar_memory_bytes": []},
        {"sidecar_memory_bytes": {"nope": 1}},
        {"sidecar_memory_bytes": {"images": True}},
        {"sidecar_memory_bytes": {"images": 0}},
        {"sidecar_memory_bytes": {"images": -1}},
        {"sidecar_memory_bytes": {"images": 1.5}},
        {"sidecar_memory_bytes": {"images": "2"}},
        {"sidecar_memory_bytes": {"images": 16 * 1024**3 + 1}},
    ],
)
def test_caps_refuse_bad_entries(entry):
    with pytest.raises(CapError):
        caps.PlatformCaps.parse(entry)


def _bundle(root, with_searx=True, executable=True):
    py = root / "python" / "bin" / "python3"
    py.parent.mkdir(parents=True)
    py.write_text("#!/bin/sh\n")
    py.chmod(0o755 if executable else 0o644)
    site = root / "python" / "lib" / "python3.12" / "site-packages"
    site.mkdir(parents=True)
    if with_searx:
        (site / "searx").mkdir()
        (site / "searx" / "webapp.py").write_text("")
    return py


def test_layout_accepts_a_complete_bundle(tmp_path):
    py = _bundle(tmp_path)
    assert Layout(tmp_path).check() == py


def test_layout_refuses_relative_root_and_missing_interpreter(tmp_path):
    with pytest.raises(LayoutError, match="absolute"):
        Layout(type(tmp_path)("rel")).check()
    with pytest.raises(LayoutError, match="no packed interpreter"):
        Layout(tmp_path).check()


def test_layout_refuses_missing_searx(tmp_path):
    _bundle(tmp_path, with_searx=False)
    with pytest.raises(LayoutError, match="SearXNG"):
        Layout(tmp_path).check()


@pytest.mark.skipif(sys.platform == "win32" or os.geteuid() == 0, reason="posix modes")
def test_layout_refuses_non_executable_interpreter(tmp_path):
    _bundle(tmp_path, executable=False)
    with pytest.raises(LayoutError, match="not executable"):
        Layout(tmp_path).check()


@pytest.mark.skipif(sys.platform == "win32", reason="symlinks")
def test_layout_refuses_interpreter_linked_outside_bundle(tmp_path):
    bundle = tmp_path / "bundle"
    outside = tmp_path / "system-python"
    outside.write_text("#!/bin/sh\n")
    outside.chmod(0o755)
    (bundle / "python" / "bin").mkdir(parents=True)
    (bundle / "python" / "bin" / "python3").symlink_to(outside)
    with pytest.raises(LayoutError, match="outside the bundle"):
        Layout(bundle).check()


def test_stand_in_transcriber_fixed_and_described():
    assert StandInTranscriber("hello").transcribe(b"abc", "audio/wav") == "hello"
    assert StandInTranscriber("").transcribe(b"abc", "audio/wav") == ""
    assert StandInTranscriber().transcribe(b"abcd", "audio/ogg") == "stand-in audio/ogg 4"
