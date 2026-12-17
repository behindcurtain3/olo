// Called after load and after a user action that could open a setup
// step. Only the square in the visible top document leaves WebContent.
namespace {

static bool otp_label(String const& label)
{
    auto text = label.to_ascii_lowercase();
    return text.contains("authenticator"sv) || text.contains("two-factor"sv)
        || text.contains("two factor"sv) || text.contains("two-step"sv)
        || text.contains("2fa"sv) || text.contains("one-time"sv)
        || text.contains("qr code"sv) || text.contains("scan the"sv)
        || text.contains("totp"sv) || text.contains("mfa"sv);
}

static bool near_otp_instructions(Web::DOM::Element& element)
{
    auto alt = element.get_attribute_value(Web::HTML::AttributeNames::alt);
    if (alt.length_in_code_units() <= 256 && otp_label(alt.to_utf8()))
        return true;
    Web::Layout::ForcedReadScope read { element.document() };
    auto ancestor = element.parent_element();
    for (unsigned depth = 0; ancestor && depth < 3; ++depth, ancestor = ancestor->parent_element()) {
        bool found = false;
        unsigned visited = 0;
        ancestor->for_each_in_inclusive_subtree([&](Web::DOM::Node& node) {
            if (++visited >= 128)
                return Web::TraversalDecision::Break;
            auto* text = as_if<Web::DOM::Text>(node);
            if (text && text->layout_node(read) && text->data().length_in_code_units() < 512 && otp_label(text->data().to_utf8())) {
                found = true;
                return Web::TraversalDecision::Break;
            }
            return Web::TraversalDecision::Continue;
        });
        if (found)
            return true;
    }
    return false;
}

}

void ConnectionFromClient::scan_otp_setup(Web::PageId page_id, Web::HTML::CrossProcessId expected, u64 request)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !page->page().has_local_traversable())
        return;
    auto navigable = page->page().local_traversable();
    auto document = navigable->active_document();
    if (!document || document->id() != expected || !document->is_fully_active())
        return;

    auto& seen = m_scanned_images.ensure(page_id.value());
    if (seen.document != expected) {
        seen.document = expected;
        seen.nodes.clear();
    }
    if (seen.nodes.size() >= 16)
        return;
    unsigned visited = 0;
    unsigned pictures = 0;
    Gfx::IntRect crop;
    i64 node_id = 0;
    auto viewport = Gfx::IntRect { {}, navigable->viewport_size().to_type<int>() };
    document->for_each_in_inclusive_subtree([&](Web::DOM::Node& node) {
        if (++visited >= 4096 || pictures >= 48)
            return Web::TraversalDecision::Break;
        auto* element = as_if<Web::DOM::Element>(node);
        if (!element || (element->local_name() != "img"sv && element->local_name() != "svg"sv && element->local_name() != "canvas"sv))
            return Web::TraversalDecision::Continue;
        ++pictures;
        if (seen.nodes.contains_slow(element->unique_id().value()))
            return Web::TraversalDecision::Continue;
        auto box = element->get_bounding_client_rect();
        auto rect = box.to_type<int>();
        if (min(rect.width(), rect.height()) < 90 || max(rect.width(), rect.height()) > 600
            || abs(rect.width() - rect.height()) * 8 > max(rect.width(), rect.height())
            || !viewport.contains(rect) || !visible_field(*element) || !near_otp_instructions(*element))
            return Web::TraversalDecision::Continue;
        crop = page->page().enclosing_device_rect(box).to_type<int>();
        node_id = element->unique_id().value();
        return Web::TraversalDecision::Break;
    });
    if (crop.is_empty() || crop.width() > 1200 || crop.height() > 1200)
        return;
    auto pixels = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, crop.size());
    if (pixels.is_error())
        return;
    auto bitmap = pixels.release_value();
    seen.nodes.append(node_id);
    auto captured = [connection = make_weak_ptr<ConnectionFromClient>(), bitmap, page_id, request, expected](auto result) {
        if (result != Web::Compositor::ScreenshotResult::Taken || !connection)
            return;
        Web::Platform::run_on_thread_pool<String>([bitmap]() -> String {
            auto png = Gfx::PNGWriter::encode(*bitmap);
            if (png.is_error() || png.value().size() > 1536 * 1024)
                return {};
            auto data = encode_base64(png.value());
            if (data.is_error())
                return {};
            return data.release_value();
        }, [connection, page_id, request, expected](String image) {
            if (connection && !image.is_empty())
                connection->async_did_scan_otp_setup(page_id, expected, request, move(image));
        });
    };
    navigable->render_screenshot(bitmap, Web::HTML::PaintConfig { .canvas_fill_rect = crop }, move(captured), crop.location());
}
