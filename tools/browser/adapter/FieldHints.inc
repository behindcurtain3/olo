// Keep classification shared with the input method, accessibility and
// the masked controls on Agent Screens. Never use the typed value as a hint.
struct FieldHints {
    String name;
    String id;
    String autocomplete;
    String label;

    bool password() const
    {
        return autocomplete.contains("password"sv) || label.contains("password"sv) || label.contains("passcode"sv);
    }

    bool payment() const
    {
        return autocomplete.contains("cc-"sv) || label.contains("cvv"sv) || label.contains("cvc"sv)
            || label.contains("card"sv) || label.contains("payment"sv) || label.contains("security code"sv)
            || label.contains("csc"sv) || label.contains("cc-number"sv) || label.contains("verification value"sv);
    }

    bool code() const
    {
        return autocomplete.contains("one-time-code"sv) || label.contains("totp"sv) || label.contains("otp"sv)
            || label.contains("authenticator"sv) || label.contains("verification code"sv) || label.contains("verification-code"sv)
            || label.contains("verificationcode"sv) || label.contains("2fa"sv) || label.contains("mfa"sv)
            || label.contains("sms code"sv) || label.contains("email code"sv) || label.contains("login code"sv);
    }
};

static Optional<FieldHints> field_hints(Web::DOM::Element const& input)
{
    using namespace Web::HTML;
    // A partial hint could hide an autocomplete purpose at the end of
    // a long section name. Keep the value private if we cannot tell.
    auto read = [&](Utf16FlyString const& name) -> Optional<String> {
        auto text = input.attribute(name);
        if (!text.has_value())
            return String {};
        if (text->length_in_code_units() > 120 || !text->utf16_view().validate())
            return {};
        return text->to_utf8();
    };
    auto name = read(AttributeNames::name);
    auto id = read(AttributeNames::id);
    auto autocomplete = read(AttributeNames::autocomplete);
    auto aria = read(Web::ARIA::AttributeNames::aria_label);
    auto placeholder = read(AttributeNames::placeholder);
    if (!name.has_value() || !id.has_value() || !autocomplete.has_value() || !aria.has_value() || !placeholder.has_value())
        return {};
    auto label = MUST(String::formatted("{} {} {} {}", *name, *id, *aria, *placeholder)).to_ascii_lowercase();
    return FieldHints { name.release_value(), id.release_value(), autocomplete->to_ascii_lowercase(), move(label) };
}

// Ordinary fields for names, dates and addresses do not belong to a card.
// Prefer an explicit autocomplete token even when the label suggests another use.
static StringView payment_field(FieldHints const& hints)
{
    for (auto part : hints.autocomplete.bytes_as_string_view().split_view(' ')) {
        if (part == "cc-number"sv)
            return "number"sv;
        if (part == "cc-name"sv)
            return "name"sv;
        if (part == "cc-given-name"sv)
            return "given"sv;
        if (part == "cc-family-name"sv)
            return "family"sv;
        if (part == "cc-exp"sv)
            return "expiry"sv;
        if (part == "cc-exp-month"sv)
            return "month"sv;
        if (part == "cc-exp-year"sv)
            return "year"sv;
        if (part == "cc-csc"sv)
            return "csc"sv;
        if (part == "cc-type"sv)
            return "brand"sv;
        if (!part.starts_with("section-"sv) && !part.is_one_of("billing"sv, "shipping"sv, "off"sv, "on"sv))
            return {};
    }
    auto label = hints.label.bytes_as_string_view();
    if (label.contains("cvv"sv) || label.contains("cvc"sv) || label.contains("csc"sv)
        || label.contains("card security"sv) || label.contains("card verification"sv))
        return "csc"sv;
    if (label.contains("cardholder"sv) || label.contains("card holder"sv) || label.contains("name on card"sv)
        || label.contains("nameoncard"sv) || label.contains("cc-name"sv))
        return "name"sv;
    if (label.contains("expir"sv) || label.contains("cc-exp"sv) || label.contains("expmonth"sv) || label.contains("expyear"sv)
        || label.contains("exp_"sv) || label.contains("exp-"sv) || label.contains("mm/yy"sv)) {
        if (label.contains("month"sv))
            return "month"sv;
        if (label.contains("year"sv))
            return "year"sv;
        return "expiry"sv;
    }
    if (label.contains("cardnumber"sv) || label.contains("card number"sv) || label.contains("card-number"sv)
        || label.contains("card_number"sv) || label.contains("cc-number"sv) || label.contains("ccnum"sv))
        return "number"sv;
    return {};
}

static bool sensitive_field(Web::DOM::Element const& element)
{
    auto hints = field_hints(element);
    return !hints.has_value() || hints->payment() || !payment_field(*hints).is_empty() || hints->code() || hints->password();
}
