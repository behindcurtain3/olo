// Only the file name and the opened handle cross into Hub. The web
// process has no reason to know the location of the enclosing folder.
void Connection::view_request_file_picker(u64 view, String origin, Web::HTML::FileFilter filter, Web::HTML::AllowMultipleFiles multiple)
{
    if (!m_pages.contains(view)) {
        async_view_file_picker_closed(view, {});
        return;
    }
    auto& page = *m_pages.get(view).value();
    if (page.file_request)
        return;
    page.file_request = ++m_next_file_request;
    page.file_multiple = multiple == Web::HTML::AllowMultipleFiles::Yes;
    JsonObject data;
    data.set("request"sv, page.file_request);
    data.set("origin"sv, move(origin));
    data.set("multiple"sv, page.file_multiple);
    JsonArray accepts;
    using Filter = Web::HTML::FileFilter;
    for (auto const& item : filter.filters) {
        if (accepts.size() == 64)
            break;
        if (auto* type = item.get_pointer<Filter::FileType>()) {
            auto name = *type == Filter::FileType::Audio ? "audio/*"sv : *type == Filter::FileType::Image ? "image/*"sv : "video/*"sv;
            MUST(accepts.append(MUST(String::from_utf8(name))));
        } else if (auto* extension = item.get_pointer<Filter::Extension>(); extension && extension->value.length_in_code_units() <= 32) {
            MUST(accepts.append(extension->value.to_utf8()));
        } else if (auto* mime = item.get_pointer<Filter::MimeType>(); mime && mime->value.length_in_code_units() <= 128) {
            MUST(accepts.append(mime->value.to_utf8()));
        }
    }
    data.set("accepts"sv, move(accepts));
    send_event("file_picker"sv, view, move(data));
}

void Connection::files_chosen(u64 view, u64 request, JsonObject const& command, Vector<IPC::File> files)
{
    auto& page = *m_pages.get(view).value();
    auto target = command.get_object("drop_at"sv);
    if (!target.has_value()) {
        if (!request || request != page.file_request)
            return;
        page.file_request = 0;
    }
    auto cancel_picker = [&] {
        if (!target.has_value())
            async_view_file_picker_closed(view, {});
    };
    auto names = command.get_array("names"sv);
    if (!names.has_value() || names->size() != files.size() || (!target.has_value() && !page.file_multiple && files.size() > 1)) {
        cancel_picker();
        return;
    }
    Vector<Web::HTML::SelectedFile> selected;
    for (size_t i = 0; i < files.size(); ++i) {
        auto const& name = names->at(i);
        struct stat info {};
        if (!name.is_string() || name.as_string().is_empty() || name.as_string().contains('/') || fstat(files[i].fd(), &info) != 0 || !S_ISREG(info.st_mode) || info.st_nlink != 0) {
            cancel_picker();
            return;
        }
        i64 modified = static_cast<i64>(info.st_mtim.tv_sec) * 1000 + info.st_mtim.tv_nsec / 1000000;
        selected.append(Web::HTML::SelectedFile { Utf16String::from_utf8(name.as_string()), move(files[i]), modified });
    }
    if (target.has_value()) {
        auto x = target->get_i32("x"sv).value_or(-1);
        auto y = target->get_i32("y"sv).value_or(-1);
        if (x >= 0 && y >= 0 && !selected.is_empty())
            async_view_drop_files(view, target->get_u64("space"sv).value_or(0), target->get_u64("serial"sv).value_or(0), { x, y }, move(selected));
        return;
    }
    async_view_file_picker_closed(view, move(selected));
}
