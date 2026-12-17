static bool choose_payment_option(Web::HTML::HTMLSelectElement& select, StringView name, String const& value)
{
    using namespace Web;
    using namespace Web::HTML;
    static constexpr Array<StringView, 12> months {
        "jan"sv, "feb"sv, "mar"sv, "apr"sv, "may"sv, "jun"sv, "jul"sv, "aug"sv, "sep"sv, "oct"sv, "nov"sv, "dec"sv
    };
    auto wanted = value.bytes_as_string_view();
    auto matches = [&](StringView item) {
        if (item.equals_ignoring_ascii_case(wanted))
            return true;
        if (name == "year"sv && wanted.length() == 4)
            return item == wanted.substring_view(2);
        if (name != "month"sv)
            return false;
        auto month = wanted.to_number<unsigned>().value_or(0);
        if (!month || month > months.size())
            return false;
        return item.to_number<unsigned>() == month || item.starts_with(months[month - 1], CaseSensitivity::CaseInsensitive);
    };
    Optional<String> match;
    for (auto const& option : select.list_of_options()) {
        if (option_is_disabled(*option))
            continue;
        auto title = Infra::strip_and_collapse_whitespace(option_label(*option)).to_utf8();
        if (!matches(title) && !matches(option_value(*option).to_utf8()))
            continue;
        if (match.has_value())
            return false;
        match = move(title);
    }
    return match.has_value() && select.choose_accessible_option(*match);
}

static String payment_value(JsonObject const& card, StringView name, LoginInput const& field)
{
    auto year = card.get_string("year"sv).value_or(String {});
    auto short_year = year.bytes_as_string_view();
    if (short_year.length() == 4)
        short_year = short_year.substring_view(2);
    if (name == "expiry"sv) {
        auto month = card.get_string("month"sv).value_or(String {});
        if (month.is_empty() || year.is_empty())
            return {};
        if (field.type_state() == LoginInput::TypeAttributeState::Month)
            return MUST(String::formatted("{}-{}", year, month));
        auto limit = field.max_length();
        auto placeholder = field.get_attribute_value(Web::HTML::AttributeNames::placeholder).to_utf8().to_ascii_lowercase();
        auto pattern = placeholder.bytes_as_string_view();
        bool digits = limit == 4 || limit == 6 || field.type_state() == LoginInput::TypeAttributeState::Number;
        bool four = limit == 6 || (pattern.contains("yyyy"sv) && (limit < 0 || limit >= 7));
        auto separator = digits ? ""sv : "/"sv;
        if (!digits && pattern.contains(" / "sv) && (limit < 0 || limit >= (four ? 9 : 7)))
            separator = " / "sv;
        else if (!digits && pattern.contains("mm-"sv))
            separator = "-"sv;
        return MUST(String::formatted("{}{}{}", month, separator, four ? year.bytes_as_string_view() : short_year));
    }
    if (name == "year"sv && field.max_length() == 2)
        return MUST(String::from_utf8(short_year));
    return card.get_string(name).value_or(String {});
}
