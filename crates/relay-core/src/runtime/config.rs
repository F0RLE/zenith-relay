use crate::catalog::context_policy::ModelContextPolicy;
use crate::catalog::normalize_model_policy_map;
use crate::model_metadata::ModelMetadataCatalogHandle;
use crate::protocol::ClientWireApi;
use crate::{LocalGatewayKey, ProviderSource, SourceProtocolBinding};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// A request activity delta for hosts that render the pool while requests are
/// in flight. It intentionally contains only routing identifiers and counts;
/// prompts, keys, and provider responses never cross this boundary.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeActivitySnapshot {
    #[serde(default)]
    pub runtime_id: u64,
    pub revision: u64,
    pub candidate_id: String,
    /// Physical owner captured with the reservation, including its member kind.
    #[serde(default)]
    pub member_key: String,
    pub in_flight: u32,
    pub active_request_count: u32,
    pub active_models: Vec<crate::ActiveModelRuntime>,
}

#[derive(Clone, Debug)]
pub struct RuntimeSource {
    pub source: ProviderSource,
    /// Legacy persisted bindings retained for backward-compatible reads.
    /// Runtime routes are derived automatically from protocol evidence and
    /// fall back to the source-wide `wire_api` when evidence is absent.
    pub protocol_bindings: Vec<SourceProtocolBinding>,
    pub protocol_config: crate::SourceProtocolConfig,
    pub policy: RuntimeCandidatePolicy,
    pub recovery_delay_seconds: u64,
    pub last_used_at_ms: Option<u64>,
}

impl RuntimeSource {
    pub fn unrestricted(source: ProviderSource) -> Self {
        Self {
            protocol_config: crate::SourceProtocolConfig::default(),
            protocol_bindings: vec![SourceProtocolBinding::legacy(
                source.wire_api,
                &source.models,
            )],
            source,
            policy: RuntimeCandidatePolicy::default(),
            recovery_delay_seconds: 0,
            last_used_at_ms: None,
        }
    }
}

/// Routing policy shared by initial configuration and live candidate edits.
///
/// It deliberately excludes connection details and the configured model
/// routes. Source routes and connection changes require a new runtime;
/// discovered OAuth model inventory has its own in-place reconciliation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeCandidatePolicy {
    pub enabled: bool,
    pub draining: bool,
    pub priority: i32,
    pub weight: u32,
    pub allowed_models: Vec<String>,
    pub excluded_models: Vec<String>,
}

impl Default for RuntimeCandidatePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            draining: false,
            priority: 0,
            weight: 1,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
        }
    }
}

/// Account or API-source fields that control dispatch and catalog visibility.
/// Priority and weight are routing policy, not permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolAccess<'a> {
    pub enabled: bool,
    pub in_pool: bool,
    pub draining: bool,
    pub allowed_models: &'a [String],
    pub excluded_models: &'a [String],
}

/// Storage records expose the fields that control dispatch and catalog visibility.
pub trait PoolParticipant {
    fn pool_access(&self) -> PoolAccess<'_>;
}

/// Pending work must be fenced when membership or model permission changes.
pub fn pool_dispatch_permission_changed(
    previous_access: PoolAccess<'_>,
    updated: PoolAccess<'_>,
) -> bool {
    previous_access != updated
}

/// A client catalog changes only for a participant that is or was in the pool.
pub fn pool_catalog_visibility_changed(
    previous_access: PoolAccess<'_>,
    updated: PoolAccess<'_>,
) -> bool {
    (previous_access.in_pool || updated.in_pool)
        && pool_dispatch_permission_changed(previous_access, updated)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeSourcePolicyUpdate {
    pub source_id: String,
    pub policy: RuntimeCandidatePolicy,
    pub recovery_delay_seconds: u64,
}

/// Supplies the mutable portion of a configured source route. Storage
/// records stay owned by desktop and server, while their live-update policy is
/// deliberately one shared contract.
pub trait RuntimeSourcePolicyRecord {
    fn runtime_source_policy_update(&self) -> RuntimeSourcePolicyUpdate;
}

/// Selects source policy changes that can be applied to an existing runtime.
/// Connection, secret, protocol, and model-route changes are intentionally
/// outside this function because their executors are immutable and require a
/// rebuild.
pub fn changed_runtime_source_policy_updates<T: RuntimeSourcePolicyRecord>(
    previous_sources: &[T],
    updated_sources: &[T],
) -> Vec<RuntimeSourcePolicyUpdate> {
    let previous_updates = previous_sources
        .iter()
        .map(RuntimeSourcePolicyRecord::runtime_source_policy_update)
        .collect::<Vec<_>>();
    updated_sources
        .iter()
        .filter_map(|updated_record| {
            let update = updated_record.runtime_source_policy_update();
            let changed = previous_updates
                .iter()
                .find(|previous_update| previous_update.source_id == update.source_id)
                .is_none_or(|previous_update| {
                    previous_update.policy != update.policy
                        || previous_update.recovery_delay_seconds != update.recovery_delay_seconds
                });
            changed.then_some(update)
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct RuntimeLocalKey {
    pub key: LocalGatewayKey,
    pub enabled: bool,
    pub source_ids: Option<Vec<String>>,
    pub allowed_models: Vec<String>,
    pub excluded_models: Vec<String>,
    pub model_prefix: Option<String>,
}

impl RuntimeLocalKey {
    pub fn unrestricted(key: LocalGatewayKey) -> Self {
        Self {
            key,
            enabled: true,
            source_ids: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeMixedLocalKey {
    pub key: LocalGatewayKey,
    pub enabled: bool,
    pub source_ids: Option<Vec<String>>,
    pub account_ids: Option<Vec<String>>,
    pub allowed_models: Vec<String>,
    pub excluded_models: Vec<String>,
    pub model_prefix: Option<String>,
    pub wire_apis: Option<Vec<ClientWireApi>>,
}

impl From<RuntimeLocalKey> for RuntimeMixedLocalKey {
    fn from(key: RuntimeLocalKey) -> Self {
        Self {
            key: key.key,
            enabled: key.enabled,
            source_ids: key.source_ids,
            account_ids: None,
            allowed_models: key.allowed_models,
            excluded_models: key.excluded_models,
            model_prefix: key.model_prefix,
            wire_apis: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultServiceTier {
    #[default]
    Standard,
    Fast,
    /// OpenAI's access-controlled lowest-latency tier.
    Ultrafast,
}

/// Normalizes the saved per-model policy. Reference modes and configured
/// transports determine support separately; persistence retains a valid
/// model ID without inferring support from its spelling.
pub fn normalize_model_service_tier_overrides(
    overrides: BTreeMap<String, DefaultServiceTier>,
) -> std::result::Result<BTreeMap<String, DefaultServiceTier>, &'static str> {
    normalize_model_policy_map(
        overrides,
        "model service tier override has an invalid model id",
        Ok,
    )
}

impl DefaultServiceTier {
    pub(crate) const ALL: [Self; 3] = [Self::Standard, Self::Fast, Self::Ultrafast];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    /// Explicit OpenAI/Codex value, distinct from the saved Relay setting.
    pub const fn as_openai_value(self) -> &'static str {
        match self {
            Self::Standard => "default",
            Self::Fast => "priority",
            Self::Ultrafast => "ultrafast",
        }
    }

    /// Standard leaves the upstream speed implicit.
    pub const fn openai_speed_override(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            tier => Some(tier.as_openai_value()),
        }
    }

    pub(crate) fn parse_known_value(value: &str) -> Option<Self> {
        let name = value.trim();
        Self::ALL.into_iter().find(|tier| {
            name.eq_ignore_ascii_case(tier.as_str())
                || name.eq_ignore_ascii_case(tier.as_openai_value())
        })
    }

    /// Parses the durable service-tier spelling, including the legacy Codex
    /// `priority` alias for Relay's fast tier.
    pub fn from_storage_value(stored_tier: &str) -> Self {
        Self::parse_known_value(stored_tier).unwrap_or_default()
    }

    pub(crate) const fn atomic_value(self) -> u8 {
        match self {
            Self::Standard => 0,
            Self::Fast => 1,
            Self::Ultrafast => 2,
        }
    }

    pub(crate) const fn from_atomic_value(atomic_tier: u8) -> Self {
        match atomic_tier {
            1 => Self::Fast,
            2 => Self::Ultrafast,
            _ => Self::Standard,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResponseAffinityBinding {
    pub key: String,
    pub candidate_id: String,
    pub expires_at_ms: u64,
}

impl ResponseAffinityBinding {
    /// Builds a binding from a stored SQLite expiry.
    /// A negative or overflowing value becomes zero, matching other counters.
    pub fn from_stored_expiry(key: String, candidate_id: String, expires_at_ms: i64) -> Self {
        Self {
            key,
            candidate_id,
            expires_at_ms: crate::usage::sql_count_u64(expires_at_ms),
        }
    }
}

pub const RESPONSE_AFFINITY_DELETE_EXPIRED_SQL: &str =
    "DELETE FROM response_affinity WHERE expires_at_ms <= ?1";
pub const RESPONSE_AFFINITY_FIND_SQL: &str = "SELECT response_key, candidate_id, expires_at_ms FROM response_affinity WHERE response_key = ?1 AND expires_at_ms > ?2";
pub const RESPONSE_AFFINITY_UPSERT_SQL: &str = "INSERT INTO response_affinity(response_key, candidate_id, expires_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(response_key) DO UPDATE SET candidate_id = excluded.candidate_id, expires_at_ms = excluded.expires_at_ms, updated_at_ms = excluded.updated_at_ms";
pub const RESPONSE_AFFINITY_DELETE_SQL: &str =
    "DELETE FROM response_affinity WHERE response_key = ?1";
pub const RESPONSE_AFFINITY_DELETE_CANDIDATE_SQL: &str =
    "DELETE FROM response_affinity WHERE candidate_id = ?1";

pub trait ResponseAffinityStore: Send + Sync {
    fn load(&self, now_ms: u64) -> std::result::Result<Vec<ResponseAffinityBinding>, String>;
    fn find(
        &self,
        key: &str,
        now_ms: u64,
    ) -> std::result::Result<Option<ResponseAffinityBinding>, String>;
    fn upsert(&self, binding: &ResponseAffinityBinding) -> std::result::Result<(), String>;
    fn upsert_timed(
        &self,
        binding: &ResponseAffinityBinding,
    ) -> std::result::Result<Option<std::time::Duration>, String> {
        self.upsert(binding).map(|()| None)
    }
    fn upsert_observed(
        &self,
        binding: &ResponseAffinityBinding,
        _phases: &mut Option<crate::usage::AffinityBatchTiming>,
    ) -> std::result::Result<Option<std::time::Duration>, String> {
        self.upsert_timed(binding)
    }
    /// Opt in only when a failed batch leaves no partially applied writes.
    fn atomic_batches(&self) -> bool {
        false
    }
    /// Return the connection wait when the store can measure it separately.
    fn upsert_batch(
        &self,
        bindings: &[ResponseAffinityBinding],
    ) -> std::result::Result<Option<std::time::Duration>, String> {
        let mut result = Ok(None);
        for binding in bindings {
            if let Err(error) = self.upsert(binding) {
                result = Err(error);
            }
        }
        result
    }
    /// Stores without phase measurements keep their normal atomicity and wait semantics.
    fn upsert_batch_observed(
        &self,
        bindings: &[ResponseAffinityBinding],
        _phases: &mut Option<crate::usage::AffinityBatchTiming>,
    ) -> std::result::Result<Option<std::time::Duration>, String> {
        self.upsert_batch(bindings)
    }

    fn delete(&self, key: &str) -> std::result::Result<(), String>;
    fn delete_candidate(&self, candidate_id: &str) -> std::result::Result<(), String>;
}

impl dyn ResponseAffinityStore + '_ {
    pub(super) fn write_observed(
        &self,
        binding: &ResponseAffinityBinding,
        timing: Option<&mut Option<crate::usage::AffinityWriteTiming>>,
    ) {
        let Some(timing) = timing else {
            let _ = self.upsert(binding);
            return;
        };
        let start = std::time::Instant::now();
        let mut phases = None;
        let result = self.upsert_observed(binding, &mut phases);
        *timing = Some(crate::usage::AffinityWriteTiming {
            duration_ms: start.elapsed().as_millis() as u64,
            failed: result.is_err(),
            connection_wait_ms: result.ok().flatten().map(|wait| wait.as_millis() as u64),
            phases,
        });
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexMemoryStage {
    Extraction,
    Consolidation,
}

/// Request controls shared by runtime startup, host settings and snapshots.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GatewayRequestPolicy {
    pub codex_background_tasks_enabled: bool,
    pub codex_memory_extraction_enabled: bool,
    pub codex_memory_consolidation_enabled: bool,
    pub codex_websockets_enabled: bool,
    pub block_degraded_routes_enabled: bool,
}

impl GatewayRequestPolicy {
    pub fn codex_memory_flag_mut(&mut self, stage: CodexMemoryStage) -> &mut bool {
        match stage {
            CodexMemoryStage::Extraction => &mut self.codex_memory_extraction_enabled,
            CodexMemoryStage::Consolidation => &mut self.codex_memory_consolidation_enabled,
        }
    }
}

impl Default for GatewayRequestPolicy {
    fn default() -> Self {
        Self {
            codex_background_tasks_enabled: true,
            codex_memory_extraction_enabled: true,
            codex_memory_consolidation_enabled: true,
            codex_websockets_enabled: true,
            block_degraded_routes_enabled: true,
        }
    }
}

#[derive(Clone)]
pub struct GatewayRuntimeOptions {
    /// Host-owned opt-in for detailed request telemetry; never changes execution.
    pub diagnostics_enabled: fn() -> bool,
    pub rotation_debug: Option<Arc<dyn crate::RotationDebugSink>>,
    pub tool_policy: crate::ToolPolicy,
    pub request_policy: GatewayRequestPolicy,
    pub route_recovery_enabled: bool,
    /// Start with one dispatch. Only proven pre-execution subscription
    /// refusals can unlock another account attempt. Hard ownership still wins.
    pub preserve_oauth_request_ownership: bool,
    /// Host opt-in: Automatic may choose a metered route alongside matching
    /// accounts in a mixed pool. Does not expand an account's retry budget.
    pub rotate_mixed_supply: bool,
    pub max_retry_candidates: usize,
    pub pool_routing: Option<crate::PoolRoutingPolicy>,
    pub hidden_models: Vec<String>,
    pub default_service_tier: DefaultServiceTier,
    pub quota_stale_after_ms: u64,
    /// Host restriction: native Codex credentials may execute Images only.
    /// Independent of editable model rules and preserved across catalog refreshes.
    pub native_codex_images_only: bool,
    /// Advisory presentation metadata. It only orders model-list responses;
    /// admission and routing remain owned by the runtime registry.
    pub model_metadata_catalog: Option<ModelMetadataCatalogHandle>,
    /// Manually enabled source-model reasoning efforts. An absent model
    /// exposes no reasoning selector for API sources.
    pub model_reasoning_allowed_levels: BTreeMap<String, Vec<String>>,
    pub model_context_policies: BTreeMap<String, ModelContextPolicy>,
    pub model_service_tier_overrides: BTreeMap<String, DefaultServiceTier>,
    pub model_display_order: Vec<String>,
    pub response_affinity_store: Option<Arc<dyn ResponseAffinityStore>>,
    /// Reuse only within the same host lifetime. Payloads remain in memory;
    /// route/credential ownership and existing cache bounds still apply.
    pub continuation_state: Option<super::RuntimeContinuationStores>,
}

impl fmt::Debug for GatewayRuntimeOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GatewayRuntimeOptions")
            .field("tool_policy_mode", &self.tool_policy.mode)
            .field("request_policy", &self.request_policy)
            .field("route_recovery_enabled", &self.route_recovery_enabled)
            .field("max_retry_candidates", &self.max_retry_candidates)
            .field("hidden_models", &self.hidden_models)
            .field("default_service_tier", &self.default_service_tier)
            .field("quota_stale_after_ms", &self.quota_stale_after_ms)
            .field("native_codex_images_only", &self.native_codex_images_only)
            .field(
                "model_metadata_catalog",
                &self.model_metadata_catalog.as_ref().map(|_| "configured"),
            )
            .field(
                "model_reasoning_allowed_levels",
                &self.model_reasoning_allowed_levels,
            )
            .field(
                "response_affinity_store",
                &self.response_affinity_store.as_ref().map(|_| "configured"),
            )
            .finish()
    }
}

impl Default for GatewayRuntimeOptions {
    fn default() -> Self {
        Self {
            diagnostics_enabled: || false,
            rotation_debug: None,
            tool_policy: crate::ToolPolicy::default(),
            request_policy: GatewayRequestPolicy::default(),
            route_recovery_enabled: false,
            preserve_oauth_request_ownership: false,
            rotate_mixed_supply: false,
            max_retry_candidates: 3,
            pool_routing: None,
            hidden_models: Vec::new(),
            default_service_tier: DefaultServiceTier::Standard,
            quota_stale_after_ms: crate::QUOTA_STALE_AFTER_MS,
            native_codex_images_only: false,
            model_metadata_catalog: None,
            model_reasoning_allowed_levels: BTreeMap::new(),
            model_context_policies: BTreeMap::new(),
            model_service_tier_overrides: BTreeMap::new(),
            model_display_order: Vec::new(),
            response_affinity_store: None,
            continuation_state: None,
        }
    }
}

#[cfg(test)]
mod pool_access_tests {
    use super::{PoolAccess, pool_catalog_visibility_changed, pool_dispatch_permission_changed};

    fn access<'a>(in_pool: bool, allowed: &'a [String]) -> PoolAccess<'a> {
        PoolAccess {
            enabled: true,
            in_pool,
            draining: false,
            allowed_models: allowed,
            excluded_models: &[],
        }
    }

    #[test]
    fn pool_permission_changes_dispatch_and_only_visible_members_change_catalog() {
        let allowed = vec!["gpt-test".to_string()];
        let outside = access(false, &allowed);
        let inside = access(true, &allowed);
        assert!(pool_dispatch_permission_changed(outside, inside));
        assert!(pool_catalog_visibility_changed(outside, inside));

        let renamed = PoolAccess {
            enabled: false,
            ..outside
        };
        assert!(pool_dispatch_permission_changed(outside, renamed));
        assert!(!pool_catalog_visibility_changed(outside, renamed));
    }
}
