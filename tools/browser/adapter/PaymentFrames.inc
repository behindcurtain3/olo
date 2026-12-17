#include "PaymentRoles.inc"

// A checkout can put each part of a card in a separate frame. Remember
// only the documents present at focus time. Each renderer describes its
// controls without sending their values.
void View::prepare_card_fields(LoginField& field)
{
    traversable().for_each_in_inclusive_subtree([&](WebView::CanonicalNavigable& frame) {
        auto& document = frame.active_document();
        auto page = document.host();
        if (document.id() != field.document && page && page->can_fill_card(frame)) {
            if (field.card_frames.size() == 16) {
                field.card_frames.clear();
                return IterationDecision::Break;
            }
            field.card_frames.append({ page->id().value(), document.id() });
            page->async_prepare_card_fields(document.id(), field.ticket);
        }
        return IterationDecision::Continue;
    });
}

static u32 related_roles(u32 roles)
{
    auto expiry = payment_bit("expiry"sv);
    auto split_expiry = payment_bit("month"sv) | payment_bit("year"sv);
    auto name = payment_bit("name"sv);
    auto split_name = payment_bit("given"sv) | payment_bit("family"sv);
    if (roles & expiry)
        roles |= split_expiry;
    if (roles & split_expiry)
        roles |= expiry;
    if (roles & name)
        roles |= split_name;
    if (roles & split_name)
        roles |= name;
    return roles;
}

static String card_values(JsonObject const& values, u32 roles)
{
    if (roles & payment_bit("expiry"sv))
        roles |= payment_bit("month"sv) | payment_bit("year"sv);
    JsonObject subset;
    for (auto role : payment_roles) {
        if (roles & payment_bit(role)) {
            if (auto part = values.get_string(role); part.has_value() && !part->is_empty())
                subset.set(role, part.release_value());
        }
    }
    return subset.is_empty() ? String {} : subset.serialized();
}

// The first frame must still confirm the original focus and form after
// input handlers run. Browser releases the remaining fields only then.
void View::fill_card_frames(u64 ticket, String const& value)
{
    if (!m_confirmed_card.has_value() || m_confirmed_card->ticket != ticket)
        return;
    auto field = m_confirmed_card.release_value();
    auto focus = traversable().focused_navigable_host();
    if (!focus || focus->id().value() != field.page || field.top_document != traversable().active_document().id()
        || focus->login_origin(field.document, true) != field.origin)
        return;
    auto parsed = JsonValue::from_string(value);
    if (parsed.is_error() || !parsed.value().is_object())
        return;

    traversable().for_each_in_inclusive_subtree([&](WebView::CanonicalNavigable& frame) {
        auto& document = frame.active_document();
        auto page = document.host();
        if (!page || !page->can_fill_card(frame))
            return IterationDecision::Continue;
        for (auto const& peer : field.card_frames) {
            if (!peer.roles || peer.document != document.id() || peer.page != page->id().value())
                continue;
            // Two matching forms are ambiguous. Do not give a second
            // card number, or its code, to another checkout on the page.
            auto claimed = related_roles(field.card_roles);
            for (auto const& other : field.card_frames) {
                if (other.document != peer.document)
                    claimed |= related_roles(other.roles);
            }
            if (peer.roles & claimed)
                continue;
            auto subset = card_values(parsed.value().as_object(), peer.roles);
            if (!subset.is_empty())
                page->async_fill_card_fields(document.id(), ticket, move(subset));
        }
        return IterationDecision::Continue;
    });
}
