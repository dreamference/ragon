#pragma once

#include <atomic>
#include <filesystem>
#include <memory>
#include <string>
#include <vector>

#include "whisper.h"

class Inference {
public:
    // The supervisor budgets this amount before allowing GPU placement.
    static constexpr unsigned gpu_reserve_mib = 1280;
    Inference(const std::filesystem::path &modules, const std::string &model, bool allow_gpu);
    bool available() const { return ready.load(); }
    bool using_gpu() const { return gpu.load(); }
    // Called by one request at a time; each request starts with a fresh prompt.
    std::string transcribe(const std::vector<float> &pcm, const std::string &prompt);

private:
    bool load(int device);
    bool run(const std::vector<float> &pcm, const std::string &prompt, std::string &text);
    // Windows: run() on a large-stack thread under SEH. Sets crashed on a hardware fault.
    bool run_guarded(const std::vector<float> &pcm, const std::string &prompt, std::string &text, bool &crashed);
    std::string model;
    std::filesystem::path marker;
    std::atomic<bool> gpu{false};
    std::atomic<bool> ready{false};
    std::unique_ptr<whisper_context, decltype(&whisper_free)> context{nullptr, whisper_free};
};
