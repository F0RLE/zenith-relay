use super::{ImportedCredentialMaterial, timestamp_from_ms};
use serde::{Serialize, Serializer, ser::SerializeMap};
use zenith_relay_core::accounts::{ImportAuthMode, ParsedImportItem};
use zenith_relay_core::omit_blank;
use zenith_relay_core::providers::chatgpt::{
    AgentIdentityCredential, OAuthClientKind, SiwcRegistration,
};

pub(super) struct PreparedImportItem<'a> {
    pub(super) original: &'a ParsedImportItem,
    pub(super) auth_mode: ImportAuthMode,
    pub(super) resolved: Option<Box<ImportedCredentialMaterial>>,
}

impl Serialize for PreparedImportItem<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let row = PreparedImportRow(self);
        if let Some(url) = self.original.bundle_proxy_url() {
            #[derive(Serialize)]
            struct BoundAccount<'a> {
                format: &'static str,
                version: u8,
                proxies: [&'a str; 1],
                accounts: [PreparedImportRow<'a>; 1],
            }
            return BoundAccount {
                format: "zenith",
                version: 2,
                proxies: [url],
                accounts: [row],
            }
            .serialize(serializer);
        }
        row.serialize(serializer)
    }
}

struct PreparedImportRow<'a>(&'a PreparedImportItem<'a>);

impl Serialize for PreparedImportRow<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let PreparedImportItem {
            original,
            auth_mode,
            resolved,
        } = self.0;
        let resolved = resolved.as_deref();
        let secrets = original.secrets();
        let original_siwc = secrets.siwc_registration();
        let resolved_siwc = resolved.and_then(|material| material.siwc_registration.as_ref());
        let agent = resolved.and_then(|material| material.agent_identity.as_ref());
        let prefer = |replacement, original| omit_blank(replacement).or(original);
        let client_id = prefer(
            resolved.map(|material| import_client_id(material.oauth_client_kind, resolved_siwc)),
            secrets
                .oauth_client_kind()
                .map(|kind| import_client_id(kind, original_siwc)),
        );
        // A resolved credential without an expiry does not inherit the old one.
        let expires_at = resolved
            .map_or(original.expires_at_ms, |material| material.expires_at_ms)
            .and_then(timestamp_from_ms);
        let subscription_expires_at = resolved
            .and_then(|material| material.subscription_active_until_ms)
            .and_then(timestamp_from_ms);
        let mut row = serializer.serialize_map(None)?;
        row.serialize_entry("label", &original.label)?;
        row.serialize_entry("auth_mode", auth_mode.as_str())?;
        for (key, value) in [
            (
                "account_id",
                prefer(
                    resolved.and_then(|material| material.provider_account_id.as_deref()),
                    original.account_id.as_deref(),
                ),
            ),
            (
                "user_id",
                prefer(
                    resolved.and_then(|material| material.provider_user_id.as_deref()),
                    original.chatgpt_user_id.as_deref(),
                ),
            ),
            (
                "organization_id",
                prefer(
                    resolved.and_then(|material| material.organization_id.as_deref()),
                    original.organization_id.as_deref(),
                ),
            ),
            (
                "email",
                prefer(
                    resolved.and_then(|material| material.email.as_deref()),
                    original.email(),
                ),
            ),
            ("phone", original.phone()),
            ("password", original.password()),
            ("2fa", original.totp_secret()),
            ("base_url", original.base_url.as_deref()),
            ("protocol", original.protocol.as_deref()),
            ("expires_at", expires_at.as_deref()),
            (
                "subscription_expires_at",
                subscription_expires_at.as_deref(),
            ),
            (
                "plan_type",
                resolved.and_then(|material| material.plan_type.as_deref()),
            ),
            (
                "access_token",
                prefer(
                    resolved.map(|material| material.access_token.as_str()),
                    secrets.access_token(),
                ),
            ),
            (
                "refresh_token",
                prefer(
                    resolved.and_then(|material| material.refresh_token.as_deref()),
                    secrets.refresh_token(),
                ),
            ),
            (
                "id_token",
                prefer(
                    resolved.and_then(|material| material.id_token.as_deref()),
                    secrets.id_token(),
                ),
            ),
            ("api_key", secrets.api_key()),
            ("client_id", client_id),
            (
                "agent_private_key",
                prefer(
                    agent.map(AgentIdentityCredential::private_key),
                    secrets.agent_private_key(),
                ),
            ),
            (
                "agent_runtime_id",
                prefer(
                    agent.map(AgentIdentityCredential::runtime_id),
                    secrets.agent_runtime_id(),
                ),
            ),
            (
                "task_id",
                prefer(
                    agent.and_then(AgentIdentityCredential::task_id),
                    secrets.agent_task_id(),
                ),
            ),
        ] {
            if let Some(value) = omit_blank(value) {
                row.serialize_entry(key, value)?;
            }
        }
        if let Some(priority) = original.priority {
            row.serialize_entry("priority", &priority)?;
        }
        if original.account_is_fedramp
            || resolved.is_some_and(|material| material.account_is_fedramp)
        {
            row.serialize_entry("chatgpt_account_is_fedramp", &true)?;
        }
        if !original.tags.is_empty() {
            row.serialize_entry("tags", &original.tags)?;
        }
        if let Some(registration) = resolved_siwc.or(original_siwc) {
            row.serialize_entry("siwc", registration)?;
            if let Some(issued_at) = secrets.siwc_issued_at_ms().and_then(timestamp_from_ms) {
                row.serialize_entry("issued_at", &issued_at)?;
            }
        }
        if let Some(headers) = resolved
            .and_then(|material| material.basis_points_headers.as_ref())
            .or_else(|| secrets.basis_points_headers())
        {
            row.serialize_entry("basis_points_headers", headers)?;
        }
        if original.bundle_proxy_url().is_some() {
            // An isolated bundle has only this row's proxy, even after filtering.
            row.serialize_entry("proxyIndex", &0)?;
            if let Some(hint) = &original.bundle_proxy_hint {
                row.serialize_entry("proxyHint", hint)?;
            }
        }
        row.end()
    }
}

fn import_client_id(kind: OAuthClientKind, registration: Option<&SiwcRegistration>) -> &str {
    registration.map_or(kind.client_id(), |registration| {
        registration.client_id.as_str()
    })
}
