use super::agent_identity::AgentIdentityCredential;
use super::{AccountDeviceIdentity, BasisPointsCapturedHeaders, OAuthClientKind};
use crate::accounts::{TokenAuthority, TokenPersistenceAdapter, TokenRefreshAdapter};
use crate::quota::QuotaSnapshot;
use crate::{CandidateHealth, CandidateQuota, ProxyConfig, RuntimeCandidatePolicy};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Runtime transport is selected by the issuing adapter, never by a request
/// field or the model name. Login flows can share a transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AccountTransport {
    NativeResponses,
    Siwc,
    ExcelBasisPoints,
}

impl AccountTransport {
    pub(crate) const fn cohort_key(self) -> &'static str {
        match self {
            Self::NativeResponses => "native_responses",
            Self::Siwc => "siwc",
            Self::ExcelBasisPoints => "excel_basis_points",
        }
    }
}

impl OAuthClientKind {
    pub(crate) const fn transport(self) -> AccountTransport {
        match self {
            Self::Codex => AccountTransport::NativeResponses,
            Self::Siwc => AccountTransport::Siwc,
            Self::ExcelBps => AccountTransport::ExcelBasisPoints,
        }
    }
}

/// Runtime configuration for a ChatGPT/Codex account.
///
/// The pool and scheduler only consume the normalized candidate fields. The
/// ChatGPT account id and Responses endpoint stay inside this provider adapter
/// so another provider can supply a different runtime shape later.
#[derive(Clone)]
pub struct RuntimeChatGptAccount {
    pub oauth_client_kind: OAuthClientKind,
    pub id: String,
    pub source_id: String,
    pub chatgpt_account_id: String,
    pub chatgpt_user_id: Option<String>,
    pub device_identity: AccountDeviceIdentity,
    pub responses_url: String,
    pub basis_points_headers: Option<BasisPointsCapturedHeaders>,
    pub models: Vec<String>,
    pub policy: RuntimeCandidatePolicy,
    pub health: CandidateHealth,
    pub quota: CandidateQuota,
    pub quota_snapshot: QuotaSnapshot,
    pub subscription_plan_type: Option<String>,
    pub last_used_at_ms: Option<u64>,
    pub proxy: Option<ProxyConfig>,
    pub proxy_timezone: Option<crate::request_timezone::ProxyTimezone>,
}

impl RuntimeChatGptAccount {
    pub(crate) fn execution_endpoint(&self, has_agent_identity: bool) -> crate::Result<&str> {
        let transport = self.oauth_client_kind.transport();
        if has_agent_identity && transport != AccountTransport::NativeResponses {
            return Err(crate::Error::Validation(
                "Only Codex can use a ChatGPT Agent Identity".into(),
            ));
        }
        Ok(match transport {
            AccountTransport::Siwc => "https://api.openai.com/v1/responses",
            AccountTransport::NativeResponses | AccountTransport::ExcelBasisPoints => {
                &self.responses_url
            }
        })
    }
}

impl fmt::Debug for RuntimeChatGptAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeChatGptAccount")
            .field("oauth_client_kind", &self.oauth_client_kind)
            .field("id", &self.id)
            .field("source_id", &self.source_id)
            .field("chatgpt_account_id", &"[redacted]")
            .field(
                "chatgpt_user_id",
                &self.chatgpt_user_id.as_ref().map(|_| "[redacted]"),
            )
            .field("device_identity", &self.device_identity)
            .field(
                "responses_url",
                &crate::sources::redact_url(&self.responses_url),
            )
            .field(
                "basis_points_headers",
                &self.basis_points_headers.as_ref().map(|_| "[redacted]"),
            )
            .field("models", &self.models)
            .field("policy", &self.policy)
            .field("health", &self.health)
            .field("quota", &self.quota)
            .field("quota_updated_at_ms", &self.quota_snapshot.updated_at_ms)
            .field(
                "quota_reset_at_ms",
                &self.quota_snapshot.limiting_reset_at_ms(),
            )
            .field("subscription_plan_type", &self.subscription_plan_type)
            .field("last_used_at_ms", &self.last_used_at_ms)
            .field("proxy_configured", &self.proxy.is_some())
            .field("proxy_timezone", &self.proxy_timezone)
            .finish()
    }
}

pub struct RuntimeChatGptAuth {
    pub token_authority: Arc<TokenAuthority>,
    pub refresh_adapter: Arc<dyn TokenRefreshAdapter>,
    pub persistence_adapter: Arc<dyn TokenPersistenceAdapter>,
    pub refresh_skew_ms: u64,
    pub agent_identities: HashMap<String, AgentIdentityCredential>,
}
