// Included by WebContent. The browser owns the paper and output socket.
// WebContent lays out the same document the user saw, including edits.
namespace {

static bool starts_print_page(Web::CSS::Keyword keyword)
{
    using Web::CSS::Keyword;
    return keyword == Keyword::Page || keyword == Keyword::Always
        || keyword == Keyword::Left || keyword == Keyword::Right
        || keyword == Keyword::Recto || keyword == Keyword::Verso;
}

struct PrintRange {
    int top;
    int bottom;
};

static bool paginate_document(Web::DOM::Document& document, Web::Page& page, Web::Compositor::PrintJob& job)
{
    using namespace Web;
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::ProcessScreenshot);
    auto const* root = document.layout_node(read);
    if (!root || !Painting::has_committed_box(*root))
        return false;
    auto overflow = Painting::scrollable_overflow_rect(*root);
    if (!overflow.has_value())
        return false;
    auto extent = page.enclosing_device_rect(overflow.value()).to_type<int>();
    int width = extent.right();
    int height = extent.bottom();
    if (width < 1 || width > 32768 || height < 1 || height > 2000000)
        return false;
    job.document = { width, height };
    auto sheet = static_cast<int>(static_cast<i64>(width) * (job.paper.height() - 72000) / (job.paper.width() - 72000));
    if (sheet <= 0)
        return false;

    Vector<i32> forced;
    Vector<PrintRange> keep;
    size_t count = 0;
    size_t link_bytes = 0;
    document.for_each_in_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
        if (++count > 200000)
            return TraversalDecision::Break;
        auto const* node = element.layout_node(read);
        if (!node || !Painting::has_committed_box(*node))
            return TraversalDecision::Continue;
        auto style = element.computed_style();
        if (!style)
            return TraversalDecision::Continue;
        auto const& tag = element.local_name();
        auto bounds = tag == HTML::TagNames::a ? Painting::border_box_rect_of_fragments(*node) : Painting::absolute_border_box_rect(*node);
        auto box = page.enclosing_device_rect(bounds).to_type<int>();
        if (box.is_empty())
            return TraversalDecision::Continue;
        auto keyword = [&](CSS::PropertyID id) {
            auto value = style->computed_style_value(id);
            return value ? value->to_keyword() : CSS::Keyword::Auto;
        };
        if (starts_print_page(keyword(CSS::PropertyID::BreakBefore)))
            forced.append(box.top());
        if (starts_print_page(keyword(CSS::PropertyID::BreakAfter)))
            forced.append(box.bottom());
        auto inside = keyword(CSS::PropertyID::BreakInside);
        if (box.height() <= sheet && (inside == CSS::Keyword::Avoid || inside == CSS::Keyword::AvoidPage
                || tag == HTML::TagNames::tr || tag == HTML::TagNames::img || tag == HTML::TagNames::li
                || tag == HTML::TagNames::p || tag == HTML::TagNames::h1 || tag == HTML::TagNames::h2
                || tag == HTML::TagNames::h3 || tag == HTML::TagNames::h4 || tag == HTML::TagNames::h5 || tag == HTML::TagNames::h6))
            keep.append(PrintRange { box.top(), box.bottom() });

        if (tag == HTML::TagNames::a && job.links.size() < 4096 && link_bytes < MiB) {
            auto href = element.attribute(HTML::AttributeNames::href);
            if (href.has_value() && href->length_in_code_units() <= 4096) {
                auto url = document.encoding_parse_url(href.value());
                if (url.has_value() && !url->includes_credentials() && (url->scheme() == "https"sv || url->scheme() == "http"sv)) {
                    auto text = url->serialize();
                    if (text.bytes_as_string_view().length() <= 4096) {
                        link_bytes += text.bytes_as_string_view().length();
                        job.link_rects.append(box);
                        job.links.append(move(text));
                    }
                }
            }
        }
        return TraversalDecision::Continue;
    });
    if (count > 200000)
        return false;

    quick_sort(forced);
    quick_sort(keep, [](PrintRange const& a, PrintRange const& b) { return a.top < b.top; });
    size_t hard = 0;
    size_t first = 0;
    for (int top = 0; top < height;) {
        if (job.bottoms.size() >= 500)
            return false;
        while (hard < forced.size() && forced[hard] <= top)
            ++hard;
        int bottom = min(height, top + sheet);
        if (hard < forced.size() && forced[hard] <= bottom) {
            bottom = forced[hard];
        } else if (bottom < height) {
            // Rounding a CSS viewport up to a device pixel must not add a
            // blank sheet. Move a split row to the next sheet if it fits.
            if (height - bottom == 1 && job.paper.width() - 72000 <= width * 1000) {
                bottom = height;
            } else {
                while (first < keep.size() && keep[first].top <= top)
                    ++first;
                for (size_t i = first; i < keep.size() && keep[i].top < bottom; ++i) {
                    if (keep[i].bottom > bottom)
                        bottom = keep[i].top;
                }
            }
        }
        job.bottoms.append(bottom);
        top = bottom;
    }
    return true;
}

}

void ConnectionFromClient::print_document(Web::PageId page_id, Web::HTML::CrossProcessId expected, Gfx::IntSize paper, IPC::File output)
{
    auto client = page(page_id);
    if (!client.has_value() || paper.width() < 144000 || paper.width() > 1440000 || paper.height() < 144000 || paper.height() > 1440000)
        return;
    auto& page = client->page();
    if (!page.has_local_traversable())
        return;
    auto navigable = page.local_traversable();
    if (!navigable->has_compositor_context())
        return;
    auto document = navigable->active_document();
    if (!document || !document->is_fully_active() || document->id() != expected || document->uses_print_media())
        return;

    auto original = navigable->viewport_size();
    document->set_print_media(true);
    ScopeGuard restore = [&] {
        document->set_print_media(false);
        if (navigable->has_been_destroyed())
            return;
        navigable->set_viewport_size(original);
        if (document->is_fully_active()) {
            document->set_needs_to_record_display_list();
            document->update_layout(Web::DOM::UpdateLayoutReason::ProcessScreenshot);
        }
    };

    document->run_the_printing_steps([&] {
        if (!navigable->has_compositor_context() || document->id() != expected)
            return;
        // A CSS pixel is 3/4 of a point. Leave 36 points on every edge.
        navigable->set_viewport_size({ Web::CSSPixels::nearest_value_for((paper.width() - 72000) / 750.0), Web::CSSPixels::nearest_value_for((paper.height() - 72000) / 750.0) });
        document->set_needs_to_record_display_list();
        Web::Compositor::PrintJob job { paper, {}, {}, {}, {}, move(output) };
        if (!paginate_document(*document, page, job))
            return;
        page.prepare_canvas_contexts_for_compositing();
        auto children = navigable->hosted_inclusive_descendant_navigables();
        for (auto& child : children.in_reverse()) {
            if (child.ptr() != navigable.ptr())
                child->paint_next_frame_if_needed(Web::DOM::UpdateLayoutReason::ProcessScreenshot);
        }
        Web::HTML::PaintConfig config { .records_whole_document = true, .canvas_fill_rect = Gfx::IntRect { {}, job.document } };
        if (!navigable->commit_frame(config))
            return;
        Web::HTML::main_thread_event_loop().take_committed_frames_in();
        navigable->compositor_context().request_pdf(move(job));
    });
}
