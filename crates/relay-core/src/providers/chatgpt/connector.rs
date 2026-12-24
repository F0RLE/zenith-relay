//! Provider sign-in and renewal, independent of Desktop windows and storage.

pub mod authority;
mod claims;
pub mod credentials;
pub(crate) mod handoff;
pub mod import;
pub mod monitoring;
pub mod oauth;
pub mod oauth_flow;
pub mod observations;
pub mod reset_credits;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;

use super::OAuthClientKind;
use crate::providers::connectors::{
    AccountAction, AccountConnector, AccountConnectorDescriptor, AccountHost, AccountMethod,
    AccountModelRoute, AccountProviderFamily, AccountSignInFlow, ConnectorRegistry, Target,
    account_sign_in,
};

const ACCOUNTS: [(OAuthClientKind, Target); 3] = [
    (
        OAuthClientKind::Codex,
        Target::Account(|p| p.codex.unwrap_or(true)),
    ),
    (
        OAuthClientKind::Siwc,
        Target::Account(|p| p.siwc.unwrap_or(true)),
    ),
    (
        OAuthClientKind::ExcelBps,
        Target::Account(|p| p.excel_bps.unwrap_or(true)),
    ),
];

pub(in crate::providers) fn register(registry: &mut ConnectorRegistry) {
    for (client, target) in ACCOUNTS {
        registry.register(
            client,
            target,
            crate::providers::connectors::AuthCapabilities::account(
                crate::accounts::linked_quota::shares_quota(client),
            ),
        );
    }
}

impl crate::accounts::AccountRouteMethod for OAuthClientKind {
    fn issuer(self) -> &'static str {
        oauth::CODEX_OAUTH_ISSUER
    }

    fn pairwise(self) -> bool {
        self == Self::Siwc
    }

    fn inherits_membership(self) -> bool {
        self != Self::Codex
    }
}

impl From<OAuthClientKind> for crate::accounts::linked_quota::QuotaReader {
    fn from(client: OAuthClientKind) -> Self {
        match client {
            OAuthClientKind::Siwc => Self::LinkedOnly,
            OAuthClientKind::Codex => Self::SharedEstimate,
            OAuthClientKind::ExcelBps => Self::SharedLimit,
        }
    }
}

impl AccountConnectorDescriptor {
    pub fn for_openai_client(client: OAuthClientKind) -> Self {
        client.descriptor()
    }

    /// The registry, not the serialized compatibility hint, chooses the issuer.
    pub fn chatgpt_client(&self) -> Option<OAuthClientKind> {
        ACCOUNTS
            .into_iter()
            .map(|(client, _)| client)
            .find(|client| client.connector_id() == self.id && client.descriptor() == *self)
    }
}

pub fn sign_in_method(
    id: &str,
    flow: Option<AccountSignInFlow>,
) -> Option<(OAuthClientKind, AccountSignInFlow)> {
    let (descriptor, flow) = account_sign_in(id, flow)?;
    Some((descriptor.chatgpt_client()?, flow))
}

impl From<OAuthClientKind> for AccountMethod {
    fn from(client: OAuthClientKind) -> Self {
        Self::registered(client)
    }
}

impl AccountConnector for OAuthClientKind {
    type Grant = credentials::StoredCodexCredentials;

    fn connector_id(self) -> &'static str {
        match self {
            Self::Codex => "openai.codex",
            Self::Siwc => "openai.siwc",
            Self::ExcelBps => "openai.excel_bps",
        }
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: AccountProviderFamily::Openai,
            oauth_client_kind: self
                .connector_id()
                .strip_prefix("openai.")
                .map(str::to_owned),
            sign_in_flow: match self {
                Self::Codex | Self::ExcelBps => AccountSignInFlow::AuthorizationCodePkce,
                Self::Siwc => AccountSignInFlow::DynamicClientPkce,
            },
            alternate_flows: if self == Self::Codex {
                vec![AccountSignInFlow::DeviceAuthorization]
            } else {
                Vec::new()
            },
        }
    }

    fn owns_grant(self, binding: &str, grant: &Self::Grant) -> bool {
        grant.oauth_client_kind() == self && grant.local_account_id() == binding
    }

    fn permits_pool(self, grant: &Self::Grant) -> bool {
        grant.has_oauth() && credentials::validate_pool_account(grant, true).is_ok()
    }

    fn check_action(
        self,
        host: AccountHost,
        grant: &Self::Grant,
        action: AccountAction,
    ) -> Result<(), &'static str> {
        credentials::require_plan_permission(grant)?;
        let native = self == Self::Codex && host == AccountHost::Desktop;
        let oauth = grant.has_oauth();
        let agent = native && grant.is_agent_identity();
        if !oauth && !agent {
            return Err("account authorization is unavailable");
        }
        let allowed = match action {
            AccountAction::Prepare | AccountAction::ReadModels => true,
            AccountAction::Renew => oauth && grant.refresh_token().is_some(),
            AccountAction::ReadQuota => crate::accounts::linked_quota::supports_native_quota(self),
            AccountAction::ReadSubscription => {
                oauth && crate::accounts::linked_quota::supports_native_quota(self)
            }
            AccountAction::NativeProfile => native && oauth,
            AccountAction::PrepareGatewayBinding => {
                native && oauth && grant.refresh_token().is_some()
            }
            AccountAction::GatewayBinding => {
                native && oauth && grant.refresh_token().is_some() && grant.id_token().is_some()
            }
            AccountAction::Pool => agent || self.permits_pool(grant),
        };
        allowed.then_some(()).ok_or("unsupported account action")
    }

    fn quota_reader(self) -> crate::accounts::linked_quota::QuotaReader {
        self.into()
    }

    fn method_aliases(self) -> &'static [&'static str] {
        match self {
            Self::ExcelBps => &["excel"],
            _ => &[],
        }
    }

    fn model_route(self) -> Option<AccountModelRoute> {
        use super::AccountTransport;
        let transport = self.transport();
        Some(AccountModelRoute {
            upstream: crate::WireApi::Responses,
            service_tiers: match transport {
                AccountTransport::ExcelBasisPoints => Some(&[crate::DefaultServiceTier::Standard]),
                AccountTransport::NativeResponses | AccountTransport::Siwc => None,
            },
            native_context: transport == AccountTransport::NativeResponses,
        })
    }
}

const MAX_OAUTH_TOKEN_BYTES: usize = 64 * 1024;

fn valid_secret_text(text: &str, max_bytes: usize) -> bool {
    !text.is_empty() && text.len() <= max_bytes && !text.bytes().any(|byte| byte.is_ascii_control())
}

fn random_urlsafe(bytes: usize) -> String {
    let mut random_bytes = vec![0; bytes];
    rand::rng().fill_bytes(&mut random_bytes);
    URL_SAFE_NO_PAD.encode(random_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlsafe_tokens_are_unpadded_and_keep_the_requested_entropy() {
        let token = random_urlsafe(32);
        assert!(!token.contains('='));
        assert_eq!(URL_SAFE_NO_PAD.decode(token).unwrap().len(), 32);
    }
}
