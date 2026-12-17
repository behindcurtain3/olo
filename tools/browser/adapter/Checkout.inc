namespace {

// Called after each input handler too. A page can move focus, replace
// a control or change a form action while a fill is in progress.
static bool enter_field(LoginInput& input, String const& text, auto const& valid)
{
    if (text.is_empty() || !valid())
        return false;
    auto data = Utf16String::from_utf8(text);
    if ((input.max_length() >= 0 && data.length_in_code_units() > static_cast<size_t>(input.max_length())) || input.set_value(data).is_exception())
        return false;
    input.mark_user_fill();
    auto event = Web::DOM::Event::create(input.document().relevant_settings_object(), Web::HTML::EventNames::input);
    event->set_bubbles(true);
    event->set_composed(true);
    input.dispatch_event(*event);
    if (!valid() || !input.is_connected() || input.value() != data)
        return false;
    auto change = Web::DOM::Event::create(input.document().relevant_settings_object(), Web::HTML::EventNames::change);
    change->set_bubbles(true);
    input.dispatch_event(*change);
    return valid() && input.is_connected() && input.value() == data;
}

static u32 card_roles(FillGroup const& group)
{
    u32 roles = 0;
    for (auto const& target : group.targets) {
        auto role = payment_bit(target.role);
        if (!role || (roles & role))
            return 0;
        roles |= role;
    }
    return roles;
}

static bool enter_card(FillGroup const& group, JsonObject const& values, auto const& valid)
{
    bool changed = false;
    for (auto const& target : group.targets) {
        if (!valid())
            return false;
        if (auto* select = as_if<LoginSelect>(target.element.ptr())) {
            if (auto text = values.get_string(target.role); text.has_value() && !text->is_empty())
                changed |= choose_payment_option(*select, target.role, *text);
        } else {
            auto& input = as<LoginInput>(*target.element);
            auto text = payment_value(values, target.role, input);
            if (text.is_empty())
                continue;
            if (!enter_field(input, text, valid))
                return false;
            changed = true;
        }
    }
    return changed && valid();
}

static bool checkout_visible(Web::HTML::LocalNavigable& frame)
{
    for (auto* here = &frame; here; ) {
        if (auto intersection = here->viewport_intersection(); intersection.has_value())
            return !intersection->is_empty();
        if (!here->parent())
            return true;
        auto container = here->container();
        if (!container || !visible_field(*container))
            return false;
        here = container->document().navigable().ptr();
    }
    return false;
}

// An unfocused frame qualifies only if it contains a single visible
// checkout. Do not overwrite text the user entered in another frame.
static FillGroup checkout_in(Web::DOM::Document& document)
{
    LoginElement* first = nullptr;
    bool ambiguous = false;
    size_t visited = 0;
    document.for_each_in_inclusive_subtree_of_type<LoginElement>([&](LoginElement& field) {
        if (++visited > 2048) {
            ambiguous = true;
            return Web::TraversalDecision::Break;
        }
        if (!is<LoginInput>(field) && !is<LoginSelect>(field))
            return Web::TraversalDecision::Continue;
        String key;
        StringView role;
        if (login_purpose(field, key, role) != 6 || !visible_field(field))
            return Web::TraversalDecision::Continue;
        if (first && field_form(*first) != field_form(field)) {
            ambiguous = true;
            return Web::TraversalDecision::Break;
        }
        first = &field;
        return Web::TraversalDecision::Continue;
    });
    if (ambiguous || !first)
        return {};
    auto group = fields_for(*first, 6);
    for (auto const& target : group.targets) {
        if (auto* input = as_if<LoginInput>(target.element.ptr()); input && !input->value().is_empty())
            return {};
    }
    return group;
}

}

void ConnectionFromClient::prepare_card_fields(Web::PageId page_id, Web::HTML::CrossProcessId expected, u64 ticket)
{
    auto page = this->page(page_id);
    if (!ticket || !page.has_value())
        return;
    auto& fields = m_card_fields.ensure(page_id.value());
    if (!fields.is_empty() && fields.first().ticket != ticket)
        fields.clear();
    if (fields.size() >= 16)
        return;
    for (auto const& frame : page->page().hosted_navigables()) {
        auto document = frame->active_document();
        if (!document || document->id() != expected || !document->is_fully_active() || !checkout_visible(*frame))
            continue;
        auto group = checkout_in(*document);
        auto roles = card_roles(group);
        if (roles) {
            fields.append({ ticket, expected, move(group.identity) });
            async_did_prepare_card_fields(page_id, expected, ticket, roles);
        }
        return;
    }
}

void ConnectionFromClient::fill_card_fields(Web::PageId page_id, Web::HTML::CrossProcessId expected, u64 ticket, String values)
{
    auto page = this->page(page_id);
    auto fields = m_card_fields.find(page_id.value());
    if (!page.has_value() || fields == m_card_fields.end())
        return;
    auto& candidates = fields->value;
    auto index = candidates.find_first_index_if([&](CardFields const& candidate) {
        return candidate.ticket == ticket && candidate.document == expected;
    });
    if (!index.has_value())
        return;
    auto candidate = candidates.take(*index);
    auto parsed = JsonValue::from_string(values);
    if (parsed.is_error() || !parsed.value().is_object())
        return;
    for (auto const& frame : page->page().hosted_navigables()) {
        auto document = frame->active_document();
        if (!document || document->id() != expected || !document->is_fully_active() || !checkout_visible(*frame))
            continue;
        auto group = checkout_in(*document);
        if (group.targets.is_empty() || group.identity != candidate.group)
            return;
        Web::HTML::TemporaryExecutionContext context(document->relevant_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
        auto focused = page->page().hosted_focused_navigable();
        auto valid = [&] {
            return document->is_fully_active() && checkout_visible(*frame)
                && page->page().hosted_focused_navigable() == focused
                && fields_for(*group.targets.first().element, 6).identity == candidate.group;
        };
        enter_card(group, parsed.value().as_object(), valid);
        return;
    }
}
