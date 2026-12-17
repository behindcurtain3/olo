// Hub creates a view for the video's existing media sink. It stays
// unbound until Browser has a floating window and a surface for it.

void Connection::pip_open(u64 view, u64 owner, Gfx::IntSize size)
{
    auto source = m_pages.get(owner);
    if (!source.has_value() || !source.value()->bound || source.value()->player_owner || !view || m_pages.contains(view)) {
        async_pip_did_close(view, false);
        return;
    }
    auto player = make<Page>();
    player->player_owner = owner;
    player->shown = false;
    m_pages.set(view, move(player));
    JsonObject state;
    state.set("player"sv, view);
    state.set("width"sv, size.width());
    state.set("height"sv, size.height());
    send_event("pip_open"sv, owner, move(state));
}

void Connection::pip_set_video_size(u64 view, Gfx::IntSize size)
{
    JsonObject state;
    state.set("width"sv, size.width());
    state.set("height"sv, size.height());
    send_event("pip_size"sv, view, move(state));
}

void Connection::pip_hide(u64 view)
{
    if (auto page = m_pages.get(view); page.has_value() && page.value()->player_owner) {
        page.value()->shown = false;
        page.value()->closing = true;
        send_event("pip_close"sv, view);
    }
}

void Connection::pip_close(u64 view)
{
    pip_hide(view);
    m_pages.remove(view);
    async_destroy_view(view);
}

void Connection::attach_player(u64 view, u64 owner, JsonObject const& identity, Gfx::IntSize size, double ratio)
{
    auto player = m_pages.get(view);
    auto source = m_pages.get(owner);
    if (!player.has_value() || !source.has_value() || !source.value()->bound || player.value()->bound || player.value()->closing
        || !owner || player.value()->player_owner != owner
        || source.value()->identity.get_u64("profile"sv) != identity.get_u64("profile"sv)
        || source.value()->identity.get_u64("tab"sv) != identity.get_u64("tab"sv)
        || source.value()->identity.get_u64("generation"sv) != identity.get_u64("generation"sv)) {
        JsonObject event;
        event.set("id"sv, identity);
        event.set("view"sv, view);
        event.set("type"sv, "pip_close"sv);
        m_engine.post(move(event), {});
        return;
    }
    auto& page = *player.value();
    page.identity = identity;
    page.bound = true;
    page.shown = true;
    page.viewport = size;
    async_view_set_presents_from_cpu_memory(view, m_engine.options.modifier_count == 0);
    async_view_set_system_visibility_state(view, Web::HTML::VisibilityState::Visible);
    async_view_set_viewport(view, { size.width(), size.height() }, ratio);
    async_view_set_window_size(view, size);
    async_pip_did_resize(view, { static_cast<int>(size.width() / ratio), static_cast<int>(size.height() / ratio) });
    redisplay(view, page);
}
