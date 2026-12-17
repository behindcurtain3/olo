// WebContent identifies a login field by its control ID, purpose and the
// author's field key. It keeps protected values out of input method updates.
namespace {

using LoginInput = Web::HTML::HTMLInputElement;
using LoginSelect = Web::HTML::HTMLSelectElement;
using LoginElement = Web::DOM::Element;

#include "FieldHints.inc"

static bool protected_input(Web::DOM::Element const& element)
{
    if (auto const* input = as_if<LoginInput>(element); input && input->type_state() == LoginInput::TypeAttributeState::Password)
        return true;
    return sensitive_field(element);
}

#include "PaymentRoles.inc"
#include "CardFields.inc"

// Read the control's own label. An email address field elsewhere on
// the same form says nothing about how a verification code was sent.
static Optional<FieldHints> labelled_hints(LoginElement& field)
{
    auto hints = field_hints(field);
    if (!hints.has_value())
        return {};
    auto labels = as<Web::HTML::HTMLElement>(field).labels();
    if (labels) {
        for (u32 i = 0; i < 3; ++i) {
            auto* node = labels->item(i);
            if (!node)
                break;
            auto text = node->child_text_content();
            if (text.length_in_code_units() <= 160 && text.utf16_view().validate())
                hints->label = MUST(String::formatted("{} {}", hints->label, text.to_utf8().to_ascii_lowercase()));
        }
    }
    return hints;
}

static u8 login_purpose(LoginElement& field, String& key, StringView& role)
{
    using Type = LoginInput::TypeAttributeState;
    if (!field.is_connected() || field.is_actually_disabled())
        return 0;
    auto const* input = as_if<LoginInput>(field);
    auto const* select = as_if<LoginSelect>(field);
    if ((!input || !input->is_mutable()) && (!select || !select->is_mutable()))
        return 0;
    auto type = input ? input->type_state() : Type::Text;
    if (type != Type::Text && type != Type::Email && type != Type::Password && type != Type::Telephone && type != Type::Number && type != Type::Month)
        return 0;
    auto hints = labelled_hints(field);
    if (!hints.has_value())
        return 0;
    auto const& [name, id, autocomplete, label] = *hints;
    key = MUST(String::formatted("{}:{}:{}:{}", to_underlying(type), name, id, autocomplete));
    role = payment_field(*hints);
    if (!role.is_empty())
        return 6;
    if (select || type == Type::Month || hints->payment())
        return 0;
    if (hints->code()) {
        role = "code"sv;
        return 4;
    }
    if (type == Type::Password) {
        if (autocomplete.contains("new-password"sv)) {
            role = "new"sv;
            return 3;
        }
        role = "password"sv;
        return 2;
    }
    if (hints->password())
        return 0;
    if (autocomplete.contains("username"sv) || autocomplete.contains("email"sv) || type == Type::Email
        || label.contains("username"sv) || label.contains("login"sv) || label.contains("email"sv) || label.contains("e-mail"sv)) {
        role = "username"sv;
        return 1;
    }
    if (type == Type::Text && (!name.is_empty() || !id.is_empty())) {
        role = "unlabelled"sv;
        return 5;
    }
    return 0;
}

static bool hits_control(LoginElement&, Gfx::IntRect);

static bool visible_field(LoginElement& field)
{
    return field.check_visibility({ .check_opacity = true, .check_visibility_css = true })
        && hits_control(field, field.get_bounding_client_rect().to_type<int>());
}

static Web::HTML::HTMLFormElement* field_form(LoginElement& element)
{
    if (auto* input = as_if<LoginInput>(element))
        return input->form();
    if (auto* select = as_if<LoginSelect>(element))
        return select->form();
    return nullptr;
}

struct FillTarget {
    GC::Root<LoginElement> element;
    StringView role;
};

struct FillGroup {
    Vector<FillTarget> targets;
    String identity;
    bool has_new_password { false };

    LoginElement* unique(StringView role) const
    {
        LoginElement* result = nullptr;
        for (auto const& target : targets) {
            if (target.role != role)
                continue;
            if (result)
                return nullptr;
            result = target.element.ptr();
        }
        return result;
    }

    bool combined() const { return !has_new_password && unique("username"sv) && unique("password"sv); }
};

// Keep a description of the exact controls the user saw before asking
// Passwords. A script can replace a sibling without moving focus.
static FillGroup fields_for(LoginElement& focus, u8 purpose)
{
    FillGroup group;
    auto* form = field_form(focus);
    JsonArray snapshot;
    if (form) {
        snapshot.must_append(form->unique_id().value());
        auto action = form->get_attribute_value(Web::HTML::AttributeNames::action);
        if (action.length_in_code_units() > 4096)
            return {};
        snapshot.must_append(action.to_utf8());
    }
    auto consider = [&](LoginElement& other) {
        if (group.targets.size() >= 24 || (!is<LoginInput>(other) && !is<LoginSelect>(other)) || field_form(other) != form)
            return;
        String key;
        StringView role;
        auto candidate = login_purpose(other, key, role);
        if (!candidate || (&other != &focus && !((purpose <= 2 && candidate <= 3) || (purpose == 6 && candidate == 6)
            || (purpose == 4 && candidate == 4 && as<LoginInput>(other).max_length() == 1))))
            return;
        if (!visible_field(other))
            return;
        snapshot.must_append(other.unique_id().value());
        snapshot.must_append(key);
        snapshot.must_append(role);
        group.targets.append({ other, role });
        group.has_new_password |= candidate == 3;
    };
    if (form) {
        for (auto& element : Web::HTML::form_submittable_elements(*form))
            consider(*element);
    } else if (purpose == 3 || purpose == 5) {
        consider(focus);
    } else {
        size_t visited = 0;
        focus.root().for_each_in_inclusive_subtree_of_type<LoginElement>([&](LoginElement& element) {
            consider(element);
            return ++visited >= 2048 ? Web::TraversalDecision::Break : Web::TraversalDecision::Continue;
        });
        if (visited == 2048)
            return {};
    }
    if (group.targets.size() >= 24 || !group.targets.first_matching([&](auto const& target) { return target.element.ptr() == &focus; }).has_value())
        return {};
    group.identity = snapshot.serialized();
    return group;
}

// Only visible account labels can affect the order. Bound this walk and
// run it on a new focus, never for a caret move or a frame.
static void describe_account(LoginElement& focus, u8 purpose, FillGroup const& group, JsonObject& details)
{
    JsonArray shown;
    bool empty = true;
    for (auto const& target : group.targets) {
        auto* input = as_if<LoginInput>(target.element.ptr());
        if (!input || input->value().is_empty())
            continue;
        empty = false;
        if (target.role == "username"sv && input->value().length_in_code_units() <= 254)
            shown.must_append(input->value().to_utf8());
    }
    details.set("empty"sv, empty);
    details.set("combined"sv, group.combined());
    if (purpose == 3 || purpose >= 5)
        return;

    auto hints = labelled_hints(focus);
    bool texted = false;
    bool mailed = false;
    bool app = false;
    auto notice = [&](String const& text, bool own_label = false) {
        auto lower = text.to_ascii_lowercase();
        texted |= lower.contains("sms"sv) || lower.contains("texted"sv) || lower.contains("text message"sv)
            || lower.contains("sent to your phone"sv) || lower.contains("by text"sv);
        mailed |= lower.contains("inbox"sv) || lower.contains("emailed"sv) || lower.contains("e-mailed"sv)
            || ((lower.contains("email"sv) || lower.contains("e-mail"sv))
                && (own_label || lower.contains("code"sv) || lower.contains("sent"sv) || lower.contains("check"sv)));
        app |= lower.contains("authenticator"sv) || lower.contains("totp"sv) || lower.contains("verification app"sv);
    };
    if (hints.has_value()) {
        notice(hints->label, true);
        details.set("webauthn"sv, hints->autocomplete.contains("webauthn"sv));
        details.set("declared"sv, hints->autocomplete.contains("one-time-code"sv));
    }
    Web::Layout::ForcedReadScope read { focus.document() };
    size_t count = 0;
    focus.root().for_each_in_inclusive_subtree([&](Web::DOM::Node& node) {
        if (++count > 768)
            return Web::TraversalDecision::Break;
        auto* text = as_if<Web::DOM::Text>(node);
        if (!text || !text->layout_node(read) || text->data().length_in_code_units() > 512)
            return Web::TraversalDecision::Continue;
        auto visible = text->data().to_utf8();
        auto value = visible.bytes_as_string_view().trim_whitespace();
        if (value.is_empty())
            return Web::TraversalDecision::Continue;
        if (purpose == 4)
            notice(visible);
        if (shown.size() < 12 && !value.contains('@')) {
            for (auto label : { "signing in as "sv, "signed in as "sv, "continue as "sv, "username: "sv }) {
                if (value.starts_with(label, CaseSensitivity::CaseInsensitive) && value.length() > label.length() && value.length() <= 254) {
                    shown.must_append(value.substring_view(label.length()).trim_whitespace());
                    break;
                }
            }
        }
        if (shown.size() < 12 && value.contains('@')) {
            for (auto part : value.split_view_if([](char ch) { return is_ascii_space(ch) || ch == '<' || ch == '>' || ch == '(' || ch == ')'; })) {
                if (part.contains('@') && part.length() <= 254 && shown.size() < 12)
                    shown.must_append(part.trim(".,:;"sv));
            }
        }
        return Web::TraversalDecision::Continue;
    });
    details.set("shown"sv, move(shown));
    details.set("sms"sv, texted);
    details.set("mail"sv, mailed);
    details.set("app"sv, app);
    if (purpose == 4) {
        auto length = as<LoginInput>(focus).max_length();
        if (length >= 4 && length <= 12)
            details.set("digits"sv, length);
        if (length == 1 && group.targets.size() >= 4 && group.targets.size() <= 12)
            details.set("digits"sv, group.targets.size());
    }
}

}

#include "Checkout.inc"

void ConnectionFromClient::describe_login_focus(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        m_login_focus.remove(page_id.value());
        return;
    }
    auto clear = [&] {
        if (m_login_focus.remove(page_id.value()))
            async_did_focus_login_field(page_id, Web::HTML::CrossProcessId {}, 0, 0, String {});
    };
    auto navigable = page->page().hosted_focused_navigable();
    auto document = navigable ? navigable->active_document() : nullptr;
    auto* field = document ? as_if<LoginElement>(document->focused_area().ptr()) : nullptr;
    if (!field || !document->is_fully_active())
        return clear();
    FieldFocus next;
    next.document = document->id();
    next.field = field->unique_id().value();
    StringView role;
    next.purpose = login_purpose(*field, next.key, role);
    if (!next.purpose)
        return clear();
    auto old = m_login_focus.get(page_id.value());
    if (old.has_value() && old->document == next.document && old->field == next.field && old->purpose == next.purpose && old->key == next.key)
        return;
    auto group = fields_for(*field, next.purpose);
    if (group.targets.is_empty())
        return clear();
    auto box = page->page().enclosing_device_rect(navigable->to_page_rect(field->get_bounding_client_rect())).to_type<int>();
    JsonObject details;
    details.set("key"sv, next.key);
    details.set("x"sv, box.x());
    details.set("y"sv, box.y());
    details.set("width"sv, box.width());
    details.set("height"sv, box.height());
    if (next.purpose == 6) {
        auto roles = card_roles(group);
        if (!roles || !checkout_visible(*navigable))
            return clear();
        details.set("card_roles"sv, roles);
    }
    describe_account(*field, next.purpose, group, details);
    next.group = move(group.identity);
    next.serial = ++m_last_field_serial;
    async_did_focus_login_field(page_id, next.document, next.serial, next.purpose, details.serialized());
    m_login_focus.set(page_id.value(), move(next));
}

void ConnectionFromClient::fill_login_field(Web::PageId page_id, Web::HTML::CrossProcessId expected, u64 serial, u8 purpose, bool require_empty, String value)
{
    bool accepted = false;
    ScopeGuard report = [&] {
        async_did_fill_login_field(page_id, expected, serial, accepted);
    };
    auto focus = m_login_focus.get(page_id.value());
    if (!serial || !focus.has_value() || focus->serial != serial || focus->document != expected)
        return;
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto navigable = page->page().hosted_focused_navigable();
    auto document = navigable ? navigable->active_document() : nullptr;
    if (!document || !document->is_fully_active() || document->id() != expected)
        return;
    auto* field = as_if<LoginElement>(document->focused_area().ptr());
    if (!field || field->unique_id().value() != focus->field)
        return;
    String key;
    StringView role;
    auto current = login_purpose(*field, key, role);
    if (key != focus->key || current != focus->purpose)
        return;
    auto group = fields_for(*field, current);
    if (group.targets.is_empty() || group.identity != focus->group || (purpose == 6 && !checkout_visible(*navigable)))
        return;
    if (require_empty) {
        for (auto const& target : group.targets) {
            auto const* input = as_if<LoginInput>(target.element.ptr());
            if (!input || !input->value().is_empty())
                return;
        }
    }
    bool account = purpose == 7 && current <= 2 && group.combined();
    if (current != purpose && !account && !(current == 5 && purpose == 1))
        return;
    if (value.is_empty() || (purpose == 4 && value.bytes_as_string_view().length() > 12))
        return;

    // An answer is single use. Keep the focused control until blur so
    // setting the value cannot immediately reopen the list.
    focus->serial = 0;
    m_login_focus.set(page_id.value(), *focus);
    Web::HTML::TemporaryExecutionContext context(document->relevant_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
    auto still_here = [&] {
        auto active = m_login_focus.get(page_id.value());
        return active.has_value() && active->field == focus->field && !active->serial
            && document->is_fully_active() && document->focused_area().ptr() == field && field->is_connected()
            && page->page().hosted_focused_navigable() == navigable;
    };
    auto valid = [&] {
        return still_here() && (purpose != 6 || checkout_visible(*navigable)) && fields_for(*field, current).identity == focus->group;
    };
    auto fill = [&](LoginElement& element, String const& text) {
        return enter_field(as<LoginInput>(element), text, valid);
    };

    if (account || purpose == 6) {
        auto parsed = JsonValue::from_string(value);
        if (parsed.is_error() || !parsed.value().is_object())
            return;
        auto const& values = parsed.value().as_object();
        if (account) {
            // Only fill a pair where the form has a single current
            // password and username. Fill the username first so a
            // handler that moves focus cannot get the password.
            for (auto name : { "username"sv, "password"sv }) {
                auto text = values.get_string(name);
                if (!text.has_value() || text->is_empty())
                    continue;
                auto* target = group.unique(name);
                if (!target || !fill(*target, *text))
                    return;
            }
        } else if (!enter_card(group, values, valid)) {
            return;
        }
    } else if (purpose == 4 && as<LoginInput>(*field).max_length() == 1) {
        auto digits = value.bytes_as_string_view();
        if (digits.length() != group.targets.size() || digits.length() < 4)
            return;
        for (size_t i = 0; i < digits.length(); ++i) {
            if (!is_ascii_digit(digits[i]) || !fill(*group.targets[i].element, MUST(String::from_utf8(digits.substring_view(i, 1)))))
                return;
        }
    } else if (!fill(*field, value)) {
        return;
    }
    accepted = still_here();
    update_input_method_state(page_id);
}
void ConnectionFromClient::offer_login(Web::PageId page_id, Web::HTML::HTMLFormElement& form)
{
    auto& document = form.document();
    if (!document.is_fully_active() || !form.is_connected())
        return;
    String username;
    String current;
    String replacement;
    for (auto& element : Web::HTML::form_submittable_elements(form)) {
        auto* input = as_if<LoginInput>(*element);
        if (!input || !input->has_user_value())
            continue;
        String key;
        StringView role;
        auto purpose = login_purpose(*input, key, role);
        if (purpose == 0 || purpose == 4 || purpose == 6 || input->value().is_empty())
            continue;
        if (purpose == 1 || purpose == 5) {
            if (username.is_empty() || purpose == 1)
                username = input->value().to_utf8();
            continue;
        }
        auto& password = purpose == 3 ? replacement : current;
        auto value = input->value().to_utf8();
        if (!password.is_empty() && value != password)
            return;
        password = move(value);
    }
    auto password = replacement.is_empty() ? move(current) : move(replacement);
    if (!password.is_empty() && password.bytes_as_string_view().length() <= 4096 && username.bytes_as_string_view().length() <= 512)
        async_did_submit_login(page_id, document.id(), move(username), move(password));
}
