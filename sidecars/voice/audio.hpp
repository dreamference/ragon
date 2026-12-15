#pragma once

#include <optional>
#include <string>
#include <vector>

// Convert an in-memory browser recording to mono 16 kHz PCM for Whisper.
std::optional<std::vector<float>> decode_audio(const std::string &recording);
