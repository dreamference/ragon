#include "gpu_driver.hpp"

#ifdef _WIN32
#include <vector>

#include <windows.h>
#include <winver.h>
#endif

namespace gpu_driver {
Installed installed() {
    Installed driver;
#ifdef _WIN32
    driver.windows = true;
    HMODULE module = GetModuleHandleW(L"amdvlk64.dll");
    if (!module) return driver;
    std::vector<wchar_t> path(32768);
    DWORD length = GetModuleFileNameW(module, path.data(), static_cast<DWORD>(path.size()));
    if (!length || length >= path.size()) return driver;
    DWORD ignored = 0;
    DWORD size = GetFileVersionInfoSizeW(path.data(), &ignored);
    if (!size) return driver;
    std::vector<unsigned char> data(size);
    void *value = nullptr;
    UINT bytes = 0;
    if (!GetFileVersionInfoW(path.data(), 0, size, data.data()) ||
        !VerQueryValueW(data.data(), L"\\", &value, &bytes) || bytes < sizeof(VS_FIXEDFILEINFO))
        return driver;
    const auto *info = static_cast<const VS_FIXEDFILEINFO *>(value);
    driver.amd_version = std::to_string(HIWORD(info->dwFileVersionMS)) + "." +
                         std::to_string(LOWORD(info->dwFileVersionMS)) + "." +
                         std::to_string(HIWORD(info->dwFileVersionLS)) + "." +
                         std::to_string(LOWORD(info->dwFileVersionLS));
#endif
    return driver;
}
}  // namespace gpu_driver
