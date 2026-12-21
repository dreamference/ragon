"""Edge cases of the voice sidecar's GPU-fault marker.

Not covered by gpu_marker_test.cpp: a marker dated in the future (clock set back), a missing
or non-numeric field, an empty device, a rewrite over an existing marker, a write that cannot
happen, and a marker surviving a restart
(a second process reads what the first wrote). Header-only, no whisper or GPU needed.
"""

import shutil
import subprocess
from pathlib import Path

import pytest

VOICE = Path(__file__).resolve().parent.parent / "sidecars" / "voice"

DRIVER = r"""
#include <cstdlib>
#include <iostream>
#include "gpu_marker.hpp"
namespace fs = std::filesystem;
static int failures = 0;
#define CHECK(x) do { if (!(x)) { std::cerr << "FAIL line " << __LINE__ << ": " #x "\n"; ++failures; } } while (0)
static void put(const fs::path &m, const std::string &body) { std::ofstream(m, std::ios::binary) << body; }
int main(int argc, char **argv) {
    fs::path dir = fs::path(argv[1]) / "data";
    auto m = gpu_marker::path(dir);
    const long long t = 5000000;
    if (std::string(argv[2]) == "write") return gpu_marker::write(m, "gpu0", t, true) ? 0 : 1;
    if (std::string(argv[2]) == "read") return gpu_marker::blocks(m, "gpu0", t + 5, true) ? 0 : 1;
    // Written in the future (clock moved back): stale and removed.
    CHECK(gpu_marker::write(m, "gpu0", t, true));
    CHECK(!gpu_marker::blocks(m, "gpu0", t - 1, true));
    CHECK(!fs::exists(m));
    // Missing time field, missing device field, non-numeric time, negative time: all stale.
    put(m, "device=gpu0\n");
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true) && !fs::exists(m));
    put(m, "time=" + std::to_string(t) + "\n");
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true) && !fs::exists(m));
    put(m, "device=gpu0\ntime=abc\n");
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true) && !fs::exists(m));
    put(m, "device=gpu0\ntime=-5\n");
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true) && !fs::exists(m));
    // Empty file is stale; no file at all does not block and is not an error.
    put(m, "");
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true) && !fs::exists(m));
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true));
    // A marker with CRLF-free extra lines still reads; the device must match exactly (prefix is not a match).
    put(m, "device=gpu0\nnote=x\ntime=" + std::to_string(t) + "\n");
    CHECK(gpu_marker::blocks(m, "gpu0", t + 1, true));
    CHECK(!gpu_marker::blocks(m, "gpu", t + 1, true) && !fs::exists(m));
    // Rewrite over an existing marker replaces device and time (a second fault).
    CHECK(gpu_marker::write(m, "gpu0", t, true));
    CHECK(gpu_marker::write(m, "gpu1", t + 100, true));
    CHECK(gpu_marker::blocks(m, "gpu1", t + 101, true));
    {
        std::ifstream in(m, std::ios::binary);
        std::string body((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
        CHECK(body.find("gpu1") != std::string::npos && body.find("gpu0") == std::string::npos);
        CHECK(body.find(std::to_string(t + 100)) != std::string::npos);
        CHECK(body.find("time=" + std::to_string(t) + "\n") == std::string::npos);
    }
    CHECK(!fs::exists(fs::path(m).concat(".tmp")));
    gpu_marker::clear(m, true);
    // Clearing a marker that does not exist is harmless.
    gpu_marker::clear(m, true);
    // Write fails (false, no throw) when the data folder is a file.
    fs::remove_all(dir);
    put(dir, "not a folder");
    CHECK(!gpu_marker::write(m, "gpu0", t, true));
    fs::remove(dir);
    return failures ? 1 : 0;
}
"""


@pytest.fixture(scope="module")
def exe(tmp_path_factory):
    compiler = shutil.which("c++") or shutil.which("g++") or shutil.which("clang++")
    if not compiler:
        pytest.skip("no C++ compiler")
    work = tmp_path_factory.mktemp("marker_build")
    src = work / "driver.cpp"
    src.write_text(DRIVER)
    out = work / "driver"
    build = subprocess.run(
        [compiler, "-std=c++17", "-Wall", "-Wextra", f"-I{VOICE}", "-o", str(out), str(src)],
        capture_output=True,
        text=True,
    )
    assert build.returncode == 0, build.stderr
    return out


def run(exe, scratch, mode="all"):
    return subprocess.run([str(exe), str(scratch), mode], capture_output=True, text=True)


def test_marker_edge_cases(exe, tmp_path):
    result = run(exe, tmp_path)
    assert result.returncode == 0, result.stderr


def test_marker_written_by_one_process_blocks_the_next(exe, tmp_path):
    assert run(exe, tmp_path, "write").returncode == 0
    marker = tmp_path / "data" / "gpu-fault.marker"
    assert marker.read_text() == "device=gpu0\ntime=5000000\n"
    assert run(exe, tmp_path, "read").returncode == 0
    # a restart reads it again: reading a fresh marker does not remove it
    assert marker.exists()
    assert run(exe, tmp_path, "read").returncode == 0


def test_upgrade_from_a_marker_less_data_folder_does_not_block(exe, tmp_path):
    (tmp_path / "data").mkdir()
    assert run(exe, tmp_path, "read").returncode == 1
