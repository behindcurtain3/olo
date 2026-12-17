void Connection::view_state_changed(u64 view, Hub::ViewState state)
{
    state_changed(view, state);
}

void Connection::view_favicon_change(u64 view, Optional<Gfx::ShareableBitmap> favicon, Optional<URL::URL>, Vector<URL::URL>)
{
    auto const* image = favicon.has_value() ? favicon->bitmap() : nullptr;
    bool const usable = image && image->height() > 0 && image->width() > 0 && image->format() != Gfx::BitmapFormat::Invalid;
    // A page may supply an icon the size of a whole photograph. Send a
    // bounded square, leaving transparent margins around a rectangular icon.
    int const side = usable ? max(image->height(), image->width()) : 0;
    int const size = min(side, 64);
    JsonArray pixels;
    for (int y = 0; y < size; ++y) {
        int const row = (2 * y + 1) * static_cast<i64>(side) / (2 * size) - (side - image->height()) / 2;
        for (int x = 0; x < size; ++x) {
            int const col = (2 * x + 1) * static_cast<i64>(side) / (2 * size) - (side - image->width()) / 2;
            bool const inside = row >= 0 && row < image->height() && col >= 0 && col < image->width();
            MUST(pixels.append(inside ? image->get_pixel(col, row).value() : 0u));
        }
    }
    JsonObject data;
    data.set("width"sv, size);
    data.set("height"sv, size);
    data.set("premultiplied"sv, usable && image->alpha_type() == Gfx::AlphaType::Premultiplied);
    data.set("pixels"sv, move(pixels));
    send_event("favicon"sv, view, move(data));
}

void Connection::state_changed(u64 view, Hub::ViewState const& state)
{
    JsonObject data;
    data.set("url"sv, state.url.serialize());
    data.set("document_space"sv, state.document_space);
    data.set("document_serial"sv, state.document_serial);
    data.set("title"sv, state.title.to_utf8());
    data.set("loading"sv, state.is_loading);
    data.set("back"sv, state.can_navigate_back);
    data.set("forward"sv, state.can_navigate_forward);
    data.set("crashed"sv, state.crash_overlay_active);
    data.set("error_document"sv, state.error_document);
    if (state.certificate_origin.has_value() && state.certificate_reason.has_value()) {
        JsonObject certificate;
        certificate.set("origin"sv, *state.certificate_origin);
        certificate.set("reason"sv, *state.certificate_reason);
        data.set("certificate_error"sv, move(certificate));
    }
    data.set("memory_limit"sv, state.crash_overlay_is_for_memory_limit);
    data.set("zoom"sv, state.zoom_level);
    data.set("renderer"sv, state.web_content_pid);
    data.set("playing"sv, state.plays_audio_indicator_visible);
    data.set("muted"sv, state.page_mute_state == Web::HTML::MuteState::Muted);
    data.set("camera"sv, state.uses_camera_indicator_visible);
    data.set("microphone"sv, state.uses_microphone_indicator_visible);
    data.set("location"sv, state.uses_location_indicator_visible);
    auto const& input = state.input_method_state;
    data.set("editing"sv, input.is_enabled);
    data.set("sensitive"sv, input.is_sensitive);
    if (input.is_enabled && !input.is_sensitive && !m_engine.options.private_session) {
        // A page can put an unpaired surrogate into a text control.
        // Keep the wire format valid UTF-8.
        JsonArray surrounding;
        Array<u8, 3 * 1024> buffer;
        for (auto const* slice : { &input.text_before_cursor, &input.text_after_cursor }) {
            auto length = slice->utf16_view().to_utf8_with_replacement_into(buffer.span());
            if (!length.has_value())
                break;
            MUST(surrounding.append(String::from_utf8_without_validation(buffer.span().slice(0, *length))));
        }
        if (surrounding.size() == 2) {
            MUST(surrounding.append(static_cast<i64>(input.anchor_position) - input.cursor_position));
            data.set("surrounding"sv, move(surrounding));
        }
    }
    auto const& shield = state.content_blocking_snapshot;
    data.set("blocked"sv, shield.blocked_requests);
    if (shield.can_toggle() && shield.state != WebView::ContentBlockingState::NoRules) {
        data.set("shield"sv, shield.enabled());
        data.set("shield_site"sv, *shield.site);
    }
    if (auto page = m_pages.get(view); page.has_value())
        page.value()->origin = state.permission_origin;
    JsonArray permissions;
    for (auto const& row : state.site_permission_rows) {
        JsonObject item;
        item.set("name"sv, Web::Permissions::to_string(row.name));
        if (row.decision.has_value())
            item.set("decision"sv, static_cast<int>(*row.decision));
        item.set("live"sv, row.one_time_grant_is_live);
        MUST(permissions.append(move(item)));
    }
    data.set("permissions"sv, move(permissions));
    if (auto rect = state.input_method_state.caret_rect; rect.has_value()) {
        JsonArray caret;
        MUST(caret.append(rect->x().value()));
        MUST(caret.append(rect->y().value()));
        MUST(caret.append(rect->width().value()));
        MUST(caret.append(rect->height().value()));
        data.set("caret"sv, move(caret));
    }
    send_event("state"sv, view, move(data));
}

void Connection::download_added(Hub::DownloadState download)
{
    download_updated(move(download));
}

void Connection::download_updated(Hub::DownloadState download)
{
    report_download(download, false);
}

void Connection::report_download(Hub::DownloadState const& download, bool restored)
{
    JsonObject data;
    data.set("download"sv, download.id);
    data.set("restored"sv, restored);
    data.set("url"sv, download.url.origin().serialize());
    data.set("path"sv, String::from_utf8_with_replacement_character(download.destination));
    data.set("status"sv, static_cast<int>(download.status));
    data.set("received"sv, download.downloaded_size);
    data.set("resumable"sv, download.can_resume);
    if (download.total_size.has_value())
        data.set("total"sv, *download.total_size);
    if (download.bytes_per_second.has_value())
        data.set("rate"sv, *download.bytes_per_second);
    if (download.error.has_value())
        data.set("error"sv, *download.error);
    send_event("download"sv, 0, move(data));
}

void Connection::view_request_security_key_prompt(u64 view, u64 answer_id, WebView::SecurityKeyPromptKind kind, String rp_id, ByteBuffer qr_code)
{
    JsonObject data;
    data.set("answer_id"sv, answer_id);
    data.set("create"sv, kind == WebView::SecurityKeyPromptKind::CreatePasskey);
    data.set("rp_id"sv, move(rp_id));
    StringBuilder modules;
    if (qr_code.size() <= 177 * 177) {
        for (auto cell : qr_code.bytes())
            modules.append(cell ? '1' : '0');
    }
    data.set("qr"sv, MUST(modules.to_string()));
    send_event("security_key"sv, view, move(data));
}

void Connection::spell_checker_check(u64 request_id, i64, Utf16String text)
{
    auto value = text.to_utf8();
    if (value.byte_count() > 32768) {
        async_spell_checker_checked(request_id, {});
        return;
    }
    JsonObject data;
    data.set("request_id"sv, request_id);
    data.set("text"sv, move(value));
    send_event("spell_checker_check"sv, 0, move(data));
}

void Connection::spell_checker_guesses(u64 request_id, i64, Utf16String word)
{
    auto value = word.to_utf8();
    if (value.byte_count() > 128) {
        async_spell_checker_guessed(request_id, {});
        return;
    }
    JsonObject data;
    data.set("request_id"sv, request_id);
    data.set("word"sv, move(value));
    send_event("spell_checker_guesses"sv, 0, move(data));
}

void Connection::spell_checker_suggest(u64 request_id, i64, Utf16String, u32)
{
    async_spell_checker_suggested(request_id, {});
}

void Connection::spell_checker_find_text_replacement(u64 request_id, i64, Utf16String)
{
    async_spell_checker_found_text_replacement(request_id, {});
}

void Connection::view_request_context_menu(u64 view, WebView::ContextMenuRequest request)
{
    JsonObject data;
    data.set("editable"sv, request.is_editable);
    if (request.is_editable && request.misspelled_word.has_value() && !request.spelling_guesses.is_empty()) {
        JsonArray guesses;
        for (auto const& guess : request.spelling_guesses)
            MUST(guesses.append(guess.to_utf8()));
        data.set("guesses"sv, move(guesses));
    }
    data.set("selected"sv, request.selected_text.has_value());
    data.set("inspect"sv, request.can_inspect_element);
    if (request.link_navigation.has_value())
        data.set("link"sv, request.link_navigation->url.serialize());
    if (request.media.has_value()) {
        auto const& media = *request.media;
        JsonObject controls;
        controls.set("video"sv, media.is_video);
        controls.set("playing"sv, media.is_playing);
        controls.set("muted"sv, media.is_muted);
        controls.set("looped"sv, media.is_looping);
        controls.set("can_pop_out"sv, media.can_enter_picture_in_picture);
        controls.set("in_window"sv, media.is_picture_in_picture);
        JsonArray subtitles;
        for (auto const& label : media.subtitles)
            MUST(subtitles.append(label));
        controls.set("subtitles"sv, move(subtitles));
        controls.set("showing_subtitles"sv, media.showing_subtitles);
        data.set("media"sv, move(controls));
    }
    send_event("context"sv, view, move(data));
}

void Connection::view_request_permission(u64 view, u64 answer_id, WebView::PermissionPromptRequest request)
{
    if (!m_pages.contains(view)) {
        async_view_answer_permission_request(view, answer_id, Web::Permissions::PromptOutcome::Cancelled);
        return;
    }
    JsonObject data;
    data.set("answer"sv, answer_id);
    data.set("name"sv, Web::Permissions::to_string(request.name));
    data.set("origin"sv, request.top_level_origin.serialize());
    data.set("requester"sv, request.requester);
    data.set("subframe"sv, request.subframe);
    data.set("synthetic"sv, request.synthetic);
    JsonArray devices;
    for (auto const& device : request.devices) {
        JsonObject option;
        option.set("name"sv, device.label);
        option.set("default"sv, device.is_default);
        MUST(devices.append(move(option)));
    }
    data.set("devices"sv, move(devices));
    data.set("notice"sv, request.kind == WebView::PermissionPromptKind::SystemDeniedNotice);
    m_pages.get(view).value()->permissions.set(answer_id, move(request));
    send_event("permission"sv, view, move(data));
}

void Connection::view_cancel_permission_prompt(u64 view, WebView::PermissionPromptRequest request)
{
    auto page = m_pages.get(view);
    if (!page.has_value())
        return;
    Optional<u64> cancelled;
    for (auto const& item : page.value()->permissions) {
        if (item.value.is_same_request_as(request)) {
            cancelled = item.key;
            break;
        }
    }
    if (cancelled.has_value()) {
        page.value()->permissions.remove(*cancelled);
        async_view_answer_permission_request(view, *cancelled, Web::Permissions::PromptOutcome::Cancelled);
        JsonObject data;
        data.set("answer"sv, *cancelled);
        send_event("view_cancel_permission_prompt"sv, view, move(data));
    }
}

ErrorOr<void> Connection::dispatch(JsonObject const& command, Vector<IPC::File> files)
{
    auto text = [&](StringView key) -> StringView {
        auto str = command.get_string(key);
        return str.has_value() ? str->bytes_as_string_view() : StringView {};
    };
    auto number = [&](StringView key) { return command.get_double_with_precision_loss(key).value_or(0); };
    auto integer = [&](StringView key) { return command.get_i32(key).value_or(0); };
    auto flag = [&](StringView key) { return command.get_bool(key).value_or(false); };
    auto type = text("type"sv);
    if (!files.is_empty() && type != "files"sv && type != "print"sv && type != "choose_display"sv)
        return Error::from_string_literal("Unexpected handles");
    if (type == "video_grant"sv) {
        async_video_grant(command.get_u64("server"sv).value_or(0), command.get_u64("sink"sv).value_or(0), command.get_u64("token"sv).value_or(0), flag("allow"sv));
        return {};
    }
    if (type == "processes"sv) {
        auto pairs = page_processes();
        JsonArray members;
        for (size_t i = 1; i < pairs.size(); i += 2) {
            auto page = m_pages.get(pairs[i - 1]);
            if (!page.has_value() || !page.value()->bound)
                continue;
            JsonObject member;
            member.set("view"sv, pairs[i - 1]);
            member.set("pid"sv, pairs[i]);
            MUST(members.append(move(member)));
            if (members.size() == 512) {
                JsonObject event;
                event.set("members"sv, move(members));
                event.set("more"sv, true);
                send_event("processes"sv, 0, move(event));
                members = {};
            }
        }
        JsonObject event;
        event.set("members"sv, move(members));
        event.set("more"sv, false);
        send_event("processes"sv, 0, move(event));
        return {};
    }
    if (type == "checked"sv) {
        Vector<Web::SpellingError> errors;
        if (auto list = command.get_array("errors"sv); list.has_value()) {
            for (auto const& run : list->values()) {
                if (!run.is_object())
                    continue;
                auto const& item = run.as_object();
                errors.append(Web::SpellingError { item.get_u32("offset"sv).value_or(0), item.get_u32("length"sv).value_or(0) });
            }
        }
        async_spell_checker_checked(command.get_u64("ticket"sv).value_or(0), errors);
        return {};
    }
    if (type == "guessed"sv) {
        Vector<Utf16String> guesses;
        if (auto list = command.get_array("guesses"sv); list.has_value()) {
            for (auto const& guess : list->values()) {
                if (guess.is_string())
                    guesses.append(TRY(Utf16String::try_from_utf8(guess.as_string())));
            }
        }
        async_spell_checker_guessed(command.get_u64("ticket"sv).value_or(0), guesses);
        return {};
    }
    if (type == "location"sv) {
        auto id = command.get_u64("ticket"sv).value_or(0);
        if (auto location = command.get_array("position"sv); location.has_value() && location->size() == 3) {
            auto latitude = location->at(0).get_double_with_precision_loss();
            auto longitude = location->at(1).get_double_with_precision_loss();
            auto accuracy = location->at(2).get_double_with_precision_loss();
            if (latitude.has_value() && *latitude >= -90 && *latitude <= 90
                && longitude.has_value() && *longitude >= -180 && *longitude <= 180
                && accuracy.has_value() && *accuracy >= 0 && isfinite(*accuracy)) {
                Core::GeolocationCoordinates coordinates;
                coordinates.latitude = *latitude;
                coordinates.longitude = *longitude;
                coordinates.accuracy = *accuracy;
                async_geolocation_position(id, coordinates);
                return {};
            }
        }
        auto reason = flag("denied"sv) ? Core::GeolocationError::Type::PermissionDenied : Core::GeolocationError::Type::PositionUnavailable;
        async_geolocation_error(id, { reason, {} });
        return {};
    }
    if (type == "notice"sv) {
        auto id = command.get_u64("notification"sv).value_or(0);
        auto answer = text("answer"sv);
        if (answer == "shown"sv)
            async_notification_shown(id);
        else if (answer == "clicked"sv)
            async_notification_clicked(id);
        else if (answer == "closed"sv)
            async_notification_closed(id, false);
        else
            async_notification_failed(id);
        return {};
    }
    if (type == "trim"sv) {
        async_trim_memory();
        return {};
    }
    if (type == "forget_related"sv) {
        if (auto related = m_related.take(command.get_u64("token"sv).value_or(0)); related.has_value())
            reject(*related);
        return {};
    }
    if (type == "release"sv) {
        auto token = command.get_u64("lease"sv).value_or(0);
        if (auto lease = m_leases.take(token); lease.has_value()) {
            if (lease->replaced)
                async_release_backing_store(lease->page, lease->bitmap);
            else if (auto page = m_pages.get(lease->view); page.has_value() && page.value()->redisplay && page.value()->installation == lease->installation)
                redisplay(lease->view, *page.value());
        }
        return {};
    }
    if (type == "close"sv) {
        m_engine.loop.quit(0);
        return {};
    }
    if (auto transfer = command.get_u64("download"sv); transfer.has_value()) {
        if (type == "pause"sv)
            async_pause_download(*transfer);
        else if (type == "resume"sv)
            async_resume_download(*transfer);
        else if (type == "cancel"sv)
            async_cancel_download(*transfer);
        return {};
    }
    auto request = command.get_u64("request"sv).value_or(0);
    if (type == "download_path"sv) {
        Optional<ByteString> path;
        if (auto name = command.get_string("path"sv); name.has_value())
            path = name->to_byte_string();
        async_answer_download_path(request, move(path));
        return {};
    }
    auto identity = command.get_object("id"sv);
    if (!identity.has_value())
        return Error::from_string_literal("Missing tab identity");
    auto view = command.get_u64("view"sv).value_or(0);
    auto ratio = number("scale"sv);
    auto width = integer("width"sv);
    auto height = integer("height"sv);
    auto const is_open = type == "open"sv;
    if (is_open || type == "resize"sv || type == "pip_bind"sv) {
        if (width < 1 || height < 1 || width > 16384 || height > 16384 || !(ratio >= 0.25 && ratio <= 8))
            return Error::from_string_literal("Invalid page size");
    }
    if (type == "pip_bind"sv) {
        attach_player(view, command.get_u64("owner"sv).value_or(0), *identity, { width, height }, ratio);
        return {};
    }
    if (type == "pip_end"sv) {
        auto page = m_pages.get(view);
        if (page.has_value() && page.value()->player_owner && !page.value()->closing) {
            auto source = m_pages.get(page.value()->player_owner);
            auto valid = page.value()->bound ? same_tab(page.value()->identity, *identity)
                                             : (source.has_value() && same_tab(source.value()->identity, *identity));
            if (valid) {
                page.value()->closing = true;
                page.value()->shown = false;
                async_pip_did_close(view, flag("keep_playing"sv));
            }
        }
        return {};
    }
    Optional<Related> related;
    if (is_open && command.get_u64("related"sv).has_value()) {
        related = m_related.take(*command.get_u64("related"sv));
        if (!related.has_value())
            return Error::from_string_literal("The new tab request expired");
    }
    if (is_open) {
        if (related.has_value() && related->view) {
            view = related->view;
            if (!m_pages.contains(view))
                return Error::from_string_literal("The new view was closed");
        } else {
            bool dark = flag("dark"sv);
            auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, dark ? "Dark.ini"sv : "Default.ini"sv);
            auto created = create_view({
                .is_private = m_engine.options.private_session ? WebView::IsPrivate::Yes : WebView::IsPrivate::No,
                .device_pixel_ratio = ratio,
                .maximum_frames_per_second = command.get_double_with_precision_loss("hz"sv).value_or(60),
                .display_id = {},
                .high_dynamic_range_headroom = {},
                .system_theme = TRY(Gfx::load_system_theme(theme_path.string())),
                .screen_rects = {},
                .owner_view_id = {},
                .websites_prefer_dark = dark,
                .is_tab = true,
            });
            view = created.view_id();
            if (!view)
                return Error::from_string_literal("Ladybird could not start a renderer");
            m_pages.set(view, make<Page>());
        }
        auto& page = *m_pages.get(view).value();
        page.identity = identity.value();
        page.bound = true;
        page.shown = flag("visible"sv);
        async_view_use_passwords(view, flag("passwords"sv));
        if (auto reading = command.get_integer<u8>("reading"sv).value_or(0))
            async_view_set_reading_style(view, reading);
        async_view_set_reports_session_history(view, true);
        async_view_set_presents_from_cpu_memory(view, m_engine.options.modifier_count == 0);
        async_view_set_system_visibility_state(view, page.shown ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
        async_view_set_current_tab_of_window(view, page.shown);
        if (page.shown)
            async_active_view_changed(view);
        async_view_set_has_system_focus(view, page.shown);
        state_changed(view, view_description(view));
    } else {
        if (!view) {
            // The window may have closed before create_view returned.
            for (auto& it : m_pages) {
                if (same_tab(it.value->identity, *identity)) {
                    view = it.key;
                    break;
                }
            }
        }
        auto page = m_pages.get(view);
        if (!page.has_value() || !same_tab(page.value()->identity, *identity))
            return {};
        if (type == "choose_display"sv) {
            auto node = command.get_u32("node"sv).value_or(0);
            if (files.size() != 1 || !node || node == 0xffffffff)
                return Error::from_string_literal("Missing desktop stream");
            async_view_choose_display(view, request, move(files[0]), node, flag("window"sv));
            return {};
        }
        if (type == "stop_display"sv) {
            async_view_stop_display(view, request);
            return {};
        }
        if (type == "print"sv) {
            if (files.size() != 1)
                return Error::from_string_literal("Missing PDF output");
            async_view_print(view, TRY(String::from_utf8(text("url"sv))), { width, height }, move(files[0]));
            return {};
        }
        if (type == "files"sv) {
            files_chosen(view, request, command, move(files));
            return {};
        }
        if (type == "transfer"sv) {
            page.value()->identity.set("window"sv, command.get_u64("window"sv).value_or(0));
            state_changed(view, view_description(view));
            return {};
        }
    }
    if (is_open || type == "resize"sv) {
        m_pages.get(view).value()->viewport = { width, height };
        async_view_set_viewport(view, { width, height }, ratio);
        async_view_set_window_size(view, { width, height });
        if (m_pages.get(view).value()->player_owner)
            async_pip_did_resize(view, { static_cast<int>(width / ratio), static_cast<int>(height / ratio) });
        if (!is_open)
            return {};
    }
    if (related.has_value()) {
        if (related->navigation.has_value())
            async_view_load_navigation(view, related->navigation.release_value());
        else
            redisplay(view, *m_pages.get(view).value());
        return {};
    }
    if (is_open || type == "navigate"sv) {
        if (is_open) {
            if (auto snapshot = TRY(restore(command)); snapshot.has_value()
                && view_restore_session_history_from_snapshot(view, snapshot.release_value()))
                return {};
        }
        auto url = URL::Parser::basic_parse(text("url"sv));
        if (!url.has_value())
            return Error::from_string_literal("Invalid page address");
        async_view_load(view, url.release_value(), Web::Bindings::NavigationHistoryBehavior::Auto);
        if (!is_open)
            async_view_acknowledge_navigation(view, request);
    } else if (type == "replace_spelling"sv) {
        async_view_replace_context_menu_misspelling(view, TRY(Utf16String::try_from_utf8(text("guess"sv))));
    } else if (type == "subtitle"sv) {
        auto choice = command.get_integer<u32>("choice"sv);
        if (choice.has_value() && choice.value() <= 32)
            async_view_set_context_menu_media_subtitle(view, choice.value());
    } else if (type == "playback_rate"sv) {
        auto rate = number("rate"sv);
        if (rate >= 0.25 && rate <= 4.)
            async_view_set_context_menu_media_playback_rate(view, rate);
    } else if (type == "fullscreen"sv) {
        auto response = text("response"sv);
        if (response == "deny"sv) {
            async_view_deny_fullscreen_window(view);
        } else if (response == "accept"sv) {
            async_view_set_is_fullscreen(view, Web::ViewportIsFullscreen::Yes);
        } else if (response == "exit"sv || response == "left"sv) {
            if (response == "exit"sv)
                async_view_exit_fullscreen(view);
            async_view_set_is_fullscreen(view, Web::ViewportIsFullscreen::No);
        }
    } else if (type == "media_control"sv) {
        auto control = command.get_integer<u8>("control"sv).value_or(255);
        if (control <= to_underlying(WebView::ContextMenuMediaAction::ToggleFullscreen))
            async_view_do_context_menu_media_action(view, static_cast<WebView::ContextMenuMediaAction>(control));
    } else if (type == "copy"sv) {
        async_view_request_selected_text(view, request);
    } else if (type == "cut"sv) {
        async_view_cut_selection(view);
    } else if (type == "paste"sv) {
        async_view_paste(view, Web::Clipboard::PasteMode::AllMimeTypes);
    } else if (type == "select_all"sv) {
        async_view_select_all(view);
    } else if (type == "undo"sv) {
        async_view_undo(view);
    } else if (type == "redo"sv) {
        async_view_redo(view);
    } else if (type == "passwords"sv) {
        async_view_answer_passwords(view, request, TRY(String::from_utf8(text("payload"sv))));
    } else if (type == "passkey_choice"sv) {
        async_view_answer_passkey_choice(view, request, command.get_u32("index"sv));
    } else if (type == "pin"sv) {
        Optional<String> pin;
        if (auto value = command.get_string("pin"sv); value.has_value())
            pin = *value;
        async_view_answer_pin(view, request, move(pin));
    } else if (type == "inspect"sv) {
        async_view_inspect(view, command.get_u64("session"sv).value_or(0), command.get_integer<u8>("operation"sv).value_or(0),
            command.get_u64("space"sv).value_or(0), command.get_u64("serial"sv).value_or(0),
            command.get_i64("node_id"sv).value_or(0), TRY(String::from_utf8(text("value"sv))));
    } else if (type == "document_query"sv) {
        async_view_document_query(view, request, command.get_integer<u8>("operation"sv).value_or(0),
            command.get_u64("space"sv).value_or(0), command.get_u64("serial"sv).value_or(0),
            command.get_i64("node_id"sv).value_or(0), TRY(String::from_utf8(text("value"sv))));
    } else if (type == "scan_otp_setup"sv) {
        async_view_scan_otp_setup(view, request);
    } else if (type == "fill_field"sv) {
        async_view_fill_login_field(view, command.get_u64("ticket"sv).value_or(0), command.get_integer<u8>("purpose"sv).value_or(0), command.get_bool("require_empty"sv).value_or(true), TRY(String::from_utf8(text("value"sv))));
    } else if (type == "check_close"sv) {
        // Hub counts listeners across all the frames in this tab. LibWeb
        // can ask about unsaved changes only after its page becomes visible.
        auto shown = m_pages.get(view).value()->shown;
        if (!view_needs_beforeunload_check(view)) {
            view_close_preflight_finished(view, request, true);
        } else if (!shown) {
            JsonObject data;
            data.set("request_id"sv, request);
            send_event("view_show_for_close"sv, view, move(data));
        } else {
            async_view_request_close_preflight(view, request);
        }
    } else if (type == "lifecycle"sv) {
        async_view_request_sleep(view, request, flag("discard"sv));
    } else if (type == "decline_discard"sv) {
        async_view_decline_discard(view);
    } else if (type == "clipboard"sv) {
        async_view_answer_clipboard(view, request, TRY(String::from_utf8(text("text"sv))));
    } else if (type == "answer"sv) {
        async_view_answer(view, request, flag("accepted"sv));
    } else if (type == "alert_closed"sv) {
        async_view_alert_closed(view);
    } else if (type == "confirm_closed"sv) {
        async_view_confirm_closed(view, flag("accepted"sv));
    } else if (type == "prompt_closed"sv) {
        Optional<Utf16String> response;
        if (auto value = command.get_string("response"sv); value.has_value())
            response = TRY(Utf16String::try_from_utf8(*value));
        async_view_prompt_closed(view, move(response));
    } else if (type == "theme"sv) {
        bool dark = flag("dark"sv);
        auto path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, dark ? "Dark.ini"sv : "Default.ini"sv);
        async_view_set_system_theme(view, TRY(Gfx::load_system_theme(path.string())));
        async_view_set_page_background_color_to_system_canvas(view, dark);
    } else if (type == "destroy"sv) {
        async_view_prepare_for_immediate_close(view);
        async_destroy_view(view);
        m_pages.remove(view);
    } else if (type == "display"sv) {
        auto frequency = number("hz"sv);
        if (frequency >= 10 && frequency <= 1000)
            async_view_set_display_metadata(view, {}, frequency, {});
    } else if (type == "visibility"sv) {
        bool shown = flag("visible"sv);
        async_view_set_system_visibility_state(view, shown ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
        async_view_set_current_tab_of_window(view, shown);
        auto& page = *m_pages.get(view).value();
        page.shown = shown;
        if (shown) {
            if (!page.player_owner)
                async_active_view_changed(view);
            redisplay(view, page);
        }
    } else if (type == "focus"sv) {
        async_view_set_has_system_focus(view, flag("focused"sv));
    } else if (type == "back"sv || type == "forward"sv) {
        async_view_traverse_the_history_by_delta(view, type == "back"sv ? -1 : 1);
        async_view_acknowledge_navigation(view, request);
    } else if (type == "reload"sv) {
        async_view_reload(view, flag("bypass"sv) ? WebView::BypassCache::Yes : WebView::BypassCache::No);
        async_view_acknowledge_navigation(view, request);
    } else if (type == "stop"sv) {
        async_view_stop_loading(view);
        async_view_acknowledge_navigation(view, request);
    } else if (type == "mute"sv) {
        async_view_toggle_page_mute_state(view);
    } else if (type == "reading"sv) {
        async_view_set_reading_style(view, command.get_integer<u8>("reading"sv).value_or(0));
    } else if (type == "zoom_in"sv) {
        async_view_zoom_in(view);
    } else if (type == "zoom_out"sv) {
        async_view_zoom_out(view);
    } else if (type == "reset_zoom"sv) {
        async_view_reset_zoom(view);
    } else if (type == "find"sv) {
        async_view_find_in_page(view, TRY(Utf16String::try_from_utf8(text("query"sv))), AK::CaseSensitivity::CaseInsensitive);
    } else if (type == "next"sv) {
        async_view_find_in_page_next_match(view);
    } else if (type == "previous"sv) {
        async_view_find_in_page_previous_match(view);
    } else if (type == "end_find"sv) {
        async_view_find_in_page_end(view);
    } else if (type == "pointer"sv) {
        auto kind = integer("kind"sv);
        if (kind < 0 || kind > 5)
            return Error::from_string_literal("Invalid pointer action");
        Web::MouseEvent event {};
        event.type = static_cast<Web::MouseEvent::Type>(kind);
        event.position = { round_to<int>(number("x"sv)), round_to<int>(number("y"sv)) };
        event.screen_position = event.position;
        event.button = static_cast<Web::UIEvents::MouseButton>(integer("button"sv));
        event.buttons = static_cast<Web::UIEvents::MouseButton>(integer("buttons"sv));
        event.modifiers = static_cast<Web::UIEvents::KeyModifier>(integer("modifiers"sv));
        event.wheel_delta_x = number("dx"sv);
        event.wheel_delta_y = number("dy"sv);
        event.wheel_tick_120ths_x = number("ticks_x"sv);
        event.wheel_tick_120ths_y = number("ticks_y"sv);
        event.wheel_delta_precision = flag("precise"sv) ? Web::WheelDeltaPrecision::Precise : Web::WheelDeltaPrecision::Discrete;
        event.scroll_gesture_phase = static_cast<Web::ScrollGesturePhase>(integer("phase"sv));
        event.click_count = integer("count"sv);
        async_view_enqueue_mouse_event(view, request, move(event));
    } else if (type == "key"sv) {
        Web::KeyEvent event {};
        event.type = flag("down"sv) ? Web::KeyEvent::Type::KeyDown : Web::KeyEvent::Type::KeyUp;
        event.code_point = command.get_u32("code"sv).value_or(0);
        if (auto scan_code = command.get_u32("physical"sv); scan_code.has_value())
            event.physical_key = Web::UIEvents::physical_key_from_scan_code(*scan_code);
        // The upstream deserializer asserts on unknown keys. A new
        // keyboard layout must still be able to deliver Unicode text.
        event.key = Web::UIEvents::code_point_to_key_code(event.code_point);
        auto name = text("key"sv);
#define __ENUMERATE_KEY_CODE(sym, label, code) \
    if (name == label##sv)                     \
        event.key = Web::UIEvents::KeyCode::Key_##sym;
        ENUMERATE_KEY_CODES
#undef __ENUMERATE_KEY_CODE
        event.modifiers = static_cast<Web::UIEvents::KeyModifier>(integer("modifiers"sv));
        event.repeat = flag("repeat"sv);
        event.should_insert_text = flag("insert"sv);
        async_view_enqueue_key_event(view, request, move(event));
    } else if (type == "commit"sv || type == "preedit"sv) {
        async_view_edit_from_input_method(view, request, type == "commit"sv, TRY(Utf16String::try_from_utf8(text("text"sv))), integer("start"sv), integer("length"sv));
    } else if (type == "clear_site_data"sv) {
        async_view_clear_site_data(view, TRY(String::from_utf8(text("origin"sv))));
    } else if (type == "set_shield"sv) {
        auto const& origin = m_pages.get(view).value()->origin;
        if (origin.has_value() && !origin->is_opaque() && origin->serialize() == text("origin"sv))
            async_view_set_shield(view, origin->serialize(), flag("enabled"sv));
    } else if (type == "reset_permissions"sv || type == "block_permission"sv || type == "revoke_permission"sv) {
        auto const& origin = m_pages.get(view).value()->origin;
        if (origin.has_value() && origin->serialize() == text("origin"sv)) {
            if (type == "reset_permissions"sv)
                async_view_reset_site_permissions(view, *origin);
            else if (auto name = Web::Permissions::permission_name_from_string(text("name"sv)); name.has_value())
                async_view_set_site_permission(view, *origin, *name,
                    type == "block_permission"sv ? Optional<WebView::PermissionDecision> { WebView::PermissionDecision::Block } : Optional<WebView::PermissionDecision> {});
        }
    } else if (type == "permission_shown"sv) {
        if (auto question = m_pages.get(view).value()->permissions.get(request); question.has_value())
            async_view_did_show_permission_prompt(view, *question);
    } else if (type == "permission"sv) {
        auto& page = *m_pages.get(view).value();
        auto question = page.permissions.take(request);
        if (!question.has_value())
            return {};
        auto outcome = Web::Permissions::PromptOutcome::Cancelled;
        auto decision = text("decision"sv);
        if (page.origin.has_value() && question->top_level_origin.is_same_origin(*page.origin)
            && question->kind == WebView::PermissionPromptKind::Question) {
            if (decision == "once"sv) {
                auto index = command.get_u32("device"sv);
                if (question->devices.is_empty())
                    outcome = Web::Permissions::PromptOutcome::AllowOnce;
                else if (index.has_value() && *index < question->devices.size()) {
                    async_view_did_choose_permission_prompt_device(view, *question, question->devices[*index].id);
                    outcome = Web::Permissions::PromptOutcome::AllowOnce;
                }
            } else if (decision == "block"sv) {
                outcome = Web::Permissions::PromptOutcome::Block;
            }
        }
        async_view_answer_permission_request(view, request, outcome);
    } else if (type == "fallback"sv) {
        async_view_set_presents_from_cpu_memory(view, true);
    } else {
        return Error::from_string_literal("The engine does not support this action");
    }
    return {};
}

// Olo has no PRIMARY selection. A change in the highlighted text must
// never replace the clipboard. All clipboard traffic needs a live view.
void Connection::app_set_clipboard_text(String, WebView::Application::ClipboardType) { }
void Connection::app_insert_clipboard_item(Web::Clipboard::SystemClipboardItem) { }

void Connection::app_read_clipboard_text(u64 request_id, WebView::Application::ClipboardType)
{
    async_answer_clipboard_text(request_id, Utf16String {});
}

void Connection::app_read_clipboard_item(u64 request_id)
{
    async_answer_clipboard_item(request_id, {});
}
