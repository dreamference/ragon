#include "audio.hpp"

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/mem.h>
#include <libswresample/swresample.h>
}

#include <algorithm>
#include <chrono>
#include <cstring>

namespace {
constexpr int rate = 16000;
constexpr int max_samples = rate * 60 * 30;

struct Input {
    const std::string &bytes;
    int64_t offset = 0;
    std::chrono::steady_clock::time_point deadline = std::chrono::steady_clock::now() +
                                                     std::chrono::seconds(30);
};

int read_bytes(void *opaque, uint8_t *out, int size) {
    auto &input = *static_cast<Input *>(opaque);
    int count = static_cast<int>(std::min<int64_t>(size, input.bytes.size() - input.offset));
    if (!count) return AVERROR_EOF;
    std::memcpy(out, input.bytes.data() + input.offset, count);
    input.offset += count;
    return count;
}

int64_t seek_bytes(void *opaque, int64_t offset, int mode) {
    auto &input = *static_cast<Input *>(opaque);
    const auto size = static_cast<int64_t>(input.bytes.size());
    mode &= ~AVSEEK_FORCE;
    if (mode == AVSEEK_SIZE) return size;
    if (mode != SEEK_SET && mode != SEEK_CUR && mode != SEEK_END) return AVERROR(EINVAL);
    int64_t base = mode == SEEK_CUR ? input.offset : mode == SEEK_END ? size : 0;
    if (offset < -base || offset > size - base) return AVERROR(EINVAL);
    return input.offset = base + offset;
}

int timed_out(void *opaque) {
    return std::chrono::steady_clock::now() >= static_cast<Input *>(opaque)->deadline;
}

struct Decoder {
    AVFormatContext *format = avformat_alloc_context();
    AVIOContext *io = nullptr;
    AVCodecContext *codec = nullptr;
    AVPacket *packet = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    SwrContext *swr = nullptr;
    AVChannelLayout layout{};
    AVSampleFormat sample_format = AV_SAMPLE_FMT_NONE;
    int sample_rate = 0;
    std::vector<float> pcm;

    ~Decoder() {
        av_channel_layout_uninit(&layout);
        swr_free(&swr);
        av_frame_free(&frame);
        av_packet_free(&packet);
        avcodec_free_context(&codec);
        avformat_close_input(&format);
        if (io) av_freep(&io->buffer);
        avio_context_free(&io);
    }

    bool open(Input &input) {
        if (!packet || !frame || !format) return false;
        constexpr int buf_size = 32 * 1024;
        auto *buffer = static_cast<uint8_t *>(av_malloc(buf_size));
        if (!buffer) return false;
        io = avio_alloc_context(buffer, buf_size, 0, &input, read_bytes, nullptr, seek_bytes);
        if (!io) {
            av_free(buffer);
            return false;
        }
        format->pb = io;
        format->flags |= AVFMT_FLAG_CUSTOM_IO;
        format->interrupt_callback = {timed_out, &input};
        format->max_streams = 16;
        format->probesize = 1024 * 1024;
        format->max_analyze_duration = AV_TIME_BASE;
        // A recording supplies bytes. A demuxer must never open referenced files or URLs.
        format->io_open = [](AVFormatContext *, AVIOContext **, const char *, int, AVDictionary **) {
            return AVERROR(EACCES);
        };
        AVDictionary *options = nullptr;
        av_dict_set(&options, "format_whitelist", "wav,matroska,webm,ogg,mov,mp4,m4a,3gp,3g2,mj2,mp3,aac,flac", 0);
        av_dict_set(&options, "codec_whitelist",
                    "pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8,opus,vorbis,aac,mp3,mp3float,flac", 0);
        int result = avformat_open_input(&format, nullptr, nullptr, &options);
        av_dict_free(&options);
        return result >= 0 && avformat_find_stream_info(format, nullptr) >= 0;
    }

    bool convert(const uint8_t **data, int count) {
        int capacity = swr_get_out_samples(swr, count);
        if (capacity < 0 || capacity > max_samples - static_cast<int>(pcm.size())) return false;
        size_t start = pcm.size();
        if (!capacity) return true;
        pcm.resize(start + capacity);
        auto *out = reinterpret_cast<uint8_t *>(pcm.data() + start);
        int produced = swr_convert(swr, &out, capacity, data, count);
        if (produced < 0) return false;
        pcm.resize(start + produced);
        return true;
    }

    bool receive() {
        for (;;) {
            int result = avcodec_receive_frame(codec, frame);
            if (result == AVERROR(EAGAIN) || result == AVERROR_EOF) return true;
            if (result < 0 || frame->sample_rate < 1000 || frame->sample_rate > 192000 ||
                frame->ch_layout.nb_channels < 1 || frame->ch_layout.nb_channels > 8) return false;
            if (!swr) {
                AVChannelLayout mono = AV_CHANNEL_LAYOUT_MONO;
                sample_format = static_cast<AVSampleFormat>(frame->format);
                sample_rate = frame->sample_rate;
                if (av_channel_layout_copy(&layout, &frame->ch_layout) < 0 ||
                    swr_alloc_set_opts2(&swr, &mono, AV_SAMPLE_FMT_FLT, rate, &layout,
                                        sample_format, sample_rate, 0, nullptr) < 0 ||
                    swr_init(swr) < 0) return false;
            }
            if (frame->sample_rate != sample_rate || frame->format != sample_format ||
                av_channel_layout_compare(&frame->ch_layout, &layout) != 0 ||
                !convert(const_cast<const uint8_t **>(frame->extended_data), frame->nb_samples)) return false;
            av_frame_unref(frame);
        }
    }

    bool decode(Input &input) {
        const AVCodec *decoder = nullptr;
        int stream = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &decoder, 0);
        if (stream < 0 || !decoder) return false;
        codec = avcodec_alloc_context3(decoder);
        if (!codec || avcodec_parameters_to_context(codec, format->streams[stream]->codecpar) < 0) return false;
        codec->thread_count = 1;
        if (avcodec_open2(codec, decoder, nullptr) < 0) return false;
        int result;
        while ((result = av_read_frame(format, packet)) >= 0) {
            if (timed_out(&input)) return false;
            if (packet->stream_index == stream &&
                (avcodec_send_packet(codec, packet) < 0 || !receive())) return false;
            av_packet_unref(packet);
        }
        return result == AVERROR_EOF && avcodec_send_packet(codec, nullptr) >= 0 && receive() &&
               swr && convert(nullptr, 0) && !pcm.empty();
    }
};
}

std::optional<std::vector<float>> decode_audio(const std::string &recording) {
    if (recording.empty()) return std::nullopt;
    Input input{recording};
    Decoder decoder;
    if (!decoder.open(input) || !decoder.decode(input)) return std::nullopt;
    return std::move(decoder.pcm);
}
