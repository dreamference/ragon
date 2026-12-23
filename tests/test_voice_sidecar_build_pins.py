"""The voice sidecar's build script, archive notes, CMake and vcpkg files pin the same assets."""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VOICE = ROOT / "sidecars" / "voice"
SHA = "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b"
SIZE = 487601967


def read(name):
    return (VOICE / name).read_text(encoding="utf-8")


def test_build_script_and_archive_notes_pin_the_same_model():
    script = read("build.ps1")
    notes = read("ARCHIVE.md")
    assert f"'{SHA}'" in script and f"-ne {SIZE}" in script
    assert SHA in notes and f"{SIZE:,}" in notes


def test_build_script_stages_the_model_under_the_descriptor_name():
    descriptor = json.loads((ROOT / "ragon-rs/supervisor/sidecars/voice.json").read_text())
    model = descriptor["args"][descriptor["args"].index("--model") + 1]
    name = model.rsplit("/", 1)[1]
    script = read("build.ps1")
    assert f"'{name}'" in script
    assert "ragon-rs/supervisor/sidecars/voice.json" in script
    assert descriptor["program"] == "voice/ragon-voice.exe"
    assert "'bin/voice'" in script and "'ragon-voice.exe'" in script


def test_build_script_requires_every_backend_dll_the_service_loads():
    script = read("build.ps1")
    cmake = read("CMakeLists.txt")
    required = re.search(r"foreach \(\$file in @\((.*?)\)\)", script, re.S).group(1)
    dlls = set(re.findall(r"'([^']+\.dll)'", required))
    assert {"ggml-cpu.dll", "ggml-vulkan.dll", "whisper.dll", "ggml.dll"} <= dlls
    assert "ggml-cpu" in cmake and "ggml-vulkan" in cmake


def test_cmake_and_vcpkg_pins_are_full_commit_hashes():
    cmake = read("CMakeLists.txt")
    tag = re.search(r"GIT_TAG\s+(\S+?)\)", cmake).group(1)
    assert re.fullmatch(r"[0-9a-f]{40}", tag)
    vcpkg = json.loads(read("vcpkg.json"))
    assert re.fullmatch(r"[0-9a-f]{40}", vcpkg["builtin-baseline"])
    ffmpeg = next(d for d in vcpkg["dependencies"] if d["name"] == "ffmpeg")
    assert ffmpeg["default-features"] is False
    assert set(ffmpeg["features"]) == {"avcodec", "avformat", "swresample"}


def test_build_script_refuses_shared_or_dirty_directories():
    script = read("build.ps1")
    assert "$Build -eq $Stage" in script
    assert "Use an empty directory" in script
    assert "$ErrorActionPreference = 'Stop'" in script
    assert "$LASTEXITCODE -ne 0" in script
