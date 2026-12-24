use crate::accounts::decode_unverified_jwt_payload;
use crate::{omit_blank, providers::chatgpt::parse_subscription_timestamp_ms};
use serde::Deserialize;
use serde_json::Value;
use std::fmt;

#[derive(Clone, Default, Eq, PartialEq)]
pub struct OAuthIdentityClaims {
    pub(super) email: Option<String>,
    pub(super) plan_type: Option<String>,
    pub(super) subscription_active_until_ms: Option<u64>,
    pub(super) user_id: Option<String>,
    pub(super) account_id: Option<String>,
    pub(super) account_is_fedramp: bool,
    pub(super) expires_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct JwtClaims<Auth> {
    email: Option<String>,
    exp: Option<u64>,
    #[serde(rename = "https://api.openai.com/profile")]
    profile: Option<ProfileClaims>,
    #[serde(rename = "https://api.openai.com/auth")]
    auth: Option<Auth>,
}

#[derive(Deserialize)]
struct ProfileClaims {
    email: Option<String>,
}

#[derive(Default, Deserialize)]
struct AuthClaims {
    chatgpt_plan_type: Option<String>,
    chatgpt_subscription_active_until: Option<Value>,
    chatgpt_user_id: Option<String>,
    user_id: Option<String>,
    chatgpt_account_id: Option<String>,
    #[serde(default)]
    chatgpt_account_is_fedramp: bool,
}

fn workspace_user(primary: Option<String>, alternate: Option<String>) -> Option<String> {
    omit_blank(primary).or_else(|| omit_blank(alternate))
}

/// Compare only explicit cross-client fields. A pairwise `sub` never names
/// the workspace owner. Imported hints can veto a link, not authorize one.
pub(super) fn route_claims(jwt: &str) -> Option<crate::accounts::RouteHints> {
    // Unrelated plan metadata must not invalidate the identity fields.
    #[derive(Default, Deserialize)]
    struct RouteAuth {
        chatgpt_account_id: Option<String>,
        chatgpt_user_id: Option<String>,
        user_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct RouteClaims {
        iss: Option<String>,
        email_verified: Option<Value>,
        #[serde(default, rename = "https://api.openai.com/auth")]
        auth: RouteAuth,
    }
    let claims: RouteClaims = decode_unverified_jwt_payload(jwt)?;
    let issuer = claims.iss.as_deref();
    Some(crate::accounts::RouteHints {
        has_issuer: issuer.is_some(),
        email_verified: claims.email_verified == Some(Value::Bool(true)),
        workspace: omit_blank(claims.auth.chatgpt_account_id),
        subject: workspace_user(claims.auth.chatgpt_user_id, claims.auth.user_id),
        conflict: issuer.is_some_and(|v| v != super::oauth::CODEX_OAUTH_ISSUER),
    })
}

#[derive(Deserialize)]
struct ImportAuthClaims {
    account_id: Option<String>,
    #[serde(flatten)]
    primary: AuthClaims,
}

impl<Auth> JwtClaims<Auth> {
    fn expires_at_ms(&self) -> Option<u64> {
        self.exp.map(|seconds| seconds.saturating_mul(1_000))
    }

    fn into_identity(self, select_auth: impl FnOnce(Auth) -> AuthClaims) -> OAuthIdentityClaims {
        let expires_at_ms = self.expires_at_ms();
        let auth = self.auth.map(select_auth).unwrap_or_default();
        OAuthIdentityClaims {
            email: omit_blank(self.email)
                .or_else(|| self.profile.and_then(|profile| profile.email)),
            plan_type: omit_blank(auth.chatgpt_plan_type),
            subscription_active_until_ms: auth
                .chatgpt_subscription_active_until
                .as_ref()
                .and_then(parse_subscription_timestamp_ms),
            user_id: workspace_user(auth.chatgpt_user_id, auth.user_id),
            account_id: omit_blank(auth.chatgpt_account_id),
            account_is_fedramp: auth.chatgpt_account_is_fedramp,
            expires_at_ms,
        }
    }
}

pub(super) fn oauth_identity(jwt: &str) -> Option<OAuthIdentityClaims> {
    let claims: JwtClaims<AuthClaims> = decode_unverified_jwt_payload(jwt)?;
    Some(claims.into_identity(std::convert::identity))
}

pub(super) fn oauth_expiration_ms(jwt: &str) -> Option<u64> {
    let claims: JwtClaims<AuthClaims> = decode_unverified_jwt_payload(jwt)?;
    claims.expires_at_ms()
}

/// Unverified hints for import. The host reconciles workspace IDs with account-check evidence.
#[derive(Default)]
pub struct ImportedIdentity {
    pub email: Option<String>,
    pub plan_type: Option<String>,
    pub subscription_active_until_ms: Option<u64>,
    pub provider_user_id: Option<String>,
    pub account_id_hints: Vec<String>,
    pub account_is_fedramp: bool,
    pub access_expires_at_ms: Option<u64>,
}

impl ImportedIdentity {
    pub fn provider_account_id(&self) -> Option<&str> {
        self.account_id_hints.first().map(String::as_str)
    }
}

pub fn imported_identity(id_token: Option<&str>, access_token: Option<&str>) -> ImportedIdentity {
    let decode = decode_unverified_jwt_payload::<JwtClaims<ImportAuthClaims>>;
    let id = id_token.and_then(decode);
    let access = access_token.and_then(decode);
    let id_auth = id.as_ref().and_then(|claims| claims.auth.as_ref());
    let access_auth = access.as_ref().and_then(|claims| claims.auth.as_ref());
    let mut account_id_hints = Vec::new();
    for auth in [access_auth, id_auth].into_iter().flatten() {
        for hint in [&auth.primary.chatgpt_account_id, &auth.account_id]
            .into_iter()
            .filter_map(|hint| omit_blank(hint.as_deref()))
        {
            if !account_id_hints
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(hint))
            {
                account_id_hints.push(hint.to_owned());
            }
        }
    }
    let account_is_fedramp = id_auth
        .or(access_auth)
        .is_some_and(|auth| auth.primary.chatgpt_account_is_fedramp);
    let project = |claims: JwtClaims<ImportAuthClaims>| claims.into_identity(|auth| auth.primary);
    let id = id.map(project).unwrap_or_default();
    let access = access.map(project).unwrap_or_default();
    ImportedIdentity {
        email: omit_blank(id.email).or_else(|| omit_blank(access.email)),
        plan_type: id.plan_type.or(access.plan_type),
        subscription_active_until_ms: id
            .subscription_active_until_ms
            .or(access.subscription_active_until_ms),
        provider_user_id: id.user_id.or(access.user_id),
        account_id_hints,
        account_is_fedramp,
        access_expires_at_ms: access.expires_at_ms,
    }
}

impl OAuthIdentityClaims {
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }

    pub fn plan_type(&self) -> Option<&str> {
        self.plan_type.as_deref()
    }

    pub fn subscription_active_until_ms(&self) -> Option<u64> {
        self.subscription_active_until_ms
    }

    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }

    pub fn account_id(&self) -> Option<&str> {
        self.account_id.as_deref()
    }

    pub fn account_is_fedramp(&self) -> bool {
        self.account_is_fedramp
    }
}

impl fmt::Debug for OAuthIdentityClaims {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthIdentityClaims")
            .field("email", &self.email.as_ref().map(|_| "[redacted]"))
            .field("plan_type", &self.plan_type)
            .field(
                "subscription_active_until_ms",
                &self.subscription_active_until_ms,
            )
            .field("user_id", &self.user_id.as_ref().map(|_| "[redacted]"))
            .field(
                "account_id",
                &self.account_id.as_ref().map(|_| "[redacted]"),
            )
            .field("account_is_fedramp", &self.account_is_fedramp)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;

    fn token(claims: Value) -> String {
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("header.{payload}.signature")
    }

    #[test]
    fn only_an_explicit_verified_email_can_support_a_targeted_card_link() {
        for verified in [json!(true), json!(false), json!("true"), Value::Null] {
            let jwt = token(json!({"email_verified": verified}));
            assert_eq!(
                route_claims(&jwt).unwrap().email_verified,
                verified == Value::Bool(true)
            );
        }
        assert!(!route_claims(&token(json!({}))).unwrap().email_verified);
    }

    #[test]
    fn route_uses_the_oauth_user_alias_but_never_the_pairwise_subject() {
        let read = |auth: Value| {
            let jwt = token(json!({
                "iss": "https://auth.openai.com",
                "sub": "pairwise",
                "https://api.openai.com/auth": auth
            }));
            let hints = route_claims(&jwt).unwrap();
            assert!(hints.has_issuer && !hints.conflict);
            hints
        };
        let hints = read(json!({
            "chatgpt_account_id": "workspace", "user_id": "user", "chatgpt_plan_type": false
        }));
        assert_eq!(hints.workspace.as_deref(), Some("workspace"));
        assert_eq!(hints.subject.as_deref(), Some("user"));
        let primary = read(json!({"chatgpt_user_id": "primary", "user_id": "other"}));
        assert_eq!(primary.subject.as_deref(), Some("primary"));
        assert!(
            read(json!({"chatgpt_account_id": "workspace"}))
                .subject
                .is_none()
        );
    }

    #[test]
    fn imported_profile_prefers_id_metadata_but_keeps_access_workspace_and_expiry() {
        let id = token(json!({
            "https://api.openai.com/profile": { "email": " " },
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "workspace",
                "account_id": "previous-workspace",
                "chatgpt_plan_type": "plus",
                "chatgpt_subscription_active_until": 1_767_225_600,
                "chatgpt_user_id": " ",
                "user_id": "id-user"
            },
            "exp": 2
        }));
        let access = token(json!({
            "email": "synthetic@example.test",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "Workspace",
                "account_id": "WORKSPACE",
                "chatgpt_plan_type": "pro",
                "chatgpt_user_id": "access-user",
                "chatgpt_account_is_fedramp": true
            },
            "exp": 3
        }));
        let identity = imported_identity(Some(&id), Some(&access));
        assert_eq!(
            identity.account_id_hints,
            ["Workspace", "previous-workspace"]
        );
        assert_eq!(identity.provider_account_id(), Some("Workspace"));
        assert_eq!(identity.email.as_deref(), Some("synthetic@example.test"));
        assert_eq!(identity.plan_type.as_deref(), Some("plus"));
        assert_eq!(identity.provider_user_id.as_deref(), Some("id-user"));
        assert_eq!(
            identity.subscription_active_until_ms,
            Some(1_767_225_600_000)
        );
        assert_eq!(identity.access_expires_at_ms, Some(3_000));
        assert!(!identity.account_is_fedramp);
        assert!(imported_identity(None, Some(&access)).account_is_fedramp);
    }

    #[test]
    fn legacy_workspace_alias_is_only_an_import_hint() {
        let legacy = token(json!({
            "https://api.openai.com/auth": { "account_id": "legacy-workspace" }
        }));
        assert_eq!(oauth_identity(&legacy).unwrap().account_id(), None);
        assert_eq!(
            imported_identity(None, Some(&legacy)).provider_account_id(),
            Some("legacy-workspace")
        );

        let malformed = token(json!({
            "exp": 3,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "workspace",
                "account_id": 42
            }
        }));
        assert_eq!(
            oauth_identity(&malformed).unwrap().account_id(),
            Some("workspace")
        );
        assert_eq!(oauth_expiration_ms(&malformed), Some(3_000));
        assert!(
            imported_identity(None, Some(&malformed))
                .account_id_hints
                .is_empty()
        );
    }
}
