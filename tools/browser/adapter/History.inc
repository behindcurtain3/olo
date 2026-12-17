static bool same_tab(JsonObject const& a, JsonObject const& b)
{
    for (auto field : { "profile"sv, "window"sv, "tab"sv, "generation"sv }) {
        if (!a.has(field) || a.get_u64(field) != b.get_u64(field))
            return false;
    }
    return true;
}

// Snapshot only top-level GET addresses and the viewport. Drop the body
// of a POST, script state, child histories and local files in the adapter.
void Connection::view_session_history_changed(u64 view, WebView::SessionHistorySnapshot snapshot, URL::URL)
{
    if (snapshot.current_used_step_index >= snapshot.used_steps.size())
        return;
    auto step = snapshot.used_steps[snapshot.current_used_step_index];
    size_t selected = 0;
    for (size_t i = 0; i < snapshot.entries.size(); ++i) {
        if (snapshot.entries[i].step <= step)
            selected = i;
    }
    auto start = selected > 15 ? selected - 15 : 0;
    JsonArray entries;
    for (size_t i = start; i < snapshot.entries.size() && i < start + 24; ++i) {
        auto const& entry = snapshot.entries[i];
        JsonObject item;
        if (entry.document_state.resource.has<Empty>() && entry.document_state.ever_populated
            && entry.url.scheme().is_one_of("http"sv, "https"sv) && !entry.url.includes_credentials() && !entry.url.query().has_value() && !entry.url.fragment().has_value()) {
            auto url = entry.url.serialize();
            if (url.bytes().size() <= 2048)
                item.set("url"sv, move(url));
        }
        auto position = entry.scroll_position_data.viewport_scroll_position.value_or(Web::CSSPixelPoint {});
        item.set("x"sv, position.x().to_int());
        item.set("y"sv, position.y().to_int());
        MUST(entries.append(move(item)));
    }
    JsonObject data;
    data.set("at"sv, selected - start);
    data.set("entries"sv, move(entries));
    send_event("history"sv, view, move(data));
}

static ErrorOr<Optional<WebView::SessionHistorySnapshot>> restore(JsonObject const& command)
{
    auto entries = command.get_array("entries"sv);
    if (!entries.has_value() || entries->is_empty())
        return Optional<WebView::SessionHistorySnapshot> {};
    WebView::SessionHistorySnapshot snapshot;
    snapshot.current_used_step_index = command.get_u32("at"sv).value_or(0);
    if (entries->size() > 32 || snapshot.current_used_step_index >= entries->size())
        return Error::from_string_literal("Invalid session history");
    Web::HTML::CrossProcessIdAllocator ids { .namespace_id = 1 };
    for (auto const& value : entries->values()) {
        if (!value.is_object())
            return Error::from_string_literal("Invalid history entry");
        auto const& item = value.as_object();
        auto text = item.get_string("url"sv);
        if (!text.has_value())
            return Error::from_string_literal("No history address");
        auto url = URL::Parser::basic_parse(*text);
        if (!url.has_value() || !url->scheme().is_one_of("http"sv, "https"sv) || url->includes_credentials() || url->query().has_value() || url->fragment().has_value())
            return Error::from_string_literal("Unsafe history address");
        Web::HTML::SessionHistoryEntryDescriptor entry;
        entry.step = static_cast<i32>(snapshot.entries.size());
        entry.url = url.release_value();
        entry.document_state.id = ids.allocate();
        entry.document_state.ever_populated = true;
        entry.navigation_api_key = Utf16String::from_utf8(generate_random_uuid());
        entry.navigation_api_id = Utf16String::from_utf8(generate_random_uuid());
        entry.directive_state_id = ids.allocate();
        entry.scroll_position_data.viewport_scroll_position = Web::CSSPixelPoint { item.get_i32("x"sv).value_or(0), item.get_i32("y"sv).value_or(0) };
        snapshot.used_steps.append(entry.step);
        snapshot.entries.append(move(entry));
    }
    return Optional<WebView::SessionHistorySnapshot> { move(snapshot) };
}
