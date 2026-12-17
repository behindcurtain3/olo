// Names in the card details supplied by Passwords. A frame receives
// only the values for its own visible controls.
static constexpr Array<StringView, 9> payment_roles {
    "number"sv, "csc"sv, "expiry"sv, "month"sv, "year"sv, "name"sv, "given"sv, "family"sv, "brand"sv
};

static constexpr u32 payment_bit(StringView role)
{
    for (size_t index = 0; index < payment_roles.size(); ++index) {
        if (payment_roles[index] == role)
            return 1u << index;
    }
    return 0;
}
