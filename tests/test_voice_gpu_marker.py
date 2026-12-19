"""Rules of the voice sidecar's GPU-fault marker (path, aging, non-Windows no-op).

Compiles sidecars/voice/gpu_marker_test.cpp (header-only, no whisper or GPU needed) and runs it.
CI: the `test` job of .github/workflows/release-build.yml (`pytest tests/`).
"""

import shutil
import subprocess
from pathlib import Path

import pytest

VOICE = Path(__file__).resolve().parent.parent / "sidecars" / "voice"


def test_gpu_marker_rules(tmp_path):
    compiler = shutil.which("c++") or shutil.which("g++") or shutil.which("clang++")
    if not compiler:
        pytest.skip("no C++ compiler")
    exe = tmp_path / "gpu_marker_test"
    build = subprocess.run(
        [
            compiler,
            "-std=c++17",
            "-Wall",
            "-Wextra",
            "-o",
            str(exe),
            str(VOICE / "gpu_marker_test.cpp"),
        ],
        capture_output=True,
        text=True,
    )
    assert build.returncode == 0, build.stderr
    run = subprocess.run([str(exe), str(tmp_path)], capture_output=True, text=True)
    assert run.returncode == 0, run.stderr
    assert "gpu marker ok" in run.stdout


def test_voice_descriptor_passes_the_data_folder():
    descriptor = (VOICE.parent.parent / "ragon-rs/supervisor/sidecars/voice.json").read_text()
    assert '"--data", "{data}"' in descriptor


def test_marker_is_windows_only_in_the_service():
    source = (VOICE / "inference.cpp").read_text()
    for call in ("gpu_marker::write(", "gpu_marker::clear(", "gpu_marker::blocks("):
        for line_no, line in enumerate(source.splitlines()):
            if call in line:
                before = source.splitlines()[:line_no]
                depth_win = [ln for ln in before if ln.startswith(("#ifdef _WIN32", "#endif"))]
                # the nearest preprocessor directive above the call must open a _WIN32 block
                assert depth_win and depth_win[-1].startswith("#ifdef _WIN32"), (
                    f"{call} outside _WIN32: {line}"
                )
