void Connection::reject(Related const& related)
{
    if (related.view && !m_pages.contains(related.view)) {
        async_destroy_view(related.view);
    } else if (auto page = m_pages.get(related.view); page.has_value() && !page.value()->bound) {
        m_pages.remove(related.view);
        async_destroy_view(related.view);
    }
}

void Connection::offer(Related related, u64 source, bool active, bool window)
{
    if (m_related.size() >= 16 || (source && !m_pages.contains(source))) {
        reject(related);
        return;
    }
    JsonObject event;
    if (related.view) {
        auto page = make<Page>();
        page->shown = false;
        m_pages.set(related.view, move(page));
        async_view_set_system_visibility_state(related.view, Web::HTML::VisibilityState::Hidden);
    }
    if (related.navigation.has_value())
        event.set("url"sv, related.navigation->url.serialize());
    auto token = ++m_next_related;
    m_related.set(token, move(related));
    event.set("token"sv, token);
    event.set("active"sv, active);
    event.set("window"sv, window);
    send_event("related"sv, source, move(event));
}

void Connection::view_open_new_view(u64 view, u64 child, Hub::ViewState, Web::HTML::ActivateTab activate, Web::HTML::WebViewHints hints)
{
    offer({ child, {} }, view, activate == Web::HTML::ActivateTab::Yes, hints.popup);
}

void Connection::app_open_view_in_new_tab(u64 view, Optional<u64> source, WebView::IsPrivate is_private, Web::HTML::ActivateTab activate)
{
    if ((is_private == WebView::IsPrivate::Yes) != !!m_engine.options.private_session) {
        async_destroy_view(view);
        return;
    }
    offer({ view, {} }, source.value_or(0), activate == Web::HTML::ActivateTab::Yes, false);
}

void Connection::app_open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab activate, Optional<u64> source, WebView::IsPrivate is_private)
{
    if ((is_private == WebView::IsPrivate::Yes) == !!m_engine.options.private_session)
        offer({ 0, move(navigation) }, source.value_or(0), activate == Web::HTML::ActivateTab::Yes, false);
}

void Connection::app_open_navigation_in_new_window(Web::HTML::PreparedNavigationDescriptor navigation, WebView::IsPrivate is_private)
{
    if ((is_private == WebView::IsPrivate::Yes) == !!m_engine.options.private_session)
        offer({ 0, move(navigation) }, 0, true, true);
}

void Connection::app_open_url_in_new_tab(URL::URL url, Web::HTML::ActivateTab activate, Optional<u64> source, WebView::IsPrivate is_private)
{
    if ((is_private == WebView::IsPrivate::Yes) != !!m_engine.options.private_session)
        return;
    JsonObject event;
    event.set("url"sv, url.serialize());
    event.set("activate_tab"sv, static_cast<int>(activate));
    if (source.has_value())
        event.set("source_view_id"sv, *source);
    send_event("app_open_url_in_new_tab"sv, source.value_or(0), move(event));
}
