// The bundled FFmpeg decoder for AV1 allocates its own pictures.
// Use the same dav1d library directly so the grant covers its references.
#include <AK/Mutex.h>
#include <LibCore/System.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoDecoder.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <dav1d/dav1d.h>
#include <stdlib.h>

namespace Media::FFmpeg {

class AV1Decoder final : public VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    AV1Decoder(NonnullRefPtr<VideoFramePool> pool, ReadonlyBytes config)
        : m_pool(move(pool))
        , m_timing(CodecID::AV1, config)
    {
    }

    ~AV1Decoder() override
    {
        drop_picture();
        if (m_decoder)
            dav1d_close(&m_decoder);
        m_pool->shed_storage();
    }

    DecoderErrorOr<void> open(ReadonlyBytes config)
    {
        Dav1dSettings settings;
        dav1d_default_settings(&settings);
        settings.n_threads = min(4u, Core::System::hardware_concurrency());
        settings.max_frame_delay = 1;
        settings.frame_size_limit = large_decode_scope() ? 3840 * 2176 : 1920 * 1088;
        settings.allocator = { this, allocate_picture, release_picture };
        settings.logger.callback = nullptr;
        TRY(remember_configuration(config));
        if (auto error = dav1d_open(&m_decoder, &settings); error < 0)
            return decode_error(error);
        return {};
    }

    void set_storage_freed_callback(Function<void()> callback) override { m_pool->set_slot_freed_callback(move(callback)); }
    void set_decode_completed_callback(Function<void(DecodeCompletion)>) override { }
    bool has_any_decode_in_progress() const override { return false; }
    String name() const override { return "dav1d"_string; }
    void signal_end_of_stream() override { m_end = true; }

    void flush() override
    {
        drop_picture();
        dav1d_flush(m_decoder);
        m_timing.flush();
        m_send_config = true;
        m_end = false;
    }

    DecoderErrorOr<void> receive_coded_data(CodedFrame const& frame, DecodeIntent intent) override
    {
        if (m_end)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "The AV1 stream ended"sv);
        if (auto config = frame.new_codec_configuration(); config.has_value())
            TRY(remember_configuration(*config));
        auto prefix = m_send_config ? m_obus.size() : 0;
        auto data = frame.data();
        if (data.is_empty() || data.size() > max_packet - prefix)
            return DecoderError::with_description(DecoderErrorCategory::Invalid, "Invalid AV1 packet size"sv);
        auto key = TRY(m_timing.add(frame, intent));
        Dav1dData packet {};
        auto* bytes = dav1d_data_create(&packet, prefix + data.size());
        if (!bytes)
            return decode_error(DAV1D_ERR(ENOMEM));
        if (prefix)
            memcpy(bytes, m_obus.data(), prefix);
        memcpy(bytes + prefix, data.data(), data.size());
        packet.m.timestamp = static_cast<i64>(key);
        auto error = dav1d_send_data(m_decoder, &packet);
        if (error < 0) {
            dav1d_data_unref(&packet);
            return decode_error(error);
        }
        m_send_config = false;
        return {};
    }

    DecoderErrorOr<NonnullRefPtr<VideoFrame>> take_next_output(ColorMetadata const& container, Optional<AK::Duration>) override
    {
        while (!m_pending.has_value()) {
            auto error = dav1d_get_picture(m_decoder, &m_picture);
            if (error == DAV1D_ERR(EAGAIN))
                return DecoderError::with_description(m_end ? DecoderErrorCategory::EndOfStream : DecoderErrorCategory::NeedsMoreInput, "No AV1 picture is ready"sv);
            if (error < 0)
                return decode_error(error);
            m_pending = m_timing.take(m_picture.m.timestamp);
            if (!m_pending.has_value() || m_pending->intent == DecodeIntent::Reference)
                drop_picture();
        }

        // Keep the result across TryAgain so a slow display never loses its next picture.
        auto const& p = m_picture.p;
        Gfx::IntSize size { p.w, p.h };
        auto depth = static_cast<u8>(p.bpc);
        auto subsampling = p.layout == DAV1D_PIXEL_LAYOUT_I444 ? Subsampling::yuv444()
            : p.layout == DAV1D_PIXEL_LAYOUT_I422 ? Subsampling::yuv422()
                                                  : Subsampling::yuv420();
        auto layout = DECODER_TRY_ALLOC(frame_plane_layout(size, depth, subsampling));
        auto slot = TRY(m_pool->acquire_for_decode(layout.total_byte_count));
        auto color = container;
        color.adopt_specified_values(m_pending->high_dynamic_range_metadata);
        auto const& header = *m_picture.seq_hdr;
        color.cicp.adopt_specified_values({ static_cast<ColorPrimaries>(header.pri),
            static_cast<TransferCharacteristics>(header.trc), static_cast<MatrixCoefficients>(header.mtrx),
            header.color_range ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio });
        auto planes = DECODER_TRY_ALLOC(yuv_data_in_slot(slot.bytes, size, depth, subsampling, color.cicp));
        auto copy = [&](size_t plane, Bytes pixels, Gfx::Size<u32> dimensions) {
            if (plane && p.layout == DAV1D_PIXEL_LAYOUT_I400) {
                if (depth == 8)
                    pixels.fill(128);
                else
                    pixels.reinterpret<u16>().fill(1u << (depth - 1));
                return;
            }
            auto* source = static_cast<u8 const*>(m_picture.data[plane]);
            auto width = dimensions.width() * (depth == 8 ? 1 : 2);
            auto stride = m_picture.stride[plane ? 1 : 0];
            for (u32 row = 0; row < dimensions.height(); ++row)
                memcpy(pixels.data() + row * width, source + row * stride, width);
        };
        auto y = size.to_type<u32>();
        auto uv = subsampling.subsampled_size(y);
        copy(0, planes.y_data(), y);
        copy(1, planes.u_data(), uv);
        copy(2, planes.v_data(), uv);
        auto frame = DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(m_pending->timestamp, m_pending->duration, y, depth, subsampling, move(color), slot.storage, Optional<Gfx::AlphaType> {}));
        drop_picture();
        return frame;
    }

private:
    DecoderErrorOr<void> remember_configuration(ReadonlyBytes config)
    {
        // A container can supply an av1C record or the configuration OBUs alone.
        if (config.size() >= 4 && config[0] == 0x81)
            config = config.slice(4);
        if (config.size() > max_packet)
            return DecoderError::with_description(DecoderErrorCategory::Invalid, "The AV1 configuration is too large"sv);
        m_obus = DECODER_TRY_ALLOC(ByteBuffer::copy(config));
        m_send_config = true;
        return {};
    }

    void drop_picture()
    {
        if (m_picture.ref)
            dav1d_picture_unref(&m_picture);
        m_pending.clear();
    }

    static DecoderError decode_error(int error)
    {
        if (error == DAV1D_ERR(ENOMEM))
            return DecoderError::with_description(DecoderErrorCategory::Memory, "AV1 picture storage is full"sv);
        return DecoderError::format(DecoderErrorCategory::Corrupted, "AV1 decoder error {}", error);
    }

    // dav1d writes whole 128-pixel blocks. Include the stride, unused rows
    // and padding in the reservation before allocating any of the planes.
    static int allocate_picture(Dav1dPicture* picture, void* cookie)
    {
        auto& decoder = *static_cast<AV1Decoder*>(cookie);
        auto const& p = picture->p;
        if (p.w <= 0 || p.h <= 0 || p.w > 32767 || p.h > 32767 || (p.bpc != 8 && p.bpc != 10 && p.bpc != 12))
            return DAV1D_ERR(EINVAL);
        auto rows = round_up_to_power_of_two(static_cast<size_t>(p.h), 128);
        auto stride = round_up_to_power_of_two(static_cast<size_t>(p.w), 128) * (p.bpc == 8 ? 1 : 2);
        auto uv_stride = p.layout == DAV1D_PIXEL_LAYOUT_I444 ? stride : stride / 2;
        auto uv_rows = p.layout == DAV1D_PIXEL_LAYOUT_I400 ? 0 : p.layout == DAV1D_PIXEL_LAYOUT_I420 ? rows / 2 : rows;
        auto y_bytes = rows * stride;
        auto uv_bytes = uv_rows * uv_stride;
        constexpr auto alignment = DAV1D_PICTURE_ALIGNMENT;
        auto bytes = y_bytes + 2 * uv_bytes + 2 * alignment;

        MutexLocker guard { decoder.m_mutex };
        if (bytes > decoder.m_limit - decoder.m_used)
            return DAV1D_ERR(ENOMEM);
        void* storage = nullptr;
        if (posix_memalign(&storage, alignment, bytes) != 0)
            return DAV1D_ERR(ENOMEM);
        decoder.m_used += bytes;
        *static_cast<size_t*>(storage) = bytes;
        picture->allocator_data = storage;
        auto* data = static_cast<u8*>(storage) + alignment;
        picture->data[0] = data;
        picture->data[1] = uv_bytes ? data + y_bytes : nullptr;
        picture->data[2] = uv_bytes ? data + y_bytes + uv_bytes : nullptr;
        picture->stride[0] = stride;
        picture->stride[1] = uv_stride;
        return 0;
    }

    static void release_picture(Dav1dPicture* picture, void* cookie)
    {
        // Worker threads can return a reference while the next picture is decoding.
        auto& decoder = *static_cast<AV1Decoder*>(cookie);
        MutexLocker guard { decoder.m_mutex };
        decoder.m_used -= *static_cast<size_t*>(picture->allocator_data);
        free(picture->allocator_data);
    }

    static constexpr size_t max_packet = 4 * MiB;
    size_t const m_limit { large_decode_scope() ? 160 * MiB : 40 * MiB };
    Mutex m_mutex;
    size_t m_used { 0 };
    Dav1dContext* m_decoder { nullptr };
    Dav1dPicture m_picture {};
    NonnullRefPtr<VideoFramePool> m_pool;
    VideoFramesAwaitingOutput m_timing;
    Optional<VideoFramesAwaitingOutput::Frame> m_pending;
    ByteBuffer m_obus;
    bool m_send_config { true };
    bool m_end { false };
};

DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> FFmpegVideoDecoder::create_av1_decoder(ReadonlyBytes config)
{
    auto pool = DECODER_TRY_ALLOC(VideoFramePool::create(large_decode_scope() ? 64 * MiB : 16 * MiB));
    auto decoder = DECODER_TRY_ALLOC(try_make<AV1Decoder>(move(pool), config));
    TRY(decoder->open(config));
    return NonnullOwnPtr<VideoDecoder> { move(decoder) };
}

}
