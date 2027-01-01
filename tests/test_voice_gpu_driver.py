"""The voice sidecar keeps Vulkan off AMD Windows drivers that fault on the first transcription.

Compiles the real sidecars/voice/inference.cpp against small stand-ins for ggml and whisper. The
stand-in ends the process when a GPU context transcribes on a driver older than the first clean
build, as amdvlk64.dll does. No GPU or model needed.
"""

import shutil
import subprocess
from pathlib import Path

import pytest

VOICE = Path(__file__).resolve().parent.parent / "sidecars" / "voice"
RADEON = "AMD Radeon(TM) 8060S Graphics"
FAULT = 97

GGML = r"""
#pragma once
#include <cstddef>
struct Reg {}; struct Dev {}; struct Backend {};
using ggml_backend_reg_t = Reg *; using ggml_backend_dev_t = Dev *; using ggml_backend_t = Backend *;
enum ggml_log_level { GGML_LOG_LEVEL_ERROR };
enum { GGML_BACKEND_DEVICE_TYPE_GPU, GGML_BACKEND_DEVICE_TYPE_IGPU };
ggml_backend_reg_t ggml_backend_load(const char *);
size_t ggml_backend_dev_count();
ggml_backend_dev_t ggml_backend_dev_get(size_t);
int ggml_backend_dev_type(ggml_backend_dev_t);
ggml_backend_reg_t ggml_backend_dev_backend_reg(ggml_backend_dev_t);
void ggml_backend_dev_memory(ggml_backend_dev_t, size_t *, size_t *);
ggml_backend_t ggml_backend_dev_init(ggml_backend_dev_t, const char *);
void ggml_backend_free(ggml_backend_t);
const char *ggml_backend_dev_description(ggml_backend_dev_t);
"""

WHISPER = r"""
#pragma once
#include "ggml-backend.h"
struct whisper_context { bool gpu; };
struct whisper_context_params { bool use_gpu; int gpu_device; };
struct whisper_full_params {
    const char *language, *initial_prompt; int n_threads; struct { int beam_size; } beam_search;
    bool no_context, no_timestamps, print_progress, print_realtime, print_timestamps;
};
enum { WHISPER_SAMPLING_BEAM_SEARCH };
void whisper_log_set(void (*)(ggml_log_level, const char *, void *), void *);
whisper_context_params whisper_context_default_params();
whisper_context *whisper_init_from_file_with_params(const char *, whisper_context_params);
void whisper_free(whisper_context *);
whisper_full_params whisper_full_default_params(int);
int whisper_full(whisper_context *, whisper_full_params, const float *, int);
int whisper_full_n_segments(whisper_context *);
const char *whisper_full_get_segment_text(whisper_context *, int);
"""

DRIVER = r"""
#include <cstdlib>
#include <iostream>
#include "gpu_driver.hpp"
#include "inference.hpp"
static Reg vulkan; static Dev dev; static Backend backend;
static std::string device, version; static bool windows, faulty;
gpu_driver::Installed gpu_driver::installed() { return {windows, version}; }
ggml_backend_reg_t ggml_backend_load(const char *) { return &vulkan; }
size_t ggml_backend_dev_count() { return 1; }
ggml_backend_dev_t ggml_backend_dev_get(size_t) { return &dev; }
int ggml_backend_dev_type(ggml_backend_dev_t) { return GGML_BACKEND_DEVICE_TYPE_IGPU; }
ggml_backend_reg_t ggml_backend_dev_backend_reg(ggml_backend_dev_t) { return &vulkan; }
void ggml_backend_dev_memory(ggml_backend_dev_t, size_t *f, size_t *t) { *f = size_t(8) << 30; *t = *f + 1; }
ggml_backend_t ggml_backend_dev_init(ggml_backend_dev_t, const char *) { return &backend; }
void ggml_backend_free(ggml_backend_t) {}
const char *ggml_backend_dev_description(ggml_backend_dev_t) { return device.c_str(); }
void whisper_log_set(void (*)(ggml_log_level, const char *, void *), void *) {}
whisper_context_params whisper_context_default_params() { return {}; }
whisper_context *whisper_init_from_file_with_params(const char *, whisper_context_params p) {
    return new whisper_context{p.use_gpu};
}
void whisper_free(whisper_context *c) { delete c; }
whisper_full_params whisper_full_default_params(int) { return {}; }
int whisper_full(whisper_context *c, whisper_full_params, const float *, int) {
    if (c->gpu && faulty) std::_Exit(97);
    return 0;
}
int whisper_full_n_segments(whisper_context *) { return 1; }
const char *whisper_full_get_segment_text(whisper_context *, int) { return " hello "; }
int main(int, char **argv) {
    device = argv[1]; version = argv[2];
    windows = std::string(argv[3]) == "windows"; faulty = std::string(argv[4]) == "faulty";
    Inference inference("modules", "model", true);
    std::cout << inference.transcribe({0.0f}, "") << " " << (inference.using_gpu() ? "vulkan" : "cpu");
}
"""


def build_driver(work, *extra_sources):
    compiler = shutil.which("c++") or shutil.which("g++") or shutil.which("clang++")
    if not compiler:
        pytest.skip("no C++ compiler")
    (work / "ggml-backend.h").write_text(GGML)
    (work / "whisper.h").write_text(WHISPER)
    (work / "driver.cpp").write_text(DRIVER)
    out = work / "driver"
    command = [compiler, "-std=c++17", "-Wall", "-Wextra", "-pthread", f"-I{work}", f"-I{VOICE}"]
    command += ['-DCPU_MODULE="cpu"', '-DVULKAN_MODULE="vulkan"', "-o", str(out)]
    command += [str(work / "driver.cpp"), str(VOICE / "inference.cpp"), *map(str, extra_sources)]
    build = subprocess.run(command, capture_output=True, text=True)
    assert build.returncode == 0, build.stderr
    return out


@pytest.fixture(scope="module")
def exe(tmp_path_factory):
    return build_driver(tmp_path_factory.mktemp("voice_driver"))


@pytest.mark.xfail(strict=True, reason="bug #5246: the voice fixture omits NOMINMAX")
def test_voice_fixture_compiles_with_windows_minmax(tmp_path):
    probe = tmp_path / "windows_minmax.cpp"
    probe.write_text(
        """#include <algorithm>
#ifdef _WIN32
#include <windows.h>
#elif !defined(NOMINMAX)
#define max(a, b) (((a) > (b)) ? (a) : (b))
#endif
static_assert(std::max(0, -1) == 0);
""",
        encoding="utf-8",
    )
    exe = build_driver(tmp_path, probe)
    result = first_use(exe, RADEON, "32.0.32015.10000")
    assert (result.returncode, result.stdout) == (0, "hello vulkan")


def first_use(exe, device, version, system="windows", driver="clean"):
    return subprocess.run(
        [str(exe), device, version, system, driver], capture_output=True, text=True
    )


@pytest.mark.parametrize("version", ["32.0.31007.5012", "32.0.31014.6"])
def test_first_use_on_a_faulting_driver_answers_on_cpu_without_a_fault(exe, version):
    result = first_use(exe, RADEON, version, driver="faulty")
    assert result.returncode != FAULT, "the first transcription went into the faulting driver"
    assert (result.returncode, result.stdout) == (0, "hello cpu")
    assert f"AMD driver {version} is not known to transcribe on Vulkan" in result.stderr


@pytest.mark.parametrize("version", ["32.0.32015.7029", "32.0.32015.10000", "33.0.0.0"])
def test_a_clean_driver_keeps_vulkan(exe, version):
    result = first_use(exe, RADEON, version)
    assert (result.returncode, result.stdout) == (0, "hello vulkan")
    assert f"AMD driver {version}\n" in result.stderr


@pytest.mark.parametrize(
    "version",
    ["", "32", "32.0.32015", "32.0.32015.", "32.0.32015.7029.1", "32.0.x.1", "32.0.32015.7028"],
)
def test_an_unreadable_or_unproven_version_uses_cpu(exe, version):
    result = first_use(exe, RADEON, version)
    assert (result.returncode, result.stdout) == (0, "hello cpu")


@pytest.mark.parametrize(
    ("device", "system"), [("NVIDIA GeForce RTX 5090", "windows"), (RADEON, "linux")]
)
def test_other_vendors_and_systems_keep_vulkan(exe, device, system):
    result = first_use(exe, device, "32.0.31014.6", system)
    assert (result.returncode, result.stdout) == (0, "hello vulkan")


def test_the_build_compiles_and_links_the_driver_reader():
    cmake = (VOICE / "CMakeLists.txt").read_text()
    sources = cmake.split("add_executable(ragon-voice", 1)[1].split(")", 1)[0].split()
    assert "gpu_driver.cpp" in sources
    windows = cmake.split("if(WIN32)", 1)[1].split("endif()", 1)[0]
    assert "version" in windows.split("target_link_libraries(ragon-voice", 1)[1].split()
