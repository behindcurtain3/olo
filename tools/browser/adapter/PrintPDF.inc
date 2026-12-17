// Included by the Compositor. The recorder captures the page once on
// the owning thread. The PDF worker replays only the records intersecting
// each sheet. It never calls back into the page or the live compositor.

namespace {

Atomic<bool> s_writing_pdf { false };

static void write_pdf(int fd, SkPicture const& picture, Gfx::IntSize paper, Gfx::IntSize content, Vector<i32> const& bottoms, Vector<Gfx::IntRect> const& link_rects, Vector<String> const& links)
{
    bool failed = false;
    auto stream = browser_pdf_stream(fd, failed);
    SkPDF::Metadata information;
    information.fCreator = SkString("Olo Browser");
    information.fRasterDPI = 144;
    information.allowNoJpegs = true;
    auto pdf = SkPDF::MakeDocument(stream.get(), information);
    if (!pdf)
        return;
    constexpr float margin = 36;
    auto width = paper.width() / 1000.0f;
    auto height = paper.height() / 1000.0f;
    auto scale = (width - margin * 2) / content.width();
    i32 top = 0;
    for (auto bottom : bottoms) {
        if (bottom <= top || bottom > content.height() || (bottom - top) * scale > height - 2 * margin + 1 || failed) {
            pdf->abort();
            return;
        }
        auto* canvas = pdf->beginPage(width, height);
        if (!canvas) {
            pdf->abort();
            return;
        }
        canvas->translate(margin, margin);
        canvas->scale(scale, scale);
        canvas->translate(0, -top);
        auto page = SkRect::MakeLTRB(0, top, content.width(), bottom);
        canvas->clipRect(page);
        canvas->drawPicture(&picture);
        for (size_t i = 0; i < links.size(); ++i) {
            auto const& box = link_rects[i];
            auto bounds = SkRect::MakeXYWH(box.x(), box.y(), box.width(), box.height());
            if (!bounds.intersect(page))
                continue;
            auto url = links[i].bytes_as_string_view();
            if (url.length() > 4096 || (!url.starts_with("https://"sv) && !url.starts_with("http://"sv)))
                continue;
            auto data = SkData::MakeWithCString(links[i].to_byte_string().characters());
            SkAnnotateRectWithURL(canvas, bounds, data.get());
        }
        pdf->endPage();
        top = bottom;
    }
    pdf->close();
}

}

void CompositorState::request_pdf(Web::CompositorContextId context_id, Gfx::IntSize paper, Gfx::IntSize document, Vector<i32> bottoms, Vector<Gfx::IntRect> link_rects, Vector<String> links, IPC::File output)
{
    if (!presented_context_if_present(context_id)
        || paper.width() < 144000 || paper.width() > 1440000 || paper.height() < 144000 || paper.height() > 1440000
        || document.width() < 1 || document.width() > 32768 || document.height() < 1 || document.height() > 2000000
        || bottoms.is_empty() || bottoms.size() > 500 || bottoms.last() != document.height()
        || link_rects.size() != links.size() || links.size() > 4096)
        return;
    bool idle = false;
    if (!s_writing_pdf.compare_exchange_strong(idle, true))
        return;
    ArmedScopeGuard clear_busy = [] { s_writing_pdf.store(false); };
    SkRTreeFactory tree;
    SkPictureRecorder recorder;
    auto* canvas = recorder.beginRecording(document.width(), document.height(), &tree);
    if (!canvas)
        return;
    {
        auto surface = Gfx::PaintingSurface::wrap_recording(document, *canvas);
        if (!RustFFI::compositor_core_record_document(m_core, context_id.value(), surface.ptr(), now_nanoseconds()))
            return;
    }
    auto picture = recorder.finishRecordingAsPicture();
    if (!picture || picture->approximateBytesUsed() > 64 * MiB)
        return;
    auto worker = Threading::Thread::try_create("Browser PDF"sv, [picture = move(picture), output = move(output), document, paper, bottoms = move(bottoms), link_rects = move(link_rects), links = move(links)] {
        write_pdf(output.fd(), *picture, paper, document, bottoms, link_rects, links);
        s_writing_pdf.store(false);
        return static_cast<intptr_t>(0);
    });
    if (worker.is_error() || worker.value()->try_start().is_error())
        return;
    clear_busy.disarm();
    worker.value()->detach();
}
