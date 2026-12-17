// Build with the engine's copy of libvpx. The synthetic clip contains
// two moving bars and a frame counter so a stalled decoder is visible.
#include <opus/opus.h>
#include <png.h>
#include <vpx/vp8cx.h>
#include <vpx/vpx_encoder.h>
#include <algorithm>
#include <bit>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iostream>
#include <memory>
#include <numbers>
#include <string_view>
#include <vector>

using Bytes = std::vector<uint8_t>;

static Bytes integer(uint64_t value, unsigned bytes = 0)
{
    if (!bytes)
        bytes = std::max(1U, (unsigned(std::bit_width(value)) + 7) / 8);
    Bytes result;
    while (bytes)
        result.push_back(value >> (8 * --bytes));
    return result;
}

static void append(Bytes& data, Bytes const& value)
{
    data.insert(data.end(), value.begin(), value.end());
}

static void element(Bytes& output, uint32_t id, Bytes const& contents)
{
    append(output, integer(id));
    unsigned bytes = 1;
    while (contents.size() >= (uint64_t(1) << (7 * bytes)) - 1)
        ++bytes;
    append(output, integer((uint64_t(1) << (7 * bytes)) | contents.size(), bytes));
    append(output, contents);
}

static void check(vpx_codec_err_t code)
{
    if (code != VPX_CODEC_OK) {
        std::cerr << vpx_codec_err_to_string(code) << '\n';
        std::exit(1);
    }
}

// Keep an actual compressed poster on the wire. A colour fill would
// bypass the image decoder and give the grid the wrong memory footprint.
static bool poster(char const* path)
{
    png_image image {};
    image.version = PNG_IMAGE_VERSION;
    image.width = 320;
    image.height = 180;
    image.format = PNG_FORMAT_RGB;
    Bytes pixels(PNG_IMAGE_SIZE(image));
    auto set = [&](int x, int y, int r, int g, int b) {
        auto* p = pixels.data() + (y * image.width + x) * 3;
        p[0] = r;
        p[1] = g;
        p[2] = b;
    };
    for (int x = 0; x < 320; ++x) {
        auto far = 116 + 8 * std::sin(x * 0.045) - 6 * std::sin(x * 0.078) - 4 * std::sin(x * 0.14);
        auto near = 140 - 15 * std::sin(x * 0.027) + 4 * std::sin(x * 0.105);
        for (int y = 0; y < 180; ++y) {
            auto glow = std::pow(std::min(y / 130., 1.), 1.6);
            set(x, y, 20 + 227 * glow, 34 + 124 * glow, 75 + 51 * glow);
            if (y < 82 && ((x * 973u + y * 7147u + x * y * 541u) % 641u) == 2u)
                set(x, y, 195, 213, 245);
            if ((x - 217) * (x - 217) + (y - 62) * (y - 62) < 15 * 15)
                set(x, y, 255, 242, 199);
            if (y >= far)
                set(x, y, 58, 66, 104);
            if (y >= near)
                set(x, y, 22, 32, 64);
        }
    }
    auto ok = png_image_write_to_file(&image, path, 0, pixels.data(), 0, nullptr);
    png_image_free(&image);
    return ok;
}

// The flash halfway through each second shares a timestamp with a
// 1 kHz tone. Capture the tone at the test speaker, outside Browser.
static void add_audio_track(Bytes& tracks, OpusEncoder* encoder)
{
    int delay = 0;
    if (opus_encoder_ctl(encoder, OPUS_GET_LOOKAHEAD(&delay)) != OPUS_OK)
        std::exit(1);
    Bytes track, audio;
    element(track, 0xd7, integer(2));
    element(track, 0x73c5, integer(2));
    element(track, 0x83, integer(2));
    element(track, 0x86, { 'A', '_', 'O', 'P', 'U', 'S' });
    // OpusHead uses little-endian fields, including pre-skip and 48 kHz.
    element(track, 0x63a2, { 'O', 'p', 'u', 's', 'H', 'e', 'a', 'd', 1, 1,
        uint8_t(delay), uint8_t(delay >> 8), 0x80, 0xbb, 0, 0, 0, 0, 0 });
    element(track, 0x56aa, integer(delay * 1000000000ULL / 48000));
    element(track, 0x56bb, integer(80000000));
    element(audio, 0xb5, integer(std::bit_cast<uint64_t>(48000.), 8));
    element(audio, 0x9f, integer(1));
    element(track, 0xe1, audio);
    element(tracks, 0xae, track);
}

static void add_sound(Bytes& cluster, OpusEncoder* encoder, int ms)
{
    opus_int16 samples[960] {};
    if (ms == 500) {
        for (int i = 0; i < 960; ++i)
            samples[i] = static_cast<opus_int16>(12000 * std::sin(i * std::numbers::pi / 24));
    }
    unsigned char data[1275];
    int size = opus_encode(encoder, samples, 960, data, sizeof(data));
    if (size < 0) {
        std::cerr << opus_strerror(size) << '\n';
        std::exit(1);
    }
    Bytes block { 0x82 };
    append(block, integer(ms, 2));
    block.push_back(0x80);
    block.insert(block.end(), data, data + size);
    element(cluster, 0xa3, block);
}

int main(int argc, char** argv)
{
    bool const large = argc == 4 && std::string_view(argv[3]) == "--large";
    bool const playback = argc == 4 && std::string_view(argv[3]) == "--playback";
    if (argc != 3 && !large && !playback)
        return 2;
    if (!poster(argv[2]))
        return 1;
    int const width = large ? 2920 : 1920;
    int const height = large ? 2000 : 1080;
    int const fps = playback ? 60 : 24;
    int const seconds = playback ? 30 : 4;
    int const frames = fps * seconds;
    auto* codec = vpx_codec_vp9_cx();
    vpx_codec_enc_cfg_t config {};
    check(vpx_codec_enc_config_default(codec, &config, 0));
    config.g_w = width;
    config.g_h = height;
    config.g_timebase = { 1, fps };
    config.g_threads = 4;
    config.g_lag_in_frames = 0;
    config.rc_target_bitrate = 2400;
    config.kf_max_dist = fps;
    vpx_codec_ctx_t context {};
    check(vpx_codec_enc_init(&context, codec, &config, 0));
    check(vpx_codec_control(&context, VP8E_SET_CPUUSED, 7));
    vpx_image_t image {};
    if (!vpx_img_alloc(&image, VPX_IMG_FMT_I420, width, height, 1))
        return 1;

    Bytes header, file;
    element(header, 0x4286, integer(1));
    element(header, 0x42f7, integer(1));
    element(header, 0x42f2, integer(4));
    element(header, 0x42f3, integer(8));
    element(header, 0x4282, { 'w', 'e', 'b', 'm' });
    element(header, 0x4287, integer(4));
    element(header, 0x4285, integer(2));
    element(file, 0x1a45dfa3, header);
    Bytes segment, info, tracks, track, video;
    element(info, 0x2ad7b1, integer(1000000));
    element(info, 0x4489, integer(std::bit_cast<uint64_t>(double(seconds * 1000)), 8));
    element(info, 0x4d80, { 'O', 'l', 'o' });
    element(info, 0x5741, { 'O', 'l', 'o' });
    element(segment, 0x1549a966, info);
    element(track, 0xd7, integer(1));
    element(track, 0x73c5, integer(1));
    element(track, 0x83, integer(1));
    element(track, 0x86, { 'V', '_', 'V', 'P', '9' });
    element(track, 0x23e383, integer(1000000000 / fps));
    element(video, 0xb0, integer(width));
    element(video, 0xba, integer(height));
    element(track, 0xe0, video);
    element(tracks, 0xae, track);
    std::unique_ptr<OpusEncoder, decltype(&opus_encoder_destroy)> audio(nullptr, opus_encoder_destroy);
    if (playback) {
        audio.reset(opus_encoder_create(48000, 1, OPUS_APPLICATION_AUDIO, nullptr));
        if (!audio)
            return 1;
        add_audio_track(tracks, audio.get());
    }
    element(segment, 0x1654ae6b, tracks);
    int next_sound = 0;
    int encoded = 0;
    Bytes cluster;
    for (int n = 0; n < frames; ++n) {
        for (int y = 0; y < height; ++y) {
            auto* row = image.planes[0] + y * image.stride[0];
            std::memset(row, 36 + y * 128 / height, width);
            auto start = (width - 120) * n / frames;
            std::memset(row + start, 218, 120);
            int bar = playback ? n * 10 % height : n * 10;
            if (y > bar && y < bar + 64)
                std::memset(row, 180, width);
            if (playback && n % fps == fps / 2 && y < 250)
                std::memset(row, 235, width);
            if (y > 820 && y < 948) {
                for (int i = 0; i < (playback ? 11 : 7); ++i)
                    std::memset(row + 90 + 150 * i, (n & (1 << i)) ? 220 : 18, 128);
            }
        }
        for (int y = 0; y < height / 2; ++y) {
            std::memset(image.planes[1] + y * image.stride[1], 168 - y / 10, width / 2);
            std::memset(image.planes[2] + y * image.stride[2], 100 + (playback ? n % fps : n), width / 2);
        }
        check(vpx_codec_encode(&context, &image, n, 1, n % fps == 0 ? VPX_EFLAG_FORCE_KF : 0, VPX_DL_REALTIME));
        vpx_codec_iter_t iter = nullptr;
        while (auto* packet = vpx_codec_get_cx_data(&context, &iter)) {
            if (packet->kind != VPX_CODEC_CX_FRAME_PKT)
                continue;
            auto const& frame = packet->data.frame;
            if (frame.pts != n)
                return 1;
            if (n % fps == 0) {
                if (n != 0)
                    element(segment, 0x1f43b675, cluster);
                cluster.clear();
                element(cluster, 0xe7, integer(n * 1000 / fps));
            }
            while (audio && next_sound <= n * 1000 / fps) {
                add_sound(cluster, audio.get(), next_sound % 1000);
                next_sound += 20;
            }
            Bytes block { 0x81 };
            append(block, integer(n % fps * 1000 / fps, 2));
            block.push_back(frame.flags & VPX_FRAME_IS_KEY ? 0x80 : 0);
            auto* data = static_cast<uint8_t const*>(frame.buf);
            block.insert(block.end(), data, data + frame.sz);
            element(cluster, 0xa3, block);
            ++encoded;
        }
    }
    vpx_img_free(&image);
    check(vpx_codec_destroy(&context));
    if (encoded != frames)
        return 1;
    element(segment, 0x1f43b675, cluster);
    element(file, 0x18538067, segment);
    std::ofstream output(argv[1], std::ios::binary);
    output.write(reinterpret_cast<char const*>(file.data()), file.size());
    return output.flush().good() ? 0 : 1;
}
