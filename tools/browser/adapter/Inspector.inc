// Hub owns the live inspector connection. It never opens a network port.
// A command to edit or run code names the document the user inspected.

void View::inspector_emit(StringView channel, u64 resource, String payload)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui || !m_inspector || !has_traversable())
        return;
    auto document = traversable().active_document().id();
    auto now = MonotonicTime::now();
    if (now - m_inspector_start >= AK::Duration::from_seconds(1)) {
        m_inspector_start = now;
        m_inspector_bytes = 0;
        m_inspector_events = 0;
    }
    // Bound the events from a page that continuously logs or fetches.
    // The navigation signal and replies to user actions have their own path.
    if (channel == "log"sv || channel == "warn"sv || channel == "error"sv || channel == "request"sv
        || channel == "headers"sv || channel == "complete"sv) {
        if (m_inspector_events > 512)
            return;
        if (++m_inspector_events > 512 || (m_inspector_bytes += payload.byte_count()) > 512 * 1024) {
            m_inspector_events = 513;
            channel = "limited"sv;
            payload = {};
        }
    } else if (payload.byte_count() > 3 * 1024 * 1024) {
        channel = "oversize"sv;
        payload = {};
    }
    ui->async_view_inspector_event(view_id(), m_inspector, document.namespace_id, document.local_id, MUST(String::from_utf8(channel)), resource, payload);
}

void View::inspector_attach(u64 session)
{
    m_inspector = session;
    m_inspector_start = MonotonicTime::now();
    m_inspector_bytes = 0;
    m_inspector_events = 0;
    m_inspector_node = 0;
    on_received_dom_tree = [this](JsonObject tree) {
        inspector_emit("dom"sv, 0, tree.serialized());
    };
    on_received_dom_node_properties = [this](WebView::DOMNodeProperties properties) {
        if (!m_inspector_node)
            return;
        inspector_emit("css"sv, m_inspector_node, properties.properties.serialized());
        m_inspector_node = 0;
    };
    on_console_message = [this](WebView::ConsoleOutput message) {
        message.output.visit(
            [this](WebView::ConsoleLog const& log) {
                auto level = log.level == JS::ConsoleLogLevel::Error || log.level == JS::ConsoleLogLevel::Assert
                    ? "error"sv
                    : log.level == JS::ConsoleLogLevel::Warn ? "warn"sv : "log"sv;
                StringBuilder text;
                for (auto const& value : log.arguments) {
                    if (!text.is_empty())
                        text.append(' ');
                    if (value.is_string())
                        text.append(value.as_string());
                    else
                        text.append(value.serialized());
                    if (text.length() >= 8192)
                        break;
                }
                inspector_emit(level, 0, text.to_string_without_validation());
            },
            [this](WebView::ConsoleError const& error) {
                inspector_emit("error"sv, 0, MUST(String::formatted("{}: {}", error.name, error.message)));
            },
            [this](WebView::ConsoleTrace const& trace) {
                inspector_emit("log"sv, 0, trace.label);
            },
            [](WebView::ConsoleGroupEnd const&) { });
    };
    on_received_js_console_result = [this](WebView::DebuggerValue value) {
        using Type = WebView::DebuggerValueType;
        String output;
        switch (value.type) {
        case Type::Undefined:
            output = "undefined"_string;
            break;
        case Type::Null:
            output = "null"_string;
            break;
        case Type::Boolean:
            output = value.boolean_value ? "true"_string : "false"_string;
            break;
        case Type::Number:
            output = MUST(String::formatted("{}", value.number_value));
            break;
        case Type::BigInt:
        case Type::String:
            output = value.text.to_utf8();
            break;
        case Type::Object:
            output = MUST(String::formatted("{} {}", value.object_class, value.grip_fields.serialized()));
            break;
        case Type::Uninitialized:
            output = "<uninitialized>"_string;
            break;
        }
        inspector_emit("result"sv, 0, move(output));
    };
    on_network_request_started = [this](u64 request, URL::URL const& url, ByteString const& method, auto const&...) {
        JsonObject info;
        auto location = url;
        location.set_username(""sv);
        location.set_password(""sv);
        location.set_query({});
        location.set_fragment({});
        info.set("location"sv, url.scheme() == "http"sv || url.scheme() == "https"sv ? location.serialize() : MUST(String::formatted("{}:", url.scheme())));
        info.set("method"sv, String::from_utf8_with_replacement_character(method));
        inspector_emit("request"sv, request, info.serialized());
    };
    on_network_response_headers_received = [this](u64 request, u32 status, auto const&...) {
        inspector_emit("headers"sv, request, String::number(status));
    };
    on_network_request_finished = [this](u64 request, u64 bytes, Requests::RequestTimingInfo const& timing, auto const& error) {
        JsonObject info;
        info.set("bytes"sv, bytes);
        info.set("failed"sv, error.has_value());
        info.set("dns"sv, timing.domain_lookup_end_microseconds - timing.domain_lookup_start_microseconds);
        info.set("connect"sv, timing.connect_end_microseconds - timing.connect_start_microseconds);
        info.set("wait"sv, timing.response_start_microseconds - timing.request_start_microseconds);
        info.set("receive"sv, timing.response_end_microseconds - timing.response_start_microseconds);
        inspector_emit("complete"sv, request, info.serialized());
    };
    did_connect_devtools_client();
    start_sending_console_output(true, true);
    inspector_emit("navigate"sv);
    inspect_dom_tree();
}

void View::inspector_detach()
{
    m_inspector = 0;
    m_inspector_node = 0;
    on_received_dom_tree = nullptr;
    on_received_dom_node_properties = nullptr;
    on_console_message = nullptr;
    on_received_js_console_result = nullptr;
    on_network_request_started = nullptr;
    on_network_response_headers_received = nullptr;
    on_network_request_finished = nullptr;
    if (!has_traversable())
        return;
    clear_highlighted_dom_node();
    clear_inspected_dom_node();
    did_disconnect_devtools_client();
}

void View::inspect(u64 session, u8 operation, Web::HTML::CrossProcessId expected, i64 node_id, String value)
{
    if (!operation && session == m_inspector) {
        inspector_detach();
        return;
    }
    if (!has_traversable() || is_private() == WebView::IsPrivate::Yes || !m_is_tab)
        return;
    if (operation == 1 && !m_inspector && !has_devtools_client()) {
        inspector_attach(session);
        return;
    }
    if (session != m_inspector)
        return;
    if (operation == 2) {
        inspector_emit("navigate"sv);
        inspect_dom_tree();
        return;
    }
    if (traversable().active_document().id() != expected) {
        inspector_emit("stale"sv);
        return;
    }
    if (operation == 3 && node_id > 0 && !m_inspector_node) {
        m_inspector_node = node_id;
        auto node = Web::UniqueNodeID(node_id);
        highlight_dom_node(node, {});
        inspect_dom_node(node, WebView::DOMNodeProperties::Type::ComputedStyle, {});
    } else if (operation == 4 && !value.is_empty()) {
        js_console_input(value);
    } else if (operation == 5) {
        clear_highlighted_dom_node();
        clear_inspected_dom_node();
    }
}
