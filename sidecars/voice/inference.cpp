#include "inference.hpp"

#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <iostream>
#include <stdexcept>
#include <thread>
#ifdef _WIN32
#include <windows.h>
#endif

#include "ggml-backend.h"
#include "gpu_driver.hpp"
#include "gpu_marker.hpp"

namespace {
#ifdef _WIN32
struct GuardedCall {
    std::function<bool()> *fn;
    bool result = false;
    bool crashed = false;
};
bool call_seh(GuardedCall &call) {
    __try {
        call.result = (*call.fn)();
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        call.crashed = true;
        call.result = false;
    }
    return call.result;
}
DWORD WINAPI guarded_thread(LPVOID param) {
    call_seh(*static_cast<GuardedCall *>(param));
    return 0;
}
#endif
#ifdef VULKAN_MODULE
// The pinned Whisper API can return a valid CPU context after a GPU initialization error.
// It exposes that fallback through its log callback, including on context creation.
std::atomic<bool> gpu_init_failed{false};
void whisper_message(ggml_log_level level, const char *message, void *) {
    if (level == GGML_LOG_LEVEL_ERROR && std::strstr(message, "whisper_backend_init_gpu: failed to initialize"))
        gpu_init_failed.store(true);
}

int admitted_device(ggml_backend_reg_t vulkan, std::string &description) {
    if (!vulkan) return -1;
    int index = 0;
    for (size_t i = 0; i < ggml_backend_dev_count(); ++i) {
        auto dev = ggml_backend_dev_get(i);
        auto type = ggml_backend_dev_type(dev);
        if (type != GGML_BACKEND_DEVICE_TYPE_GPU && type != GGML_BACKEND_DEVICE_TYPE_IGPU) continue;
        if (ggml_backend_dev_backend_reg(dev) == vulkan) {
            size_t free = 0, total = 0;
            ggml_backend_dev_memory(dev, &free, &total);
            // Without VK_EXT_memory_budget the pinned backend returns heap size as both values.
            // Treat that indistinguishable case as unknown rather than spending the engine's RAM.
            if (free < total && free >= (size_t(Inference::gpu_reserve_mib) << 20)) {
                if (auto probe = ggml_backend_dev_init(dev, nullptr)) {
                    ggml_backend_free(probe);
                    if (const char *name = ggml_backend_dev_description(dev)) description = name;
                    return index;
                }
            }
        }
        ++index;
    }
    return -1;
}
#endif
}

Inference::Inference(const std::filesystem::path &modules, const std::string &path, bool allow_gpu,
                     const std::filesystem::path &data_dir)
    : model(path) {
    (void)data_dir;
    // Load only the packaged backends beside this executable. Never search the working directory.
    if (!ggml_backend_load((modules / CPU_MODULE).u8string().c_str()))
        throw std::runtime_error("could not load the packaged CPU backend");
#ifdef VULKAN_MODULE
    whisper_log_set(whisper_message, nullptr);
    if (allow_gpu) {
        try {
            auto vulkan = ggml_backend_load((modules / VULKAN_MODULE).u8string().c_str());
            int device = admitted_device(vulkan, gpu_device);
            const auto driver = gpu_driver::installed();
            if (device >= 0 && gpu_driver::covers(gpu_device, driver)) {
                const bool refused = gpu_driver::refuses(gpu_device, driver);
                std::cerr << "Voice: AMD driver " << (driver.amd_version.empty() ? "unreadable" : driver.amd_version)
                          << (refused ? " is not known to transcribe on Vulkan; using CPU\n" : "\n");
                if (refused) device = -1;
            }
#ifdef _WIN32
            // Windows only: a fresh fault marker for this device keeps the voice on CPU.
            marker = gpu_marker::path(data_dir);
            if (device >= 0 && gpu_marker::blocks(marker, gpu_device, gpu_marker::now_seconds())) {
                std::cerr << "Voice: a recent run faulted in the GPU path (" << marker.u8string() << "); using CPU\n";
                device = -1;
            }
#endif
            if (device >= 0 && load(device)) return;
        } catch (const std::exception &) {
            // Drivers can refuse a context even after reporting sufficient budget.
        }
        std::cerr << "Voice: Vulkan unavailable or below its fixed reserve; using CPU\n";
    }
#else
    (void)allow_gpu;
#endif
    if (!load(-1)) throw std::runtime_error("could not load the bundled speech model on CPU");
}

bool Inference::load(int device) {
    ready.store(false);
    context.reset();
    auto params = whisper_context_default_params();
    params.use_gpu = device >= 0;
    params.gpu_device = std::max(0, device);
#ifdef VULKAN_MODULE
    gpu_init_failed.store(false);
#endif
    context.reset(whisper_init_from_file_with_params(model.c_str(), params));
#ifdef VULKAN_MODULE
    if (params.use_gpu && gpu_init_failed.load()) context.reset();
#endif
    gpu.store(context && params.use_gpu);
    ready.store(bool(context));
    return bool(context);
}

bool Inference::run(const std::vector<float> &pcm, const std::string &prompt, std::string &text) {
    if (!context) return false;
#ifdef VOICE_FAULT_INJECT
    // Proof builds only (-DVOICE_FAULT_INJECT): fault like the driver does while the GPU path is active.
    if (gpu.load() && std::getenv("RAGON_VOICE_INJECT_FAULT")) *static_cast<volatile int *>(nullptr) = 1;
#endif
    auto params = whisper_full_default_params(WHISPER_SAMPLING_BEAM_SEARCH);
    params.language = "auto";
    params.n_threads = std::clamp(std::thread::hardware_concurrency(), 1u, 4u);
    params.beam_search.beam_size = 5;
    params.no_context = true;
    params.no_timestamps = true;
    params.print_progress = params.print_realtime = params.print_timestamps = false;
    params.initial_prompt = prompt.empty() ? nullptr : prompt.c_str();
    if (whisper_full(context.get(), params, pcm.data(), static_cast<int>(pcm.size())) != 0) return false;
    for (int i = 0; i < whisper_full_n_segments(context.get()); ++i)
        text += whisper_full_get_segment_text(context.get(), i);
    auto first = text.find_first_not_of(" \t\r\n");
    if (first == std::string::npos) text.clear();
    else text = text.substr(first, text.find_last_not_of(" \t\r\n") - first + 1);
    return true;
}

bool Inference::guarded(const std::function<bool()> &work, bool &crashed) {
    crashed = false;
#ifdef _WIN32
    // httplib workers have the 1 MB default stack; the Vulkan path needs more. Run on a 16 MB thread,
    // under SEH, so a hardware fault in the driver returns here instead of ending the process.
    std::function<bool()> fn = [&] {
        try {
            return work();
        } catch (const std::exception &) {
            return false;
        }
    };
    GuardedCall call{&fn};
    HANDLE thread = CreateThread(nullptr, size_t(16) << 20, guarded_thread, &call, STACK_SIZE_PARAM_IS_A_RESERVATION, nullptr);
    if (!thread) return work();
    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    crashed = call.crashed;
    return call.result;
#else
    return work();
#endif
}

std::string Inference::transcribe(const std::vector<float> &pcm, const std::string &prompt) {
    std::string text;
    bool crashed = false;
    const bool gpu_now = using_gpu();
#ifdef _WIN32
    // Written before the GPU call and removed after it (one request at a time): a fault or a kill
    // during the call leaves it behind, so a restarted voice stays on CPU until it ages out.
    if (gpu_now) gpu_marker::write(marker, gpu_device, gpu_marker::now_seconds());
#endif
    try {
        if (guarded([&] { return run(pcm, prompt, text); }, crashed)) {
#ifdef _WIN32
            if (gpu_now) gpu_marker::clear(marker);
#endif
            return text;
        }
    } catch (const std::exception &) {
        if (!gpu_now) throw;
    }
    if (gpu_now) {
#ifdef _WIN32
        // A fault leaves the marker in place; a plain failure does not.
        if (!crashed) gpu_marker::clear(marker);
#endif
        std::cerr << (crashed ? "Voice: GPU inference faulted; retrying on CPU\n" : "Voice: GPU inference failed; retrying on CPU\n");
        text.clear();
        // The free of the faulted GPU context and the CPU load run under the same guard. A second
        // fault ends the process cleanly (the marker is set), and the supervisor restarts it on CPU.
        bool reloaded = false, reload_crashed = false;
        reloaded = guarded([&] { return load(-1); }, reload_crashed);
        if (reload_crashed) {
            std::cerr << "Voice: GPU context teardown faulted; exiting for a supervised restart\n";
            std::_Exit(70);
        }
        if (reloaded && guarded([&] { return run(pcm, prompt, text); }, crashed) && !crashed) return text;
    }
    throw std::runtime_error("speech inference failed");
}
