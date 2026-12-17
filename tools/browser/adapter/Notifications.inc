// Hub has checked the current document's grant and attributed the
// notification. Do not let a page supply an app icon or launch command.
void Connection::notification_show(u64 id, u64, Optional<u64> replaces, Web::NotificationsAPI::NotificationData data, String attribution, Optional<Gfx::ShareableBitmap>)
{
    if (m_engine.options.private_session || attribution.is_empty() || attribution.bytes().size() > 1024
        || data.title.length_in_code_units() > 2048 || data.body.length_in_code_units() > 4096) {
        async_notification_failed(id);
        return;
    }
    JsonObject notice;
    notice.set("notification"sv, id);
    if (replaces.has_value())
        notice.set("replaces"sv, *replaces);
    notice.set("origin"sv, move(attribution));
    notice.set("title"sv, WebView::platform_text(data.title));
    notice.set("body"sv, WebView::platform_text(data.body));
    notice.set("sticky"sv, data.require_interaction);
    send_event("notification_show"sv, 0, move(notice));
}

void Connection::app_focus_view_from_notification(u64 view)
{
    if (!m_engine.options.private_session)
        send_event("focus_from_notification"sv, view);
}

void Connection::app_open_url_in_new_tab_from_notification(URL::URL url, Optional<u64>, WebView::IsPrivate is_private)
{
    if (is_private == WebView::IsPrivate::Yes || m_engine.options.private_session
        || !url.scheme().is_one_of("http"sv, "https"sv) || url.includes_credentials())
        return;
    JsonObject event;
    event.set("url"sv, url.origin().serialize());
    send_event("open_from_notification"sv, 0, move(event));
}
