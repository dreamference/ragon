#pragma once

// AMD Windows drivers that fault inside amdvlk64.dll on the first Vulkan transcription. Loading the
// model and answering health checks work on them, so only the driver's build tells them apart.
// Recorded on the same GPU model: 32.0.31007.5012 and 32.0.31014.6 fault on first use,
// 32.0.32015.7029 answers. Builds in between are unproven and count as faulting.

#include <array>
#include <cstddef>
#include <string>

namespace gpu_driver {
using Version = std::array<unsigned long, 4>;
constexpr Version first_clean{32, 0, 32015, 7029};

struct Installed {
    bool windows = false;     // the rule covers AMD's Windows driver only
    std::string amd_version;  // file version of the loaded amdvlk64.dll; empty when unreadable
};
// Reads the driver this process has loaded, so call it after the Vulkan backend found its devices.
Installed installed();

// Four dot-separated numbers and nothing else.
inline bool parse(const std::string &text, Version &version) {
    std::size_t field = 0, digits = 0;
    Version read{};
    for (char c : text) {
        if (c == '.') {
            if (!digits || ++field == read.size()) return false;
            digits = 0;
        } else {
            if (c < '0' || c > '9' || ++digits > 9) return false;
            read[field] = read[field] * 10 + static_cast<unsigned long>(c - '0');
        }
    }
    if (!digits || field + 1 != read.size()) return false;
    version = read;
    return true;
}

inline bool covers(const std::string &device, const Installed &driver) {
    return driver.windows &&
           (device.find("AMD") != std::string::npos || device.find("Radeon") != std::string::npos);
}

// True when Vulkan must not be used on this device. An unreadable version is refused.
inline bool refuses(const std::string &device, const Installed &driver) {
    if (!covers(device, driver)) return false;
    Version version{};
    return !parse(driver.amd_version, version) || version < first_clean;
}
}  // namespace gpu_driver
