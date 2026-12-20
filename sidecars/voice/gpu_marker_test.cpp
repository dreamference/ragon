// Unit test of the GPU-fault marker rules (no whisper, no GPU). Built and run by
// tests/test_voice_gpu_marker.py: gpu_marker_test <scratch-dir>
#include <cstdlib>
#include <iostream>

#include "gpu_marker.hpp"

namespace fs = std::filesystem;
static int failures = 0;
#define CHECK(x) do { if (!(x)) { std::cerr << "FAIL line " << __LINE__ << ": " #x "\n"; ++failures; } } while (0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    fs::path dir = fs::path(argv[1]) / "data";
    auto m = gpu_marker::path(dir);
    CHECK(m == dir / "gpu-fault.marker");
    CHECK(gpu_marker::path({}).empty());
    const long long t = 1000000;
    // Path rule: no data folder, no marker.
    CHECK(!gpu_marker::write({}, "gpu0", t, true));
    // Write is atomic: no temporary file is left, the marker names device and time.
    CHECK(gpu_marker::write(m, "gpu0", t, true));
    CHECK(fs::exists(m) && !fs::exists(fs::path(m).concat(".tmp")));
    // Fresh and same device: blocks.
    CHECK(gpu_marker::blocks(m, "gpu0", t + 10, true));
    CHECK(fs::exists(m));
    // Different device: stale, removed, Vulkan retried.
    CHECK(!gpu_marker::blocks(m, "gpu1", t + 10, true));
    CHECK(!fs::exists(m));
    // Aged past the limit: stale and removed; exactly at the limit still blocks.
    CHECK(gpu_marker::write(m, "gpu0", t, true));
    CHECK(gpu_marker::blocks(m, "gpu0", t + gpu_marker::max_age_seconds, true));
    CHECK(!gpu_marker::blocks(m, "gpu0", t + gpu_marker::max_age_seconds + 1, true));
    CHECK(!fs::exists(m));
    // Unreadable marker is stale.
    { std::ofstream(m) << "garbage\n"; }
    CHECK(!gpu_marker::blocks(m, "gpu0", t, true));
    CHECK(!fs::exists(m));
    // Explicit clear.
    CHECK(gpu_marker::write(m, "gpu0", t, true));
    gpu_marker::clear(m, true);
    CHECK(!fs::exists(m));
    // Disabled (every non-Windows build): no file is written, read or removed.
    CHECK(!gpu_marker::write(m, "gpu0", t, false));
    CHECK(!fs::exists(m));
    { std::ofstream(m) << "device=gpu0\ntime=" << t << "\n"; }
    CHECK(!gpu_marker::blocks(m, "gpu0", t, false));
    gpu_marker::clear(m, false);
    CHECK(fs::exists(m));
    fs::remove(m);
#ifndef _WIN32
    CHECK(!gpu_marker::kEnabled);
    CHECK(!gpu_marker::write(m, "gpu0", t) && !gpu_marker::blocks(m, "gpu0", t) && !fs::exists(m));
#else
    CHECK(gpu_marker::kEnabled);
#endif
    if (failures) return 1;
    std::cout << "gpu marker ok\n";
    return 0;
}
