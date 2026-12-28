#include "httplib.h"
#include "json.hpp"

#include "audio.hpp"
#include "inference.hpp"

extern "C" {
#include <libavutil/log.h>
}
#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif

#include <charconv>
#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <iostream>
#include <mutex>
#include <string_view>

namespace fs = std::filesystem;
using json = nlohmann::json;

namespace {
constexpr size_t audio_limit = 25 * 1024 * 1024;
constexpr char model_id[] = "Systran/faster-whisper-small";

fs::path binary_directory() {
#ifdef _WIN32
    std::wstring path(32768, L'\0');
    DWORD size = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
    if (size == 0 || size >= path.size()) throw std::runtime_error("cannot locate voice executable");
    return fs::path(path.substr(0, size)).parent_path();
#elif defined(__APPLE__)
    uint32_t size = 0;
    _NSGetExecutablePath(nullptr, &size);
    std::string path(size, '\0');
    if (_NSGetExecutablePath(path.data(), &size)) throw std::runtime_error("cannot locate voice executable");
    return fs::canonical(path.c_str()).parent_path();
#else
    return fs::canonical("/proc/self/exe").parent_path();
#endif
}

void reply(httplib::Response &response, int status, const json &body) {
    response.status = status;
    response.set_content(body.dump(), "application/json");
}

void recognize(const httplib::Request &req, httplib::Response &res, Inference &inference) {
    json missing = json::array();
    for (auto field : {"file", "model"}) {
        if (!req.has_file(field))
            missing.push_back({{"type", "missing"}, {"loc", {"body", field}},
                               {"msg", "Field required"}, {"input", nullptr}});
    }
    if (!missing.empty()) return reply(res, 422, {{"detail", missing}});
    if (req.files.find("model")->second.content != model_id)
        return reply(res, 404, {{"detail", "Speech model is not installed"}});
    if (req.has_file("response_format") && req.files.find("response_format")->second.content != "json")
        return reply(res, 422, {{"detail", "Expected JSON response format"}});
    const auto &bytes = req.files.find("file")->second.content;
    if (bytes.size() > audio_limit) return reply(res, 413, {{"detail", "Recording is too large"}});
    std::string prompt;
    if (req.has_file("prompt")) {
        const auto &value = req.files.find("prompt")->second.content;
        if (value.size() > 8192) return reply(res, 422, {{"detail", "Prompt is too large"}});
        prompt = value;
    }
    auto pcm = decode_audio(bytes);
    if (!pcm) return reply(res, 415, {{"detail", "Failed to decode audio. The provided file type is not supported."}});
    reply(res, 200, {{"text", inference.transcribe(*pcm, prompt)}});
}

int serve(const std::vector<std::string> &args) {
    int port = 8100;
    bool allow_gpu = true;
    fs::path modules = binary_directory();
    fs::path model = modules.parent_path() / "models" / "ggml-small.bin";
#ifdef _WIN32
    if (auto *root = _wgetenv(L"ProgramData")) model = fs::path(root) / "Ragon" / "models" / "ggml-small.bin";
#endif
    fs::path data_dir;
    for (size_t i = 0; i < args.size(); ++i) {
        const std::string &key = args[i];
        if (key == "--help") {
            std::cout << "ragon-voice [--port PORT] [--model PATH] [--data DIR] [--device auto|cpu]\n";
            return 0;
        }
        if (++i == args.size()) throw std::runtime_error("missing voice option value");
        const auto &value = args[i];
        if (key == "--port") {
            auto parsed = std::from_chars(value.data(), value.data() + value.size(), port);
            if (parsed.ec != std::errc{} || parsed.ptr != value.data() + value.size() || port < 1 || port > 65535)
                throw std::runtime_error("invalid voice port");
        } else if (key == "--data") {
            data_dir = fs::u8path(value);
        } else if (key == "--model") {
            model = fs::u8path(value);
        } else if (key == "--device" && (value == "cpu" || value == "auto")) {
            allow_gpu = value == "auto";
        } else {
            throw std::runtime_error("invalid voice option (see --help)");
        }
    }

    // Decoder messages can include file metadata. Keep audio and prompts out of the service log.
    av_log_set_level(AV_LOG_QUIET);
    httplib::Server server;
    server.set_address_family(AF_INET);
    server.set_socket_options([](socket_t socket) {
        int yes = 1;
#ifdef _WIN32
        setsockopt(socket, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, reinterpret_cast<const char *>(&yes), sizeof(yes));
#else
        setsockopt(socket, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
#endif
    });
    server.new_task_queue = [] { return new httplib::ThreadPool(3, 4); };
    server.set_read_timeout(10).set_write_timeout(10).set_keep_alive_max_count(1);
    static constexpr size_t form_limit = audio_limit + 65536;
    server.set_payload_max_length(form_limit);
    // Both clients send a known-length form. Check framing before the HTTP library reads it.
    server.set_pre_routing_handler([](const httplib::Request &req, httplib::Response &res) {
        if (req.has_header("Transfer-Encoding") ||
            (req.method == "POST" && !req.has_header("Content-Length"))) {
            reply(res, 411, {{"detail", "A recording needs a content length"}});
            return httplib::Server::HandlerResponse::Handled;
        }
        if (req.has_header("Content-Length")) {
            auto field = req.get_header_value("Content-Length");
            size_t length = 0;
            auto parsed = std::from_chars(field.data(), field.data() + field.size(), length);
            if (parsed.ec != std::errc{} || parsed.ptr != field.data() + field.size() ||
                req.get_header_value_count("Content-Length") != 1 || length > form_limit) {
                reply(res, 413, {{"detail", "Recording is too large or its length is invalid"}});
                return httplib::Server::HandlerResponse::Handled;
            }
        }
        return httplib::Server::HandlerResponse::Unhandled;
    });
    in_addr loopback{};
    loopback.s_addr = htonl(INADDR_LOOPBACK);
    char address[INET_ADDRSTRLEN]{};
    if (!inet_ntop(AF_INET, &loopback, address, sizeof(address)) || !server.bind_to_port(address, port))
        throw std::runtime_error("cannot bind loopback speech port " + std::to_string(port) +
                                 ". If it is in use, stop the program that holds it or choose another with --port.");
    Inference inference(modules, model.u8string(), allow_gpu, data_dir);
    std::mutex slot;
    using Clock = std::chrono::steady_clock;
    auto last_request = Clock::now();
    bool stopping = false;
    const auto *mode = std::getenv("RAGON_SIDECAR_START_MODE");
    const bool on_demand = mode && std::string_view(mode) == "on_demand";
    server.Get("/health", [&](const httplib::Request &, httplib::Response &res) {
        // The supervisor probes even an idle process. Health probes do not count as voice activity.
        if (on_demand) {
            std::unique_lock<std::mutex> idle(slot, std::try_to_lock);
            if (idle && !stopping && Clock::now() - last_request >= std::chrono::minutes(5)) {
                stopping = true;
                server.stop();
            }
        }
        if (!inference.available()) return reply(res, 503, {{"status", "unavailable"}});
        reply(res, 200, {{"status", "ok"}, {"backend", inference.using_gpu() ? "vulkan" : "cpu"},
                         {"gpu_reserve_mib", Inference::gpu_reserve_mib}});
    });
    server.Post("/v1/audio/transcriptions", [&](const httplib::Request &req, httplib::Response &res) {
        std::unique_lock<std::mutex> work(slot, std::try_to_lock);
        if (!work || stopping) return reply(res, 429, {{"detail", "Speech service is busy"}});
        last_request = Clock::now();
        recognize(req, res, inference);
        last_request = Clock::now();
    });
    server.set_exception_handler([](const httplib::Request &, httplib::Response &res, std::exception_ptr) {
        reply(res, 500, {{"detail", "Speech inference failed"}});
    });
    std::cerr << "Voice ready on loopback port " << port << " (" << (inference.using_gpu() ? "Vulkan" : "CPU") << ")\n";
    return server.listen_after_bind() ? 0 : 1;
}
}

#ifdef _WIN32
int wmain(int argc, wchar_t **argv) {
#else
int main(int argc, char **argv) {
#endif
    try {
        std::vector<std::string> args;
        for (int i = 1; i < argc; ++i) args.push_back(fs::path(argv[i]).u8string());
        return serve(args);
    } catch (const std::exception &error) {
        std::cerr << "Voice: " << error.what() << '\n';
        return 1;
    }
}
