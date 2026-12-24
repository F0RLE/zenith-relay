//! The public catalog describes sign-in. Only a registered adapter can
//! validate a grant for the pool; descriptors carry no authority.
use super::access::{AuthSwitches, Readiness};
use crate::accounts::linked_quota::QuotaReader;
use serde::{Deserialize, Serialize};
use std::{any::TypeId, sync::LazyLock};

mod attempt;
mod enrollment;
#[cfg(test)]
pub(super) mod inventory_tests;
pub use attempt::{
    AuthAttempt, AuthCapabilities, AuthDecision, AuthPurpose, AuthState, AuthTarget,
};
pub use enrollment::{GrantClaim, LoginCandidates, PoolClaims};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountHost {
    Desktop,
    Hosted,
}

/// Use of an existing grant. Inventory, removal and restore do not use a
/// grant. Sign-in has no grant yet and uses the registered method switch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountAction {
    Prepare,
    Renew,
    ReadModels,
    ReadQuota,
    ReadSubscription,
    NativeProfile,
    /// May renew an incomplete native login, never sufficient for attachment.
    PrepareGatewayBinding,
    GatewayBinding,
    Pool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountProviderFamily {
    Openai,
    Anthropic,
    Google,
    Moonshot,
    Minimax,
    Openrouter,
    Huggingface,
    Xai,
    Meta,
    Cognition,
    Github,
}

/// Ephemeral comparison key for provider-confirmed identities. Never use a
/// display email, a device registration ID or a credential as a principal.
/// Not serializable: it is neither a public reference nor a storage key.
#[derive(Eq, PartialEq)]
pub struct AccountPrincipal {
    issuer: &'static str,
    workspace: String,
    subject: String,
}

/// Compares issuer-confirmed resources across source slots. Unlike a slot
/// binding this is stable across reauthorization, and conveys no access.
/// Persist only in a sealed grant or as an installation-keyed vault tag.
#[derive(PartialEq, Eq, Hash)]
pub struct GrantCapacity([u8; 32]);

impl GrantCapacity {
    pub(super) fn derive(issuer: &'static str, fields: &[&str]) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"relay:source-capacity:v1\0");
        for value in std::iter::once(issuer).chain(fields.iter().copied()) {
            hash.update((value.len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
        Self(hash.finalize().into())
    }

    pub(super) fn from_sealed(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl AccountPrincipal {
    pub(super) fn new(issuer: &'static str, workspace: String, subject: String) -> Option<Self> {
        [issuer, &workspace, &subject]
            .iter()
            .all(|v| {
                !v.is_empty()
                    && v.len() <= 512
                    && v.trim() == *v
                    && !v.chars().any(char::is_control)
            })
            .then_some(Self {
                issuer,
                workspace,
                subject,
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSignInFlow {
    AuthorizationCodePkce,
    DynamicClientPkce,
    HeadlessPkce,
    DeviceAuthorization,
    ServiceAccount,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountConnectorDescriptor {
    pub id: String,
    pub provider_family: AccountProviderFamily,
    /// Compatibility hint for existing clients, never an issuer or grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_kind: Option<String>,
    pub sign_in_flow: AccountSignInFlow,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternate_flows: Vec<AccountSignInFlow>,
}

/// Each provider owns its credential type. An eligible grant is not a pool
/// membership, a model entitlement, or permission to spend a customer's funds.
pub trait AccountConnector: Copy + 'static {
    type Grant;

    fn connector_id(self) -> &'static str;
    fn descriptor(self) -> AccountConnectorDescriptor;
    fn owns_grant(self, binding: &str, grant: &Self::Grant) -> bool;
    fn permits_pool(self, grant: &Self::Grant) -> bool;

    /// Each account adapter opts in explicitly. Source and personal sign-ins
    /// never acquire account permissions through a shared credential format.
    fn check_action(
        self,
        _host: AccountHost,
        _grant: &Self::Grant,
        _action: AccountAction,
    ) -> Result<(), &'static str> {
        Err("unsupported account action")
    }

    /// Sharing is opt-in, independent of the transport and of pool authority.
    fn quota_reader(self) -> QuotaReader {
        QuotaReader::Unsupported
    }

    /// Only subscription adapters project account models. API source grants
    /// project their own protocol bindings, personal logins project no routes.
    fn model_route(self) -> Option<AccountModelRoute> {
        None
    }

    /// Read-only compatibility with earlier management snapshots.
    fn method_aliases(self) -> &'static [&'static str] {
        &[]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AccountModelRoute {
    pub upstream: crate::WireApi,
    pub service_tiers: Option<&'static [crate::DefaultServiceTier]>,
    pub native_context: bool,
}

impl AccountConnectorDescriptor {
    pub fn supports(&self, flow: AccountSignInFlow) -> bool {
        self.sign_in_flow == flow || self.alternate_flows.contains(&flow)
    }

    pub fn supports_private_sign_in(&self) -> bool {
        let Some(entry) = CONNECTORS.get(&self.id) else {
            return false;
        };
        let target = match entry.target {
            Target::Account(_) => AuthTarget::Account,
            Target::Source(_) => AuthTarget::Source,
            Target::Personal => AuthTarget::Personal,
        };
        AuthCapabilities::supports_private_flow(&self.id, target, self.sign_in_flow)
    }
}

/// Registration is local to the build. Only the public descriptions leave it;
/// the provider's typed grant never passes through a generic token format.
#[derive(Clone)]
struct Registration {
    capabilities: AuthCapabilities,
    descriptor: AccountConnectorDescriptor,
    adapter: TypeId,
    target: Target,
    route: Option<AccountModelRoute>,
    quota_reader: QuotaReader,
    aliases: &'static [&'static str],
}

impl Registration {
    fn wire_name(&self) -> &str {
        self.descriptor
            .oauth_client_kind
            .as_deref()
            .unwrap_or(&self.descriptor.id)
    }

    fn accepts(&self, name: &str) -> bool {
        self.is_account() && (self.wire_name() == name || self.aliases.contains(&name))
    }

    fn is_account(&self) -> bool {
        matches!(self.target, Target::Account(_))
    }

    fn enabled_account(&self, policy: &AuthSwitches) -> bool {
        matches!(self.target, Target::Account(enabled) if enabled(policy))
            && self.capabilities.allows(AuthPurpose::Connect)
    }
}

/// A validated projection of the registered account method. The numeric
/// position is process-local: JSON retains the original client names, or
/// the connector ID for new issuers. This is not a grant or a dispatch key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountMethod(usize);

impl AccountMethod {
    pub(super) fn registered<C: AccountConnector>(connector: C) -> Self {
        Self(
            CONNECTORS
                .0
                .iter()
                .position(|entry| {
                    entry.is_account()
                        && entry.adapter == TypeId::of::<C>()
                        && entry.descriptor.id == connector.connector_id()
                })
                .expect("account adapter must be registered"),
        )
    }

    pub fn connector_id(self) -> &'static str {
        &CONNECTORS.0[self.0].descriptor.id
    }

    pub(super) fn enabled(self, policy: &AuthSwitches) -> bool {
        CONNECTORS.0[self.0].enabled_account(policy)
    }

    pub(crate) fn model_route(self) -> Option<AccountModelRoute> {
        CONNECTORS.0[self.0].route
    }
}

impl From<AccountMethod> for QuotaReader {
    fn from(method: AccountMethod) -> Self {
        CONNECTORS.0[method.0].quota_reader
    }
}

impl Serialize for AccountMethod {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(CONNECTORS.0[self.0].wire_name())
    }
}

impl<'de> Deserialize<'de> for AccountMethod {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let method = String::deserialize(deserializer)?;
        CONNECTORS
            .0
            .iter()
            .position(|entry| entry.accepts(&method))
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("unregistered account method"))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    // Bind the installation switch once at registration, not from a
    // serialized compatibility hint or the provider's credential type.
    Account(fn(&AuthSwitches) -> bool),
    Personal,
    Source(super::keys::KeyConnector),
}

#[derive(Clone, Default)]
pub(super) struct ConnectorRegistry(Vec<Registration>);

impl ConnectorRegistry {
    pub(super) fn register<C: AccountConnector>(
        &mut self,
        connector: C,
        target: Target,
        capabilities: AuthCapabilities,
    ) {
        let entry = connector.descriptor();
        assert_eq!(entry.id, connector.connector_id());
        assert!(!entry.id.is_empty() && self.get(&entry.id).is_none());
        for (index, flow) in entry.alternate_flows.iter().enumerate() {
            assert!(entry.sign_in_flow != *flow && !entry.alternate_flows[..index].contains(flow));
        }
        let registration = Registration {
            capabilities,
            descriptor: entry,
            adapter: TypeId::of::<C>(),
            target,
            route: connector.model_route(),
            quota_reader: connector.quota_reader(),
            aliases: connector.method_aliases(),
        };
        if registration.is_account() {
            for name in std::iter::once(registration.wire_name())
                .chain(registration.aliases.iter().copied())
            {
                assert!(!name.is_empty() && !self.0.iter().any(|other| other.accepts(name)));
            }
        }
        self.0.push(registration);
    }

    fn get(&self, id: &str) -> Option<&Registration> {
        self.0.iter().find(|entry| entry.descriptor.id == id)
    }

    fn eligible<C: AccountConnector>(&self, connector: C, binding: &str, grant: &C::Grant) -> bool {
        self.get(connector.connector_id()).is_some_and(|entry| {
            !matches!(entry.target, Target::Personal)
                && entry.capabilities.allows(AuthPurpose::Connect)
                && entry.adapter == TypeId::of::<C>()
                && entry.descriptor == connector.descriptor()
        }) && connector.owns_grant(binding, grant)
            && connector.permits_pool(grant)
    }
}

static CONNECTORS: LazyLock<ConnectorRegistry> = LazyLock::new(|| {
    let mut registry = ConnectorRegistry::default();
    super::chatgpt::connector::register(&mut registry);
    registry.register(
        super::device::github::GitHub,
        Target::Personal,
        AuthCapabilities::LOGIN,
    );
    for provider in super::partner::Provider::ALL {
        let target = if provider.route().is_some() {
            Target::Source(super::keys::KeyConnector::Partner(provider))
        } else {
            Target::Personal
        };
        registry.register(provider, target, AuthCapabilities::LOGIN);
    }
    registry.register(
        super::openrouter::OpenRouter,
        Target::Source(super::keys::KeyConnector::Openrouter),
        AuthCapabilities::LOGIN,
    );
    registry.register(
        super::device::HuggingFace,
        Target::Source(super::keys::KeyConnector::Huggingface),
        AuthCapabilities::LOGIN,
    );
    registry.register(
        super::vertex::Vertex,
        Target::Source(super::keys::KeyConnector::Vertex),
        AuthCapabilities::SERVICE_ACCOUNT,
    );
    registry
});

/// Only implemented sign-in methods are advertised. Reserved provider-family
/// identifiers never imply a login flow, model access or pool eligibility.
pub fn available_account_connectors() -> Vec<AccountConnectorDescriptor> {
    CONNECTORS
        .0
        .iter()
        .filter(|entry| entry.is_account() && entry.capabilities.allows(AuthPurpose::Connect))
        .map(|entry| entry.descriptor.clone())
        .collect()
}

/// The setup catalog includes incomplete methods. Only the host's separate
/// actionable lists can be used to initiate a login or approve a transfer.
#[derive(Clone, Serialize)]
pub struct AuthorizationMethod {
    method: &'static AccountConnectorDescriptor,
    #[serde(skip_serializing_if = "Option::is_none")]
    connector: Option<super::keys::KeyConnector>,
    readiness: Readiness,
    /// Setup only, never an actionable method on a private client.
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_readiness: Option<Readiness>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    backend_settings: &'static [super::partner::contract::BackendSetting],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    potential_routes: Vec<super::partner::contract::NativeRoute>,
}

impl AuthorizationMethod {
    /// Keep unavailable methods visible in setup without offering an
    /// external browser or device flow as an actionable private sign-in.
    pub fn for_private_client(&self) -> Self {
        let mut entry = self.clone();
        if self.readiness != Readiness::Disabled && !self.method.supports_private_sign_in() {
            entry.setup_readiness = Some(self.readiness);
            entry.readiness = Readiness::Disabled;
        }
        entry
    }
}

pub fn source_authorizations(
    readiness: impl FnMut(super::keys::KeyConnector) -> Readiness,
) -> Vec<AuthorizationMethod> {
    source_methods(true, readiness)
}

fn source_methods(
    hosted: bool,
    mut readiness: impl FnMut(super::keys::KeyConnector) -> Readiness,
) -> Vec<AuthorizationMethod> {
    CONNECTORS
        .0
        .iter()
        .filter_map(|entry| {
            let Target::Source(key) = entry.target else {
                return None;
            };
            Some(AuthorizationMethod {
                method: &entry.descriptor,
                connector: Some(key),
                backend_settings: match key {
                    super::keys::KeyConnector::Partner(p) if hosted => p.backend_settings(),
                    _ => &[],
                },
                potential_routes: match key {
                    super::keys::KeyConnector::Partner(p) => p.native_routes(hosted, false),
                    _ => Vec::new(),
                },
                setup_readiness: None,
                readiness: if entry.capabilities.allows(AuthPurpose::Connect) {
                    readiness(key)
                } else {
                    Readiness::Disabled
                },
            })
        })
        .collect()
}

pub fn desktop_authorizations() -> Vec<AuthorizationMethod> {
    use super::{
        access::desktop_github_client, keys::KeyConnector, partner::setup::DesktopApplications,
    };
    let policy = AuthSwitches::desktop();
    let apps = DesktopApplications::load();
    let mut methods = source_methods(false, |key| {
        if let KeyConnector::Partner(p) = key {
            return apps
                .as_ref()
                .map_or(Readiness::InvalidConfiguration, |a| a.readiness(p));
        }
        if policy.is_err() {
            return Readiness::InvalidConfiguration;
        }
        if !AuthSwitches::desktop_sign_in(key) {
            return Readiness::Disabled;
        }
        match key {
            KeyConnector::Huggingface => Readiness::ClientIdRequired,
            KeyConnector::Vertex => Readiness::ServiceAccountRequired,
            KeyConnector::Openrouter => Readiness::Ready,
            _ => Readiness::InvalidConfiguration,
        }
    });
    for entry in &CONNECTORS.0 {
        let readiness = match entry.target {
            Target::Account(_) => match policy {
                Err(_) => Readiness::InvalidConfiguration,
                Ok(auth) if entry.enabled_account(&auth) => Readiness::Ready,
                Ok(_) => Readiness::Disabled,
            },
            Target::Personal if !entry.capabilities.allows(AuthPurpose::Connect) => {
                Readiness::Disabled
            }
            Target::Personal if entry.descriptor.id == "github.device" => {
                desktop_github_client().err().unwrap_or(Readiness::Ready)
            }
            _ => continue,
        };
        methods.push(AuthorizationMethod {
            method: &entry.descriptor,
            connector: None,
            potential_routes: Vec::new(),
            backend_settings: &[],
            readiness,
            setup_readiness: None,
        });
    }
    methods
}

impl AuthSwitches {
    /// Verify the actual adapter and its binding before any use of a secret.
    /// A positive result does not bypass pool membership, model or wire rules.
    pub fn authorize_account<C: AccountConnector>(
        self,
        host: AccountHost,
        connector: C,
        binding: &str,
        grant: &C::Grant,
        action: AccountAction,
    ) -> Result<(), &'static str> {
        let entry = CONNECTORS
            .get(connector.connector_id())
            .filter(|entry| entry.adapter == TypeId::of::<C>() && entry.enabled_account(&self))
            .ok_or("sign-in method disabled")?;
        if entry.descriptor != connector.descriptor() || !connector.owns_grant(binding, grant) {
            return Err("credential does not belong to this connection");
        }
        connector.check_action(host, grant, action)
    }

    /// Use the same registration policy when advertising and admitting a grant.
    pub fn account_connectors(&self) -> Vec<AccountConnectorDescriptor> {
        CONNECTORS
            .0
            .iter()
            .filter(|entry| entry.enabled_account(self))
            .map(|entry| entry.descriptor.clone())
            .collect()
    }
}

pub fn registered_account_connector(id: &str) -> Option<AccountConnectorDescriptor> {
    CONNECTORS
        .get(id)
        .filter(|entry| entry.is_account())
        .map(|entry| entry.descriptor.clone())
}

/// A personal identity is not a pool authorization. The host must also
/// have its own configured OAuth application before offering this method.
pub fn personal_connector(id: &str) -> Option<&'static AccountConnectorDescriptor> {
    CONNECTORS
        .get(id)
        .filter(|entry| {
            matches!(entry.target, Target::Personal)
                && entry.capabilities.allows(AuthPurpose::Connect)
        })
        .map(|entry| &entry.descriptor)
}

/// Resolve only registered account methods. A source, unsupported flow or
/// unrecognised ID must never start a default sign-in instead.
pub fn account_sign_in(
    id: &str,
    flow: Option<AccountSignInFlow>,
) -> Option<(&'static AccountConnectorDescriptor, AccountSignInFlow)> {
    let entry = CONNECTORS
        .get(id)
        .filter(|entry| entry.is_account() && entry.capabilities.allows(AuthPurpose::Connect))?;
    let flow = flow.unwrap_or(entry.descriptor.sign_in_flow);
    entry
        .descriptor
        .supports(flow)
        .then_some((&entry.descriptor, flow))
}

/// OAuth for a metered source uses the same grant checks, never the
/// subscription sign-in endpoint or an OpenAI credential slot.
pub fn source_sign_in_connector(
    key: super::keys::KeyConnector,
) -> Option<&'static AccountConnectorDescriptor> {
    CONNECTORS
        .0
        .iter()
        .find(|entry| {
            matches!(entry.target, Target::Source(k) if k == key)
                && entry.capabilities.allows(AuthPurpose::Connect)
        })
        .map(|entry| &entry.descriptor)
}

pub fn eligible_pool_grant<C: AccountConnector>(
    connector: C,
    binding: &str,
    grant: &C::Grant,
) -> bool {
    CONNECTORS.eligible(connector, binding, grant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_catalog_separates_missing_setup_from_ineligible_login_flows() {
        use super::super::keys::KeyConnector;
        let catalog = source_authorizations(|key| match key {
            KeyConnector::Openrouter => Readiness::Ready,
            KeyConnector::Huggingface => Readiness::Disabled,
            _ => Readiness::IssuerSettingsRequired,
        });
        for entry in catalog {
            let private = entry.for_private_client();
            let wire = serde_json::json!(private);
            assert_eq!(wire, serde_json::json!(private.for_private_client()));
            assert!(serde_json::json!(entry).get("setup_readiness").is_none());
            if entry.connector == Some(KeyConnector::Vertex) {
                assert_eq!(wire["readiness"], "issuer_settings_required");
                assert!(wire.get("setup_readiness").is_none());
                continue;
            }
            assert_eq!(wire["readiness"], "disabled");
            if entry.readiness == Readiness::Disabled {
                assert!(wire.get("setup_readiness").is_none());
            } else {
                assert_eq!(wire["setup_readiness"], serde_json::json!(entry.readiness));
            }
        }
    }

    #[test]
    fn management_method_preserves_legacy_json_but_never_projects_a_personal_or_key_route() {
        for (wire, canonical, connector) in [
            ("codex", "codex", "openai.codex"),
            ("excel", "excel_bps", "openai.excel_bps"),
            ("excel_bps", "excel_bps", "openai.excel_bps"),
            ("siwc", "siwc", "openai.siwc"),
        ] {
            let method: AccountMethod = serde_json::from_value(serde_json::json!(wire)).unwrap();
            assert_eq!(method.connector_id(), connector);
            assert_eq!(serde_json::to_value(method).unwrap(), canonical);
            let role = match canonical {
                "codex" => QuotaReader::SharedEstimate,
                "excel_bps" => QuotaReader::SharedLimit,
                "siwc" => QuotaReader::LinkedOnly,
                _ => unreachable!(),
            };
            assert_eq!(QuotaReader::from(method), role);
            assert!(method.model_route().is_some());
        }
        for not_account in ["github.device", "huggingface.device", "unknown", ""] {
            assert!(
                serde_json::from_value::<AccountMethod>(serde_json::json!(not_account)).is_err()
            );
        }
    }

    #[test]
    fn device_flow_uses_the_same_registered_issuer_and_cannot_cross_targets() {
        use AccountSignInFlow::DeviceAuthorization;
        let (device, flow) = account_sign_in("openai.codex", Some(DeviceAuthorization)).unwrap();
        assert_eq!(flow, DeviceAuthorization);
        assert_eq!(device, account_sign_in("openai.codex", None).unwrap().0);
        for id in [
            "openai.siwc",
            "openai.excel_bps",
            "huggingface.device",
            "codex",
        ] {
            assert!(account_sign_in(id, Some(DeviceAuthorization)).is_none());
        }
        let mut forged = device.clone();
        forged.oauth_client_kind = Some("siwc".into());
        assert!(forged.chatgpt_client().is_none());
    }

    #[test]
    fn only_existing_openai_connections_are_advertised_with_distinct_ids() {
        let descriptors = available_account_connectors();
        let ids = descriptors
            .iter()
            .map(|item| item.id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(ids.len(), 3);
        assert!(
            descriptors
                .iter()
                .all(|item| item.provider_family == AccountProviderFamily::Openai)
        );
        assert_eq!(
            descriptors[1].sign_in_flow,
            AccountSignInFlow::DynamicClientPkce
        );
        for item in descriptors {
            assert_eq!(registered_account_connector(&item.id).as_ref(), Some(&item));
            let encoded = serde_json::to_value(&item).unwrap();
            assert_eq!(encoded["providerFamily"], "openai");
            assert_eq!(
                serde_json::from_value::<AccountConnectorDescriptor>(encoded).unwrap(),
                item
            );
        }
        assert!(registered_account_connector("codex").is_none());
        assert!(registered_account_connector("google.codex").is_none());
    }

    #[test]
    fn a_registered_device_connector_can_enter_rotation_with_its_own_grant() {
        use crate::scheduler::rotation::{
            RequestId, RotationCandidate, RotationEngine, RotationOperation, RotationRequest,
        };

        #[derive(Clone, Copy)]
        struct Fixture;
        struct Grant {
            owner: &'static str,
            included: bool,
        }
        impl AccountConnector for Fixture {
            type Grant = Grant;

            fn connector_id(self) -> &'static str {
                "google.fixture"
            }

            fn descriptor(self) -> AccountConnectorDescriptor {
                AccountConnectorDescriptor {
                    id: self.connector_id().into(),
                    provider_family: AccountProviderFamily::Google,
                    oauth_client_kind: None,
                    sign_in_flow: AccountSignInFlow::DeviceAuthorization,
                    alternate_flows: Vec::new(),
                }
            }

            fn owns_grant(self, binding: &str, grant: &Grant) -> bool {
                grant.owner == binding
            }

            fn permits_pool(self, grant: &Grant) -> bool {
                grant.included
            }
        }
        let mut grant = Grant {
            owner: "one",
            included: true,
        };
        let mut registry = CONNECTORS.clone();
        assert!(!registry.eligible(Fixture, "one", &grant));
        let mut attempt = AuthAttempt {
            id: "fixture",
            connector: Fixture.connector_id(),
            category: AuthTarget::Account,
            purpose: AuthPurpose::Reauthenticate,
            source: None,
            target: Some(("one", 3)),
            expires_at_ms: 100,
            state: AuthState::Pending,
        };
        let current = |id: &&str, version: &i32| *id == "one" && *version == 3;
        assert_eq!(
            attempt.check_in(&registry, 1, current),
            AuthDecision::Unsupported
        );
        registry.register(
            Fixture,
            Target::Account(|policy| policy.vertex == Some(true)),
            AuthCapabilities::LOGIN,
        );
        assert_eq!(
            attempt.check_in(&registry, 1, current),
            AuthDecision::Allowed
        );
        assert_eq!(
            attempt.check_in(&registry, 100, current),
            AuthDecision::Expired
        );
        assert_eq!(
            attempt.check_in(&registry, 1, |_, _| false),
            AuthDecision::Changed
        );
        attempt.purpose = AuthPurpose::ReadQuota;
        assert_eq!(
            attempt.check_in(&registry, 1, current),
            AuthDecision::Unsupported
        );
        let entry = registry.get(Fixture.connector_id()).unwrap();
        assert!(entry.capabilities.allows(AuthPurpose::Connect));
        assert!(!entry.capabilities.allows(AuthPurpose::Attach));
        assert!(!entry.capabilities.allows(AuthPurpose::ReadQuota));
        assert!(!entry.enabled_account(&AuthSwitches::default()));
        let enabled = serde_json::from_str(r#"{"vertex":true}"#).unwrap();
        assert!(entry.enabled_account(&enabled));
        assert_eq!(
            registry.get(Fixture.connector_id()).unwrap().quota_reader,
            QuotaReader::Unsupported
        );
        let descriptor =
            serde_json::to_value(&registry.get(Fixture.connector_id()).unwrap().descriptor)
                .unwrap();
        assert!(descriptor.get("oauthClientKind").is_none());
        assert!(registered_account_connector(Fixture.connector_id()).is_none());
        let mut engine = RotationEngine::default();
        let mut admit = |binding: &str, grant: &Grant| {
            if registry.eligible(Fixture, binding, grant) {
                engine
                    .upsert(RotationCandidate::new(binding, "device:text", "fixture"))
                    .unwrap();
            }
        };
        admit("one", &grant);
        admit("two", &grant);
        grant.included = false;
        grant.owner = "three";
        admit("three", &grant);
        let request = RotationRequest::new(RequestId(1), "device:text", "fixture");
        let selected = engine.select(&request, 0).unwrap();
        assert_eq!(selected.candidate_id, "one");
        assert_eq!(selected.eligible_candidates, 1);
        let image = request.with_operation(RotationOperation::Image);
        assert!(engine.select(&image, 0).is_none());
    }

    #[test]
    fn descriptor_alone_cannot_register_an_alternate_grant_or_change_billing() {
        use super::super::{device::HuggingFace, keys::KeyConnector};
        #[derive(Clone, Copy)]
        struct Lookalike;
        impl AccountConnector for Lookalike {
            type Grant = ();
            fn connector_id(self) -> &'static str {
                HuggingFace.connector_id()
            }
            fn descriptor(self) -> AccountConnectorDescriptor {
                HuggingFace.descriptor()
            }
            fn owns_grant(self, _: &str, _: &()) -> bool {
                true
            }
            fn permits_pool(self, _: &()) -> bool {
                true
            }
        }
        assert_eq!(
            source_sign_in_connector(KeyConnector::Huggingface),
            Some(&HuggingFace.descriptor())
        );
        assert!(registered_account_connector(HuggingFace.connector_id()).is_none());
        assert!(source_sign_in_connector(KeyConnector::KimiCode).is_none());
        assert!(!eligible_pool_grant(Lookalike, "fixture", &()));
    }
}
