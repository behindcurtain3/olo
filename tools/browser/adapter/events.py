"""Translate the pinned Hub UI endpoint to Olo events. Keep engine objects in C++."""

from pathlib import Path
import re
import sys

# These messages transfer ownership or need more than a value conversion.
custom = set("""
spell_checker_suggest spell_checker_find_text_replacement spell_checker_check spell_checker_guesses
pip_open pip_close pip_hide pip_set_video_size
app_set_clipboard_text app_insert_clipboard_item app_read_clipboard_text app_read_clipboard_item
view_favicon_change view_install_backing_stores view_add_backing_stores view_retire_backing_stores
view_present_backing_store view_accept_presented_backing_store
view_keep_front_backing_store_as_backup view_clear_backup_backing_store
view_clear_backing_stores view_state_changed download_added download_updated
view_request_permission view_cancel_permission_prompt view_session_history_changed view_request_context_menu
view_request_security_key_prompt view_request_file_picker
notification_show app_focus_view_from_notification app_open_url_in_new_tab_from_notification
view_open_new_view app_open_view_in_new_tab app_open_navigation_in_new_tab
app_open_navigation_in_new_window app_open_url_in_new_tab
""".split())
scalar = set("bool u8 i32 u32 i64 u64 size_t double String".split())
enum = set("""
WebView::IsPrivate Web::HTML::ActivateTab WebView::PasskeyChoiceKind WebView::SecurityKeyPromptKind
WebView::PasskeyMessage WebView::PhonePromptState WebView::PinPromptReason WebView::TabIndicator Web::HTML::AllowMultipleFiles
WebView::ViewImplementation::WebContentCrashReason WebView::Application::ClipboardType
WebView::CaptureDevice Web::EventResult WebView::HistoryVisitTransition
""".split())


def field(ty, name):
    if ty in scalar:
        return name
    if ty in enum:
        return f"static_cast<int>({name})"
    if ty == "Utf16String":
        return f"{name}.to_utf8()"
    if ty in {"URL::URL", "URL::Origin"}:
        return f"{name}.serialize()"
    if ty == "ByteString":
        return f"String::from_utf8_with_replacement_character({name})"
    return None


def generate(ipc):
    pending = custom.copy()
    for line in ipc.split("endpoint HubClient\n{", 1)[1].splitlines():
        line = line.strip()
        if not line or line.startswith("//") or line == "}":
            continue
        name, args = re.fullmatch(r"(\w+)\((.*)\) =\|", line).groups()
        head = f"void {name}({args}) override"
        if name in pending:
            pending.remove(name)
            yield head + ";"
            continue
        view = "0"
        yield head + " {"
        yield "    JsonObject fields;"
        for arg in filter(None, args.split(", ")):
            ty, key = arg.rsplit(" ", 1)
            if key == "view_id" and ty == "u64" and name.startswith("view_"):
                view = key
                continue
            wire_key = {"type": "kind", "id": "item_id"}.get(key, key)
            if expr := field(ty, key):
                yield f'    fields.set("{wire_key}"sv, {expr});'
            elif ty.startswith("Optional<") and (expr := field(ty[9:-1], key + ".value()")):
                yield f'    if ({key}.has_value()) fields.set("{wire_key}"sv, {expr});'
            elif ty.startswith("Vector<") and (expr := field(ty[7:-1], "item")):
                yield f"    JsonArray {key}_array;"
                yield f"    for (auto const& item : {key}) MUST({key}_array.append({expr}));"
                yield f'    fields.set("{wire_key}"sv, move({key}_array));'
            else:
                yield f"    (void){key};"
        yield f'    send_event("{name}"sv, {view}, move(fields));'
        yield "}"
    if pending:
        raise ValueError(f"Missing Hub messages {sorted(pending)}")


if __name__ == "__main__":
    Path(sys.argv[2]).write_text("\n".join(generate(Path(sys.argv[1]).read_text())) + "\n")
