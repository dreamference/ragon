#pragma once

// The GPU-fault marker: a small file in the sidecar's data folder. It is written before a GPU
// inference call and removed after it, so a fault (or a kill) during the call leaves it behind and a
// restarted voice serves CPU. Rules: it names the GPU device it was written for and the time; a
// marker for a different device, older than max_age_seconds (24 h), or unreadable is stale, is
// removed, and Vulkan is tried once more (a fault rewrites it). Only Windows uses it: every function
// does nothing (no file access) when `enabled` is false, which is the default off Windows.

#include <chrono>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <string>
#include <system_error>

namespace gpu_marker {
#ifdef _WIN32
constexpr bool kEnabled = true;
#else
constexpr bool kEnabled = false;
#endif
constexpr long long max_age_seconds = 24 * 3600;

inline long long now_seconds() {
    return std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch())
        .count();
}

// An empty data folder means no marker at all.
inline std::filesystem::path path(const std::filesystem::path &data_dir) {
    return data_dir.empty() ? std::filesystem::path() : data_dir / "gpu-fault.marker";
}

// Atomic: written to a temporary file beside it, then renamed over the marker.
inline bool write(const std::filesystem::path &marker, const std::string &device, long long now,
                  bool enabled = kEnabled) {
    if (!enabled || marker.empty()) return false;
    std::error_code ec;
    std::filesystem::create_directories(marker.parent_path(), ec);
    auto temp = marker;
    temp += ".tmp";
    {
        std::ofstream out(temp, std::ios::binary | std::ios::trunc);
        out << "device=" << device << "\ntime=" << now << "\n";
        if (!out) return false;
    }
    std::filesystem::rename(temp, marker, ec);
    if (ec) std::filesystem::remove(temp, ec);
    return !ec;
}

inline void clear(const std::filesystem::path &marker, bool enabled = kEnabled) {
    if (!enabled || marker.empty()) return;
    std::error_code ec;
    std::filesystem::remove(marker, ec);
}

// True when a fresh marker for this device exists. A stale one is removed.
inline bool blocks(const std::filesystem::path &marker, const std::string &device, long long now,
                   bool enabled = kEnabled) {
    if (!enabled || marker.empty()) return false;
    std::error_code ec;
    if (!std::filesystem::exists(marker, ec)) return false;
    std::string line, written_device;
    long long written = -1;
    {
        std::ifstream in(marker, std::ios::binary);
        while (std::getline(in, line)) {
            if (line.rfind("device=", 0) == 0) written_device = line.substr(7);
            else if (line.rfind("time=", 0) == 0) {
                try { written = std::stoll(line.substr(5)); } catch (...) { written = -1; }
            }
        }
    }
    bool fresh = written >= 0 && now >= written && now - written <= max_age_seconds && written_device == device;
    if (!fresh) clear(marker, enabled);
    return fresh;
}
}  // namespace gpu_marker
