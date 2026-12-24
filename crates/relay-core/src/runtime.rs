use crate::ProxyConfig;
use crate::accounts::{
    TokenAuthority, TokenDispatchRevision, TokenPersistenceAdapter, TokenRefreshAdapter,
};
use crate::providers::chatgpt::{
    AgentIdentityCredential, CodexIdentityEnvelope, basis_points_headers,
};
#[cfg(test)]
use crate::providers::chatgpt::{RuntimeChatGptAccount, RuntimeChatGptAuth};
use crate::quota::QuotaSnapshot;
use crate::scheduler::CooldownRequest;
use crate::{
    CacheWriteTtl, CandidateScope, Error, LocalGatewayKey, MessagesReasoningMode, ModelRules,
    NativeResponsesReplayStore, PoolScheduler, ProviderSource, Result, RoutingDiagnostics,
    SourceAdapter, SourceProtocolBindingKey, UsageCallback, WireApi, decode_codex_model_alias,
};
#[cfg(test)]
use crate::{SourceConnector, SourceProtocolBinding};
#[cfg(test)]
use build::ReachabilityRequirement;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

#[cfg(test)]
use reqwest::StatusCode;
use ring::hmac;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;

mod admission;
pub(crate) use admission::AdmissionRoute;
mod attempt;
mod authentication;
use authentication::KeyAccess;
mod authorization;
mod basis_points_access;
#[cfg(feature = "desktop-transport")]
pub(crate) mod boring_transport;
mod request_usage;
pub(crate) use authorization::{
    AuthorizationDispatch, DispatchUsage, has_unproven_authorization_rejection,
};
pub(crate) use request_usage::RequestIngressTiming;
mod build;
pub use build::PreparedAccountRevision;
pub use build::{PreparedRuntimeSource, RuntimeSourcePrepareError};
pub(crate) mod cache_context;
mod candidates;
pub(crate) mod catalog_hints;
mod clients;
pub(crate) use clients::WebsocketTransportPreference;
mod codex_metadata;
mod config;
mod control;
mod http2_diagnostic;
mod http3;
pub use http2_diagnostic::{
    Http2DispatchObservation, Http2RetryDiagnostic, diagnose_http2_retries,
};
mod http_recovery;
mod images;
mod models;
mod provider_state;
mod routing_cookies;
mod selection;
mod session_state;
mod settings;
pub(crate) mod siwc_socket;
mod source_metadata;
mod support;
mod tool_catalog;
mod upstream_protocol;
pub use upstream_protocol::UpstreamProtocolPolicy;

pub(in crate::runtime) use support::{
    model_rules, normalize_prefix, normalized_responses_url, normalized_set, require_runtime_value,
    runtime_client, runtime_now_ms, runtime_websocket_client, strip_prefix_ignore_ascii_case,
};

pub use config::{
    CodexMemoryStage, DefaultServiceTier, GatewayRequestPolicy, GatewayRuntimeOptions, PoolAccess,
    PoolParticipant, RESPONSE_AFFINITY_DELETE_CANDIDATE_SQL, RESPONSE_AFFINITY_DELETE_EXPIRED_SQL,
    RESPONSE_AFFINITY_DELETE_SQL, RESPONSE_AFFINITY_FIND_SQL, RESPONSE_AFFINITY_UPSERT_SQL,
    ResponseAffinityBinding, ResponseAffinityStore, RuntimeActivitySnapshot,
    RuntimeCandidatePolicy, RuntimeLocalKey, RuntimeMixedLocalKey, RuntimeSource,
    RuntimeSourcePolicyRecord, RuntimeSourcePolicyUpdate, changed_runtime_source_policy_updates,
    normalize_model_service_tier_overrides, pool_catalog_visibility_changed,
    pool_dispatch_permission_changed,
};

pub(crate) use attempt::CandidateLease;
pub use attempt::ExecutionFence;
pub(crate) use control::CodexBackgroundTask;
use control::RuntimeControl;
use models::RuntimeModelState;
use provider_state::{RuntimeAccountState, RuntimeProviderMetadata, RuntimeSourceState};
pub(crate) use session_state::CodexTurnStateScope;
pub use session_state::RuntimeContinuationStores;
use session_state::RuntimeSessionState;

#[cfg(test)]
use crate::{
    CandidateKind, UsageEvent, normalize_source_protocol_bindings, unix_time_ms as current_time_ms,
};
pub use images::is_image_model_id;
pub use images::{
    AccountPoolCatalog, BPS_IMAGES_ENABLED, CODEX_IMAGE_MODELS, IMAGE_API_MODEL,
    ImageGenerationRestriction, account_image_models, account_image_restriction,
    account_images_available, normalize_image_base_model,
};
const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 256;
pub(crate) const WEBSOCKET_CAPABILITY_TTL_MS: u64 = 5 * 60 * 1_000;
pub(crate) const WEBSOCKET_FAST_PATH_BACKOFF_MS: u64 = 30 * 1_000;
const CHATGPT_TEAM_BREAKER_DEDUP_MS: u64 = 60 * 1_000;
static NEXT_ACTIVITY_RUNTIME_ID: AtomicU64 = AtomicU64::new(1);

type MuseRejectionHandler = dyn Fn(
        &str,
        crate::providers::partner::MuseRejection,
        Option<crate::providers::partner::AuthorizationRevision>,
    ) -> futures_util::future::BoxFuture<'static, ()>
    + Send
    + Sync;

pub struct GatewayRuntime {
    diagnostics_enabled: fn() -> bool,
    rotation_debug: Option<Arc<dyn crate::RotationDebugSink>>,
    tool_policy: RwLock<crate::ToolPolicy>,
    clients: RuntimeHttpClients,
    http3: http3::Http3Transport,
    http_recovery: http_recovery::HttpRecovery,
    source_state: RuntimeSourceState,
    muse_rejected: std::sync::OnceLock<Box<MuseRejectionHandler>>,
    account_state: RuntimeAccountState,
    key_mac: hmac::Key,
    keys: Vec<RuntimeKey>,
    model_state: RuntimeModelState,
    scheduler: Arc<Mutex<PoolScheduler>>,
    detached: std::sync::OnceLock<Box<build::DetachedGraph>>,
    candidate_availability: Arc<admission::AvailabilityEvents>,
    admission: Arc<Mutex<admission::AdmissionQueue>>,
    provider_metadata: RuntimeProviderMetadata,
    continuation_state: RuntimeContinuationStores,
    session_state: RuntimeSessionState,
    control: RuntimeControl,
    preserve_oauth_request_ownership: bool,
    max_retry_candidates: std::sync::atomic::AtomicUsize,
    quota_stale_after_ms: u64,
    default_service_tier_value: AtomicU8,
    response_affinity_store: Option<Arc<dyn ResponseAffinityStore>>,
    activity_callback: Arc<Mutex<RuntimeActivityCallback>>,
    siwc_quota_callback: Arc<Mutex<SiwcQuotaCallback>>,
    activity_runtime_id: u64,
    activity_revision: Arc<AtomicU64>,
    pub(crate) usage: UsageCallback,
}

type RuntimeActivityCallback = Arc<dyn Fn(RuntimeActivitySnapshot) + Send + Sync>;
type SiwcQuotaCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;
type RuntimeTeamBreakerCallback = Arc<dyn Fn(Vec<String>) + Send + Sync>;

#[derive(Clone, Debug)]
struct PassiveQuotaState {
    snapshot: QuotaSnapshot,
    dirty: bool,
    force_persist: bool,
    last_persist_hint_ms: u64,
}

#[derive(Clone, Debug)]
struct CachedModelManifest {
    manifest_payload: Arc<Value>,
    authorization: AuthorizationIncarnation,
    account_context: (Option<String>, u64),
    clock_refusals: codex_metadata::ClockRefusals,
}

#[derive(Clone)]
pub(crate) struct AuthenticatedKey {
    pub(crate) id: String,
    pub(crate) upstream_protocol: UpstreamProtocolPolicy,
    access: Arc<KeyAccess>,
}

struct ChatGptAccountExecutor {
    images_only: bool,
    transport: AccountTransport,
    subscription_plan_type: RwLock<Option<String>>,
    id: String,
    source_id: String,
    chatgpt_account_id: String,
    chatgpt_user_id: Option<String>,
    basis_points_headers: Option<crate::providers::chatgpt::BasisPointsCapturedHeaders>,
    proxy_timezone: RwLock<Option<crate::request_timezone::ProxyTimezone>>,
    identity: CodexIdentityEnvelope,
    device_identity: crate::providers::chatgpt::AccountDeviceIdentity,
    responses_url: Url,
    basis_points_url: Url,
    model_inventory: RwLock<AccountModelInventory>,
    image_bridge_revision: Arc<AtomicU64>,
    token_authority: Arc<TokenAuthority>,
    refresh_adapter: Arc<dyn TokenRefreshAdapter>,
    persistence_adapter: Arc<dyn TokenPersistenceAdapter>,
    refresh_skew_ms: u64,
    clients: RuntimeHttpClients,
    active: AtomicBool,
    agent_identity: RwLock<Option<AgentIdentityCredential>>,
    agent_identity_revision: AtomicU64,
    agent_task_lock: tokio::sync::Mutex<()>,
    basis_points_access: RwLock<Option<basis_points_access::CachedBasisPointsAccess>>,
    basis_points_access_refresh: Arc<tokio::sync::Mutex<()>>,
    routing_cookies: routing_cookies::RoutingCookies,
}

struct AccountModelInventory {
    configured_models: Vec<String>,
}

impl AccountModelInventory {
    fn new(models: &[String]) -> Self {
        Self {
            configured_models: crate::normalize_model_ids(models),
        }
    }

    /// Replace the ordered catalog; only a membership change revokes model evidence.
    fn replace(&mut self, models: &[String]) -> bool {
        let next = Self::new(models);
        if next.configured_models == self.configured_models {
            return false;
        }
        let changed = next.configured_models.len() != self.configured_models.len() || {
            let previous: HashSet<&str> =
                self.configured_models.iter().map(String::as_str).collect();
            next.configured_models
                .iter()
                .any(|model| !previous.contains(model.as_str()))
        };
        *self = next;
        changed
    }

    fn canonical_id(&self, model: &str) -> Option<&str> {
        self.configured_models
            .iter()
            .find(|configured| configured.eq_ignore_ascii_case(model))
            .map(String::as_str)
    }
}

#[derive(Clone)]
pub(crate) struct ExecutorRoute {
    pub(crate) candidate_id: String,
    pub(crate) source_id: String,
    pub(crate) account_id: Option<String>,
    /// The exact OAuth token generation that was used for this upstream
    /// request. This is request-local provenance, not route configuration.
    pub(crate) account_token_generation: Option<u64>,
    pub(crate) account_token_revision: Option<TokenDispatchRevision>,
    /// Volatile downstream WS lane identity; never an upstream cache key.
    pub(crate) siwc_socket_context: Option<String>,
    /// Client contract. The adapter maps it to the upstream protocol.
    pub(crate) client_wire_api: WireApi,
    pub(crate) adapter: SourceAdapter,
    pub(crate) message_thread: Option<crate::protocol::message_threads::MessageThread>,
    pub(crate) reasoning_mode: MessagesReasoningMode,
    pub(crate) cache_write_ttl: CacheWriteTtl,
    pub(crate) service_tier: DefaultServiceTier,
    pub(crate) upstream_url: Url,
    pub(crate) upstream_headers: HeaderMap,
    pub(crate) account_transport: AccountTransport,
    pub(crate) source_model: String,
    /// Source-local capability evidence for the selected route. OAuth account
    /// routes currently rely on the shared reference catalog and keep this
    /// unset until the account endpoint reports model capabilities.
    pub(crate) route_capability: Option<crate::ModelEndpointCapability>,
    pub(crate) profile: Option<Box<crate::model_metadata::rules::RouteProfile>>,
    pub(crate) diagnostics_enabled: bool,
    pub(crate) basis_points_discovery: bool,
    pub(crate) attempt: RouteAttemptContext,
    pub(crate) cache_context_observation: Option<cache_context::CacheContextObservation>,
    pub(crate) cache_context_relay_prefix: std::ops::Range<usize>,
}

/// Request-local state carried across revalidation of the selected route.
#[derive(Clone, Default)]
pub(crate) struct RouteAttemptContext {
    pub(crate) explicit_dialog: bool,
    pub(crate) half_open_probe: bool,
    pub(crate) routing: Option<RoutingDiagnostics>,
    pub(crate) client_transport: crate::UsageTransport,
    pub(crate) client_context_id: Option<String>,
    pub(crate) siwc_origin: crate::protocol::NativeReplayOrigin,
    pub(crate) siwc_tool_turn: crate::providers::chatgpt::SiwcToolTurn,
    siwc_persistent: Option<codex_metadata::ClockRefusals>,
    siwc_public_output: std::sync::OnceLock<Option<Arc<siwc_socket::PublicInputProof>>>,
}

impl RouteAttemptContext {
    pub(crate) fn selected(
        half_open_probe: bool,
        routing: RoutingDiagnostics,
        client_transport: crate::UsageTransport,
        client_context_id: Option<&str>,
    ) -> Self {
        Self {
            half_open_probe,
            routing: Some(routing),
            client_transport,
            client_context_id: client_context_id.map(str::to_owned),
            ..Self::default()
        }
    }
}

impl ExecutorRoute {
    pub(crate) fn account_request_url(&self) -> std::result::Result<Url, AuthorizedRequestError> {
        support::normalized_responses_url(self.upstream_url.as_str())
            .map_err(|_| AuthorizedRequestError::NotReplayable)
    }

    pub(crate) fn binding_key(&self) -> SourceProtocolBindingKey {
        SourceProtocolBindingKey {
            wire_api: self.client_wire_api,
            adapter: self.adapter,
        }
    }
}

pub(crate) struct PreparedAuthorization {
    pub(crate) header_name: HeaderName,
    pub(crate) authorization: HeaderValue,
    pub(crate) identity: Option<CodexIdentityEnvelope>,
    pub(crate) token_generation: Option<u64>,
    pub(crate) token_status: Option<crate::accounts::PrepareStatus>,
    pub(crate) token_revision: Option<TokenDispatchRevision>,
    pub(crate) agent_task_id: Option<String>,
    pub(crate) agent_credential_fingerprint: Option<[u8; 32]>,
    pub(crate) agent_identity_revision: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AuthorizationIncarnation {
    Source,
    OAuth(TokenDispatchRevision),
    Agent(u64),
}

/// The upstream response together with the exact OAuth credential generation
/// that authorized it. Keeping this alongside the response lets delayed usage
/// callbacks distinguish an old 401 from a failure of a newer login.
pub(crate) struct AuthorizedResponse {
    pub(crate) response: reqwest::Response,
    pub(crate) account_token_generation: Option<u64>,
    pub(crate) authorization_incarnation: AuthorizationIncarnation,
}

#[derive(Debug)]
pub(crate) enum AuthorizedRequestError {
    HostedClaim(crate::gateway::hosted::ClaimError),
    Prepare(ExecutorPrepareError),
    Transport(reqwest::Error),
    #[cfg(all(feature = "desktop-transport", not(test)))]
    TransportBoring {
        connect: bool,
    },
    NotReplayable,
    UnsupportedPartnerRequest,
    DispatchBudgetExhausted,
    ModelAccess(crate::providers::chatgpt::ModelDiscoveryFailure),
    ModelUnavailable,
    ReasoningUnavailable,
    ProgressTimeout,
    HeadersTimeout,
    SendStartTimeout,
    WebsocketSend,
    WebsocketRequired {
        status: reqwest::StatusCode,
        message: &'static str,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExecutorPrepareError {
    Authentication,
    RotationRecoveryRequired,
    CredentialStoreUnavailable,
    Persistence,
    Transient,
    InvalidCredential,
}

struct RuntimeKey {
    id: String,
    upstream_protocol: RwLock<UpstreamProtocolPolicy>,
    enabled: bool,
    secret_tag: hmac::Tag,
    access: Arc<KeyAccess>,
}

#[derive(Clone)]
struct RuntimeHttpClients {
    http: reqwest::Client,
    websocket: reqwest::Client,
    direct: bool,
    proxy: Option<ProxyConfig>,
}

impl RuntimeHttpClients {
    fn new(proxy: Option<&ProxyConfig>) -> Result<Self> {
        Ok(Self {
            http: runtime_client(proxy)?,
            websocket: runtime_websocket_client(proxy)?,
            direct: proxy.is_none(),
            proxy: proxy.cloned(),
        })
    }
}

impl GatewayRuntime {
    fn lock_scheduler(&self) -> MutexGuard<'_, PoolScheduler> {
        let scheduler = crate::poison::mutex(&self.scheduler);
        // Check under the same lock used to publish a successor. A cached
        // router must never gain access to the new generation's candidates.
        if let Some(old) = self.detached.get() {
            drop(scheduler);
            return crate::poison::mutex(&old.closed);
        }
        scheduler
    }
}

pub(crate) use crate::providers::chatgpt::AccountTransport;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AuthorizationIdentityPolicy {
    RelayCodex,
    PreserveUpstream,
}

impl ChatGptAccountExecutor {
    fn transport(&self) -> AccountTransport {
        self.transport
    }

    fn has_saved_model(&self, model: &str) -> bool {
        crate::poison::read(&self.model_inventory)
            .canonical_id(model)
            .is_some()
    }

    fn canonical_model(&self, model: &str) -> Option<String> {
        crate::poison::read(&self.model_inventory)
            .canonical_id(model)
            .map(str::to_owned)
    }
}

impl fmt::Debug for GatewayRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GatewayRuntime")
            .field(
                "source_ids",
                &self.source_state.sources.keys().collect::<Vec<_>>(),
            )
            .field(
                "account_candidate_ids",
                &self.account_state.executors.keys().collect::<Vec<_>>(),
            )
            .field("local_key_count", &self.keys.len())
            .field("max_retry_candidates", &self.max_retry_candidates)
            .finish()
    }
}

#[cfg(test)]
mod tests;
