// Included by WebContent. A query takes one snapshot of the document.
// There is no observer on inactive pages and no script in a site's realm.

namespace {

static bool protected_control(Web::DOM::Node const& node)
{
    using namespace Web::HTML;
    if (auto const* input = as_if<HTMLInputElement>(node))
        return input->type_state() == HTMLInputElement::TypeAttributeState::FileUpload || protected_input(*input);
    auto const* element = as_if<Web::DOM::Element>(node);
    return element && (is<HTMLTextAreaElement>(*element) || element->is_editing_host()) && protected_input(*element);
}

static String limited_text(String const& input)
{
    auto bytes = input.bytes_as_string_view();
    if (bytes.length() <= 8192)
        return input;
    return String::from_utf8_with_replacement_character(bytes.substring_view(0, 8192));
}

static bool hits_control(Web::DOM::Element& element, Gfx::IntRect rect)
{
    if (rect.is_empty())
        return false;
    auto const* target = element.document().element_from_point(
        rect.x() + rect.width() * .5, rect.y() + rect.height() * .5);
    return target && element.is_shadow_including_inclusive_ancestor_of(*target);
}

static Web::HTML::FormAssociatedTextControlElement* text_control(Web::DOM::Element* element)
{
    if (auto* input = as_if<Web::HTML::HTMLInputElement>(element); input && input->selection_applies())
        return input;
    return as_if<Web::HTML::HTMLTextAreaElement>(element);
}

static String snapshot_document(Web::DOM::Document& document, Gfx::IntRect viewport)
{
    using namespace Web;
    auto nodes = document.build_accessibility_node_data();
    WebView::resolve_accessibility_bounds(nodes);
    JsonArray tree;
    HashTable<i64> masked;
    size_t total = 0;
    for (auto const& node : nodes) {
        if (masked.contains(node.parent_id)) {
            masked.set(node.id);
            continue;
        }
        auto* source = node.id > 0 ? DOM::Node::from_unique_id(UniqueNodeID(node.id)) : nullptr;
        if (source && &source->document() != &document)
            continue;
        bool sensitive = node.is_password || (source && protected_control(*source));
        if (sensitive)
            masked.set(node.id);
        auto* element = as_if<DOM::Element>(source);
        JsonObject item;
        item.set("id"sv, node.id);
        item.set("parent"sv, node.parent_id);
        item.set("role"sv, node.role.to_utf16_string().to_utf8());
        item.set("name"sv, sensitive ? String {} : limited_text(node.name));
        auto rect = node.bounds;
        auto visible = rect.intersected(viewport);
        item.set("x"sv, rect.x());
        item.set("y"sv, rect.y());
        item.set("w"sv, rect.width());
        item.set("h"sv, rect.height());
        u32 flags = 0;
        if (node.is_focused)
            flags |= 1;
        if (node.is_disabled || sensitive)
            flags |= 2;
        if (node.is_editable && !node.is_read_only && !sensitive)
            flags |= 4;
        if (node.is_selected)
            flags |= 8;
        if (sensitive)
            flags |= 16;
        if (node.is_multi_line)
            flags |= 32;
        if (element && element->is_focusable())
            flags |= 64;
        if (element && !visible.is_empty() && !hits_control(*element, visible))
            flags |= 128;
        if (node.is_required)
            flags |= 256;
        if (node.is_invalid)
            flags |= 512;
        item.set("flags"sv, flags);
        if (node.checked_state != WebView::AccessibilityNodeData::CheckedState::NotApplicable)
            item.set("checked"sv, node.checked_state == WebView::AccessibilityNodeData::CheckedState::Checked);
        if (!sensitive) {
            if (!node.details->value.is_empty())
                item.set("value"sv, limited_text(node.details->value));
            if (!node.details->description.is_empty())
                item.set("description"sv, limited_text(node.details->description));
            if (auto* control = text_control(element); node.is_focused && control) {
                auto text = control->relevant_value();
                auto view = text.utf16_view();
                item.set("start"sv, view.code_point_offset_of(min(view.length_in_code_units(), static_cast<size_t>(control->selection_start()))));
                item.set("end"sv, view.code_point_offset_of(min(view.length_in_code_units(), static_cast<size_t>(control->selection_end()))));
            } else if (node.selection_start >= 0) {
                item.set("start"sv, node.selection_start);
                item.set("end"sv, node.selection_end);
            }
            if (node.caret_offset >= 0)
                item.set("caret"sv, node.caret_offset);
        }
        if (auto* select = as_if<HTML::HTMLSelectElement>(element); select && !sensitive) {
            String selected;
            JsonArray options;
            for (auto const& name : select->available_choices(selected))
                MUST(options.append(name));
            item.set("options"sv, move(options));
            item.set("value"sv, limited_text(selected));
        }
        if (auto* container = as_if<HTML::HTMLIFrameElement>(element); container && container->content_navigable()) {
            auto child = container->content_navigable()->id();
            item.set("child_space"sv, child.namespace_id);
            item.set("child_serial"sv, child.local_id);
            item.set("left"sv, element->client_left());
            item.set("top"sv, element->client_top());
        }
        total += item.serialized().byte_count() + 1;
        if (tree.size() >= 16384 || total > 3 * 1024 * 1024)
            break;
        MUST(tree.append(move(item)));
    }
    JsonObject snapshot;
    snapshot.set("width"sv, viewport.width());
    snapshot.set("height"sv, viewport.height());
    snapshot.set("nodes"sv, move(tree));
    return snapshot.serialized();
}

static bool edit_control(Web::DOM::Element& element, String const& value)
{
    using namespace Web;
    using namespace Web::HTML;
    auto& document = element.document();
    if (auto* input = as_if<HTMLInputElement>(element)) {
        using Type = HTMLInputElement::TypeAttributeState;
        auto type = input->type_state();
        if (!input->is_mutable() || (type != Type::Text && type != Type::Email && type != Type::URL
            && type != Type::Telephone && type != Type::Search && type != Type::Number))
            return false;
        if (input->set_value(Utf16String::from_utf8(value)).is_exception())
            return false;
    } else if (auto* area = as_if<HTMLTextAreaElement>(element)) {
        if (!area->is_mutable() || area->set_range_text(Utf16String::from_utf8(value), 0, area->value().length_in_code_units(),
                Bindings::SelectionMode::End, SelectionSource::UI).is_exception())
            return false;
    } else {
        return false;
    }
    auto event = DOM::Event::create(document.relevant_settings_object(), EventNames::input);
    event->set_bubbles(true);
    event->set_composed(true);
    element.dispatch_event(*event);
    if (element.is_connected() && document.is_fully_active() && document.focused_area().ptr() == &element) {
        auto change = DOM::Event::create(document.relevant_settings_object(), EventNames::change);
        change->set_bubbles(true);
        element.dispatch_event(*change);
    }
    return true;
}

static bool act_in_document(Web::DOM::Document& document, Gfx::IntRect viewport, u8 operation, i64 node_id, String const& payload)
{
    using namespace Web;
    if (node_id <= 0 || payload.bytes().size() > 16384)
        return false;
    auto* node = DOM::Node::from_unique_id(UniqueNodeID(node_id));
    auto* element = as_if<HTML::HTMLElement>(node);
    if (!element || &element->document() != &document || !element->is_connected() || protected_control(*element))
        return false;
    auto parameters = JsonValue::from_string(payload);
    if (parameters.is_error() || !parameters.value().is_object())
        return false;
    auto const& fields = parameters.value().as_object();
    auto expected_name = fields.get_string("name"sv).value_or(String {});
    auto live = [&] {
        if (!document.is_fully_active() || !element->is_connected() || &element->document() != &document || element->is_actually_disabled() || protected_control(*element))
            return false;
        auto name = element->accessible_name(document);
        return !name.is_error() && limited_text(name.value().to_utf8()) == expected_name;
    };
    if (!live())
        return false;
    HTML::TemporaryExecutionContext context(document.relevant_settings_object(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
    if (operation == 4) {
        HTML::ScrollIntoViewOptions options;
        options.block = Bindings::ScrollLogicalPosition::Center;
        options.inline_ = Bindings::ScrollLogicalPosition::Nearest;
        element->scroll_into_view(options, nullptr);
        return true;
    }
    auto shown = [&] {
        auto visible = element->get_bounding_client_rect().to_type<int>().intersected(viewport);
        return hits_control(*element, visible);
    };
    if (operation == 6) {
        auto* frame = as_if<HTML::HTMLIFrameElement>(element);
        if (!frame || !frame->content_navigable())
            return false;
        auto child = frame->content_navigable()->id();
        if (child.namespace_id != fields.get_u64("child_space"sv).value_or(0) || child.local_id != fields.get_u64("child_serial"sv).value_or(0))
            return false;
        auto box = element->get_bounding_client_rect().to_type<int>();
        auto x = fields.get_i32("x"sv).value_or(-1);
        auto y = fields.get_i32("y"sv).value_or(-1);
        if (x < 0 || y < 0 || x >= element->client_width() || y >= element->client_height())
            return false;
        return document.element_from_point(box.x() + element->client_left() + x, box.y() + element->client_top() + y) == element;
    }
    if (!shown())
        return false;
    if (element->is_focusable())
        HTML::run_focusing_steps(element, nullptr, HTML::FocusTrigger::Key);
    // Focus handlers can remove, rename or cover the element, or navigate.
    if (!live() || !shown())
        return false;
    if (operation == 1) {
        element->click();
        return true;
    }
    if (document.focused_area().ptr() != element)
        return false;
    auto value = fields.get_string("value"sv).value_or(String {});
    if (operation == 2)
        return edit_control(*element, value);
    if (operation == 9) {
        auto* control = text_control(element);
        auto anchor = fields.get_u32("anchor"sv);
        auto focus = fields.get_u32("focus"sv);
        if (!control || !anchor.has_value() || !focus.has_value())
            return false;
        auto text = control->relevant_value();
        auto view = text.utf16_view();
        if (max(*anchor, *focus) > view.length_in_code_points())
            return false;
        auto first = static_cast<u32>(view.code_unit_offset_of(min(*anchor, *focus)));
        auto last = static_cast<u32>(view.code_unit_offset_of(max(*anchor, *focus)));
        auto direction = Utf16String::from_utf8(*anchor > *focus ? "backward"sv : "forward"sv);
        return !control->set_selection_range(first, last, direction).is_exception();
    }
    if (operation == 3) {
        auto* select = as_if<HTML::HTMLSelectElement>(element);
        return select && select->choose_accessible_option(value);
    }
    return operation == 5;
}

}

void ConnectionFromClient::document_query(Web::PageId page_id, u64 request, Web::HTML::CrossProcessId expected, u8 operation, i64 node_id, String value)
{
    bool accepted = false;
    String result;
    if (auto page = this->page(page_id); page.has_value()) {
        for (auto const& frame : page->page().hosted_navigables()) {
            auto document = frame->active_document();
            if (!document || document->id() != expected || !document->is_fully_active())
                continue;
            if (operation == 8) {
                page->watch_document_changes(false);
                return;
            }
            if (operation == 7)
                page->watch_document_changes(true);
            document->update_layout(Web::DOM::UpdateLayoutReason::InspectAccessibilityTree);
            auto viewport = Gfx::IntRect { {}, frame->viewport_size().to_type<int>() };
            if (!operation || operation == 7) {
                result = snapshot_document(*document, viewport);
                accepted = true;
            } else {
                accepted = act_in_document(*document, viewport, operation, node_id, value);
                update_input_method_state(page_id);
            }
            break;
        }
    }
    async_did_query_document(page_id, request, expected, accepted, move(result));
}
