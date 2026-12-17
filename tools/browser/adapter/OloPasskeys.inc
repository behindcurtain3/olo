// The Hub has checked the active document, permissions policy and RP ID.
// It keeps the challenge and constructs client data. Passwords gets only
// the request fields it needs and the hash to sign.
static Optional<ByteBuffer> decode_base64url_member(JsonObject const&, StringView);

static Optional<String> passwords_request(AuthenticatorManager::Caller const& caller, String const& rp, Vector<ByteBuffer> const& ids, bool external, JsonObject data)
{
    if (ids.size() > 128 || rp.bytes_as_string_view().length() > 253)
        return {};
    data.set("url"sv, caller.origin.serialize());
    data.set("top"sv, caller.top_level_origin.has_value() ? caller.top_level_origin->serialize() : caller.origin.serialize());
    data.set("rp_id"sv, rp);
    data.set("external"sv, external);
    JsonArray list;
    size_t budget = 12288;
    for (auto const& id : ids) {
        if (id.size() > budget)
            return {};
        budget -= id.size();
        MUST(list.append(MUST(encode_base64url(id, AK::OmitPadding::Yes))));
    }
    data.set("ids"sv, move(list));
    auto payload = data.serialized();
    if (payload.bytes_as_string_view().length() > 24576)
        return {};
    return payload;
}

static bool matches_rp(ReadonlyBytes auth_data, String const& rp, UserVerificationRequirement verification)
{
    auto hash = Crypto::Hash::digest(Crypto::Hash::HashKind::SHA256, rp.bytes());
    if (auth_data.size() < 37 || auth_data.slice(0, 32) != hash.bytes())
        return false;
    auto required = verification == UserVerificationRequirement::Required ? 0x05 : 0x01;
    return (auth_data[32] & required) == required;
}

void AuthenticatorManager::create_with_passwords(Caller caller, MakeCredentialRequest request, UserInterface ui, Function<void(Web::WebAuthentication::MakeCredentialResult)> finish)
{
    using namespace Web::WebAuthentication;
    bool external = can_use_security_keys(ui) && request.authenticator_attachment != AuthenticatorAttachment::Platform;
    if (request.authenticator_attachment == AuthenticatorAttachment::CrossPlatform || !request.public_key_algorithms.contains_slow(-7)) {
        if (external)
            return make_credential_with_security_key(move(caller), move(request), move(ui), move(finish));
        return finish(AuthenticatorError::NotSupported);
    }
    if (request.rp_name.length_in_code_units() > 512 || request.user_name.length_in_code_units() > 512 || request.user_display_name.length_in_code_units() > 512)
        return finish(AuthenticatorError::NotAllowed);
    JsonObject fields;
    fields.set("rp_name"sv, request.rp_name.to_utf8());
    fields.set("user_id"sv, MUST(encode_base64url(request.user_id, AK::OmitPadding::Yes)));
    fields.set("user_name"sv, request.user_name.to_utf8());
    fields.set("display_name"sv, request.user_display_name.to_utf8());
    auto payload = passwords_request(caller, request.rp_id, request.exclude_credential_ids, external, move(fields));
    if (!payload.has_value())
        return finish(AuthenticatorError::NotAllowed);

    auto ask = move(ui.olo_passwords);
    ask(payload.release_value(), [this, external, caller = move(caller), request = move(request), ui = move(ui), finish = move(finish)](String answer) mutable {
        if (caller.cancellation->is_cancelled())
            return;
        if (external && answer == "external"sv)
            return make_credential_with_security_key(move(caller), move(request), move(ui), move(finish));
        if (answer == "exists"sv)
            return finish(AuthenticatorError::InvalidState);
        auto result = JsonValue::from_string(answer);
        if (result.is_error() || !result.value().is_object())
            return finish(AuthenticatorError::NotAllowed);
        auto const& data = result.value().as_object();
        auto id = decode_base64url_member(data, "credential_id"sv);
        auto auth = decode_base64url_member(data, "authenticator_data"sv);
        auto attestation = decode_base64url_member(data, "attestation_object"sv);
        auto key = decode_base64url_member(data, "public_key"sv);
        if (!id.has_value() || id->is_empty() || request.exclude_credential_ids.contains_slow(*id) || !key.has_value() || key->is_empty()
            || !attestation.has_value() || attestation->is_empty() || !auth.has_value() || !matches_rp(*auth, request.rp_id, request.user_verification)
            || !((*auth)[32] & 0x40) || auth->size() < 55 + id->size() || ((*auth)[53] * 256u + (*auth)[54]) != id->size()
            || auth->bytes().slice(55, id->size()) != id->bytes())
            return finish(AuthenticatorError::NotAllowed);
        finish(MakeCredentialResponse {
            .client_data_json = serialize_client_data("webauthn.create"sv, request.challenge, caller, request.same_origin_with_ancestors),
            .credential_id = id.release_value(),
            .attestation_object = attestation.release_value(),
            .authenticator_data = auth.release_value(),
            .public_key = move(key),
            .public_key_algorithm = -7,
            .transports = { "internal"_string },
            .authenticator_attachment = AuthenticatorAttachment::Platform,
            .is_resident_key = true,
        });
    });
}

void AuthenticatorManager::sign_with_passwords(Caller caller, GetAssertionRequest request, UserInterface ui, Function<void(Web::WebAuthentication::GetAssertionResult)> finish)
{
    using namespace Web::WebAuthentication;
    auto client_data = serialize_client_data("webauthn.get"sv, request.challenge, caller, request.same_origin_with_ancestors);
    auto hash = Crypto::Hash::digest(Crypto::Hash::HashKind::SHA256, client_data);
    bool external = can_use_security_keys(ui);
    JsonObject fields;
    fields.set("client_data_hash"sv, MUST(encode_base64url(hash.bytes(), AK::OmitPadding::Yes)));
    fields.set("conditional"sv, request.is_conditional);
    auto payload = passwords_request(caller, request.rp_id, request.allow_credential_ids, external, move(fields));
    if (!payload.has_value())
        return finish(AuthenticatorError::NotAllowed);
    auto ask = move(ui.olo_passwords);
    ask(payload.release_value(), [this, external, client_data = move(client_data), caller = move(caller), request = move(request), ui = move(ui), finish = move(finish)](String answer) mutable {
        if (caller.cancellation->is_cancelled())
            return;
        if (external && answer == "external"sv)
            return get_assertion_with_security_key(move(caller), move(request), move(ui), move(finish));
        auto result = JsonValue::from_string(answer);
        if (result.is_error() || !result.value().is_object())
            return finish(AuthenticatorError::NotAllowed);
        auto const& data = result.value().as_object();
        auto id = decode_base64url_member(data, "credential_id"sv);
        auto auth = decode_base64url_member(data, "authenticator_data"sv);
        auto signature = decode_base64url_member(data, "signature"sv);
        auto user = decode_base64url_member(data, "user_handle"sv);
        if (!id.has_value() || id->is_empty() || (!request.allow_credential_ids.is_empty() && !request.allow_credential_ids.contains_slow(*id))
            || !signature.has_value() || signature->is_empty() || !auth.has_value() || !matches_rp(*auth, request.rp_id, request.user_verification)
            || (user.has_value() && user->size() > 64) || (request.allow_credential_ids.is_empty() && (!user.has_value() || user->is_empty())))
            return finish(AuthenticatorError::NotAllowed);
        finish(GetAssertionResponse {
            .client_data_json = move(client_data),
            .credential_id = id.release_value(),
            .authenticator_data = auth.release_value(),
            .signature = signature.release_value(),
            .user_handle = move(user),
            .authenticator_attachment = AuthenticatorAttachment::Platform,
        });
    });
}
