#include "inference.hpp"

#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <fstream>
#include <thread>
#ifdef _WIN32
#include <windows.h>
#endif

#include "ggml-backend.h"

namespace {
// A voice that crashed (SEH fault in the GPU path) leaves this file; a restart then serves CPU only.
// Delete the file to re-enable the GPU. RAGON_VOICE_GPU_MARKER overrides the location.
std::filesystem::path marker_path() {
    if (const char *env = std::getenv("RAGON_VOICE_GPU_MARKER"); env && *env) return std::filesystem::u8path(env);
    std::error_code ec;
    auto dir = std::filesystem::temp_directory_path(ec);
    return (ec ? std::filesystem::path(".") : dir) / "ragon-voice-gpu-crashed";
}
#ifdef _WIN32
struct GuardedCall {
    Inference *self;
    bool (*fn)(void *);
    void *arg;
    bool result = false;
    bool crashed = false;
};
bool call_seh(GuardedCall &call) {
    __try {
        call.result = call.fn(call.arg);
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

int admitted_device(ggml_backend_reg_t vulkan) {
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

Inference::Inference(const std::filesystem::path &modules, const std::string &path, bool allow_gpu)
    : model(path), marker(marker_path()) {
    std::error_code marker_ec;
    if (allow_gpu && std::filesystem::exists(marker, marker_ec)) {
        std::cerr << "Voice: a previous run crashed in the GPU path (" << marker.u8string() << "); using CPU\n";
        allow_gpu = false;
    }
    // Load only the packaged backends beside this executable. Never search the working directory.
    if (!ggml_backend_load((modules / CPU_MODULE).u8string().c_str()))
        throw std::runtime_error("could not load the packaged CPU backend");
#ifdef VULKAN_MODULE
    whisper_log_set(whisper_message, nullptr);
    if (allow_gpu) {
        try {
            auto vulkan = ggml_backend_load((modules / VULKAN_MODULE).u8string().c_str());
            int device = admitted_device(vulkan);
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

bool Inference::run_guarded(const std::vector<float> &pcm, const std::string &prompt, std::string &text,
                            bool &crashed) {
    crashed = false;
#ifdef _WIN32
    // httplib workers have the 1 MB default stack; the Vulkan path needs more. Run on an 16 MB thread.
    struct Args { Inference *self; const std::vector<float> *pcm; const std::string *prompt; std::string *text; } args{
        this, &pcm, &prompt, &text};
    GuardedCall call{this, [](void *p) {
        auto *a = static_cast<Args *>(p);
        try {
            return a->self->run(*a->pcm, *a->prompt, *a->text);
        } catch (const std::exception &) {
            return false;
        }
    }, &args};
    HANDLE thread = CreateThread(nullptr, size_t(16) << 20, guarded_thread, &call, STACK_SIZE_PARAM_IS_A_RESERVATION, nullptr);
    if (!thread) return run(pcm, prompt, text);
    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    crashed = call.crashed;
    return call.result;
#else
    return run(pcm, prompt, text);
#endif
}

std::string Inference::transcribe(const std::vector<float> &pcm, const std::string &prompt) {
    std::string text;
    bool crashed = false;
    bool gpu_now = using_gpu();
    if (gpu_now) {
        // Written before the GPU call and removed after it: a hardware fault leaves it behind.
        std::ofstream(marker, std::ios::trunc) << "gpu inference in progress\n";
    }
    try {
        if (run_guarded(pcm, prompt, text, crashed)) {
            if (gpu_now) { std::error_code ec; std::filesystem::remove(marker, ec); }
            return text;
        }
    } catch (const std::exception &) {
        if (!gpu_now) throw;
    }
    if (gpu_now) {
        // A fault leaves the marker in place so a restarted voice stays on CPU.
        if (!crashed) { std::error_code ec; std::filesystem::remove(marker, ec); }
        std::cerr << (crashed ? "Voice: GPU inference faulted; retrying on CPU\n" : "Voice: GPU inference failed; retrying on CPU\n");
        text.clear();
        if (load(-1) && run_guarded(pcm, prompt, text, crashed)) return text;
    }
    throw std::runtime_error("speech inference failed");
}
