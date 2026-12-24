//! Grant codec for the existing native account-move wire format.
use super::credentials::StoredCodexCredentials;
use crate::accounts::{
    AccountRouteIdentity, AccountRouteMethod, chatgpt_token_identity_key,
    decode_unverified_jwt_payload,
    handoff::{Account, INVALID, UNSUPPORTED, desktop_id},
    normalize_login_email,
};

impl Account {
    pub fn grant(&self) -> Result<StoredCodexCredentials, &'static str> {
        let grant = StoredCodexCredentials::from_secret_json(self.credential.expose())
            .map_err(|_| INVALID)?;
        // A standalone Agent Identity is not an OAuth session. Preserve it
        // when it accompanies Codex OAuth, including on the return trip.
        if (!grant.has_oauth() && !grant.is_siwc_identity_only())
            || grant
                .siwc_registration()
                .is_some_and(|r| r.requires_reauthentication)
        {
            return Err(UNSUPPORTED);
        }
        if grant.local_account_id() != desktop_id(self.id)
            || grant.provider_account_id().is_none()
            || grant.provider_user_id().is_none()
        {
            return Err(INVALID);
        }
        Ok(grant)
    }

    pub(crate) fn route_facts(
        &self,
    ) -> Result<(String, AccountRouteIdentity<impl AccountRouteMethod>), &'static str> {
        let grant = self.grant()?;
        // Editable sign-in notes are not evidence for a cross-client link.
        let login = grant
            .id_token()
            .and_then(decode_unverified_jwt_payload::<serde_json::Value>)
            .and_then(|claims| normalize_login_email(claims.get("email")?.as_str()?));
        Ok((
            identity(&grant).ok_or(INVALID)?,
            grant.route_identity(login),
        ))
    }
}

/// The principal is scoped by issuing client, never by editable notes.
pub fn identity(grant: &StoredCodexCredentials) -> Option<String> {
    match grant.siwc_registration() {
        Some(registration) => Some(registration.identity_key()),
        None => chatgpt_token_identity_key(
            Some(grant.provider_account_id()?),
            Some(grant.provider_user_id()?),
            None,
        )
        .map(|key| grant.oauth_client_kind().scope_identity_key(&key)),
    }
}
