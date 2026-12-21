"""Source-level contracts of the voice sidecar that no C++/PowerShell build runs in CI.

inference.cpp: the GPU-fault marker is written before GPU inference and cleared only on success
or a plain failure (a crash must leave it so a restart serves CPU). build.ps1: its guards and the
staged layout match the archive notes.
"""

import re
from pathlib import Path

VOICE = Path(__file__).resolve().parent.parent / "sidecars" / "voice"


def read(name):
    return (VOICE / name).read_text(encoding="utf-8")


def test_marker_is_written_before_gpu_run_and_kept_after_a_crash():
    src = read("inference.cpp")
    body = src[src.index("Inference::transcribe") :]
    assert body.index("gpu_marker::write") < body.index("guarded(")
    assert "if (gpu_now) gpu_marker::write(" in body
    # success path clears it; the failure path clears it only when the run did not crash
    assert "if (gpu_now) gpu_marker::clear(marker);" in body
    assert "if (!crashed) gpu_marker::clear(marker);" in body
    # the marker code is Windows-only
    for m in re.finditer(r"gpu_marker::(write|clear)\(", body):
        assert body.rfind("#ifdef _WIN32", 0, m.start()) > body.rfind("#endif", 0, m.start())


def test_blocked_marker_forces_cpu_at_load():
    src = read("inference.cpp")
    block = src[src.index("gpu_marker::blocks") - 200 : src.index("gpu_marker::blocks") + 400]
    assert "device = -1;" in block and "using CPU" in block


def test_build_script_guards_directories_and_checks_notices():
    script = read("build.ps1")
    assert "Build and stage directories must be distinct" in script
    assert "Use an empty directory for" in script
    assert "Missing FFmpeg notices" in script
    assert "Staged model failed verification" in script
    # the model check runs before the first cmake call
    assert script.index("does not match the pinned") < script.index("Invoke-CMake @('-S'")


def test_staged_layout_matches_archive_notes():
    script, notes = read("build.ps1"), read("ARCHIVE.md")
    for stage_path in ("bin/voice", "bin/sidecars", "models", "licenses/voice"):
        assert f"'{stage_path}'" in script
    for archive_path in (
        "bin/sidecars/voice.json",
        "bin/voice/ragon-voice.exe",
        "models/ggml-small.bin",
        "notices/voice/",
    ):
        assert archive_path in notes
