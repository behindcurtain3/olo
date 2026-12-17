// On Agent Screens the same field that the tree withholds must also
// hide its value in pictures. Change only the browser's own text box.
// The site still gets the original value, type and selection.
namespace {

#include "FieldHints.inc"

static bool masks_fields()
{
    static bool const enabled = getenv("OLO_BROWSER_MASK_FIELDS") != nullptr;
    return enabled;
}

static bool affects_field_mask(Utf16FlyString const& name)
{
    return masks_fields() && name.is_one_of(AttributeNames::name, AttributeNames::id,
        AttributeNames::autocomplete, AttributeNames::placeholder, Web::ARIA::AttributeNames::aria_label);
}

static void update_field_mask(DOM::Element const& control, DOM::Element& box)
{
    if (sensitive_field(control))
        MUST(box.style()->set_property(CSS::PropertyID::WebkitTextSecurity, u"disc"sv, u"important"sv));
    else if (box.inline_style())
        (void)MUST(box.style()->remove_property(CSS::PropertyID::WebkitTextSecurity));
}

}
