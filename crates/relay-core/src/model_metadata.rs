mod capabilities;
mod catalog;
mod details;
mod direct;
mod display_projection;
mod export;
mod loader;
mod memory;
mod order;
mod parsing;
mod protocol_policy;
mod provenance;
mod quality;
mod reasoning;
mod reference;
pub mod rules;
mod v2;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

pub use capabilities::RouteCapabilityProjection;
pub use details::{ApiDetails, Benchmark, CacheDetails, ModelDetails, ReferenceLink};
pub(crate) use display_projection::DisplayProjection;
pub use export::{MODEL_CATALOG_SCHEMA, PublicModelCatalog, PublicModelCatalogEntry};
pub use loader::{ModelMetadataCatalogLoader, ModelMetadataError};
pub use order::{
    MODEL_ORDER_JSON, ModelDisplayIdentity, model_order_revision, validate_model_order_catalog,
};
use parsing::{merged_metadata_payload_hash, metadata_payload_hash};
pub use provenance::FieldProvenance;
pub use quality::{CatalogChange, CatalogCoverage, CatalogQuality, FieldConfidence};

pub const MODELS_DEV_SOURCE_URL: &str = "https://models.dev/models.json";
pub const MODELS_DEV_DETAILS_SOURCE_URL: &str = "https://models.dev/api.json";
pub const MODELS_DEV_V2_SOURCE_URL: &str = "https://models.dev/experimental/v2.0/api.json?include=openai-codex,openai-chatgpt,google-ai-plan";
pub const OPENROUTER_MODELS_SOURCE_URL: &str = "https://openrouter.ai/api/v1/models";
pub const VERCEL_MODELS_SOURCE_URL: &str = "https://ai-gateway.vercel.sh/v1/models";
pub const CEREBRAS_MODELS_SOURCE_URL: &str = "https://api.cerebras.ai/public/v1/models";
pub const LITELLM_MODELS_SOURCE_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
pub const MAX_MODELS_DEV_JSON_BYTES: usize = 64 * 1024 * 1024;
const MAX_RECORDS: usize = 100_000;
const MAX_STRING_LENGTH: usize = 1_024;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    /// Local operator mappings. Never imported from a provider or published as metadata.
    #[serde(skip)]
    pub effort_budgets: BTreeMap<String, u64>,
    /// Local default for translated requests without a client reasoning control.
    #[serde(skip)]
    pub profile_budget_tokens: Option<u64>,
    #[serde(skip)]
    pub explicit_toggle: bool,
    pub reasoning: Option<bool>,
    /// Derived route/reference disagreement; reject externally supplied values.
    #[serde(skip)]
    pub reasoning_effort_conflict: bool,
    #[serde(default)]
    pub reasoning_source: Option<String>,
    #[serde(default)]
    pub reasoning_method: Option<ReasoningMethod>,
    /// Independent controls, not a conversion between effort and token budgets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_methods: Vec<ReasoningMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_mandatory: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_default_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_thinking: Option<bool>,
    #[serde(default)]
    pub reasoning_budget_min_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_budget_max_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_budget_default_tokens: Option<u64>,
    /// Provider/model-wide reasoning levels from the refreshed metadata
    /// catalog. These are advertised capabilities, not route verification.
    #[serde(
        default,
        alias = "reasoning_effort_levels",
        alias = "reasoningEffortLevels"
    )]
    pub reasoning_effort_levels: Vec<String>,
    #[serde(
        default,
        alias = "default_reasoning_effort",
        alias = "defaultReasoningEffort"
    )]
    pub default_reasoning_effort: Option<String>,
    pub tool_call: Option<bool>,
    pub structured_output: Option<bool>,
    pub attachment: Option<bool>,
    pub open_weights: Option<bool>,
    #[serde(default)]
    pub temperature: Option<bool>,
    #[serde(default)]
    pub prompt_caching: Option<bool>,
    #[serde(default)]
    pub parallel_tool_call: Option<bool>,
    #[serde(default)]
    pub tool_choice: Option<bool>,
    #[serde(default)]
    pub streaming: Option<bool>,
    /// Text-only system messages retained at their position in Messages history.
    #[serde(default)]
    pub interleaved_system: Option<bool>,
    /// Derived only from explicit evidence for the selected Messages endpoint.
    #[serde(skip)]
    pub messages_tool_references: bool,
    /// Explicit service modes in a trusted reference. Prices and model names
    /// never populate this list; a transport may narrow it further.
    #[serde(default)]
    pub service_tiers: Vec<crate::DefaultServiceTier>,
    /// Known reasoning modes are metadata, not arbitrary provider-body presets.
    #[serde(default)]
    pub reasoning_modes: Vec<String>,
    #[serde(default)]
    pub input_modalities: Vec<String>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
    pub context_limit: Option<u64>,
    pub input_limit: Option<u64>,
    pub output_limit: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningMethod {
    Effort,
    Toggle,
    BudgetTokens,
    Adaptive,
    Unknown,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMetadata {
    /// The identifier supplied by the reference source. Keep it separate
    /// from a hosted route ID or a canonical provider model ID.
    #[serde(default)]
    pub source_model_id: String,
    pub provider: String,
    /// A registry-provided relation to the underlying provider model. This is
    /// advisory identity metadata and never grants a runtime route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_model_id: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Ordered recommendations. They never declare a user's endpoint support.
    #[serde(default)]
    pub protocol_preferences: Vec<crate::WireApi>,
    #[serde(default)]
    pub field_provenance: FieldProvenance,
    pub family: Option<String>,
    pub name: Option<String>,
    pub release_date: Option<String>,
    pub last_updated: Option<String>,
    pub status: Option<String>,
    pub knowledge: Option<String>,
    /// Descriptive reference data only. Never route permissions or request defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Arc<ModelDetails>>,
    pub capabilities: ModelCapabilities,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataFieldProvenance {
    #[serde(deserialize_with = "provenance::deserialize_source")]
    pub source: Cow<'static, str>,
    pub revision: Option<Arc<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Arc<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_model_id: Option<Arc<str>>,
    /// Other projects which supplied the same value at the same scoped ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corroborated_by: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<MetadataFieldConflict>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataFieldConflict {
    #[serde(deserialize_with = "provenance::deserialize_source")]
    pub source: Cow<'static, str>,
    pub revision: Option<Arc<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Arc<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_model_id: Option<Arc<str>>,
    pub value: Value,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelMetadataCatalog {
    pub revision: Option<String>,
    pub fetched_at_ms: Option<u64>,
    pub stale: bool,
    pub sources: BTreeMap<String, MetadataSourceStatus>,
    pub quality: Arc<CatalogQuality>,
    entries: Arc<BTreeMap<String, ModelMetadata>>,
    leaf_matches: Arc<BTreeMap<String, String>>,
    ambiguous_leaves: Arc<BTreeSet<String>>,
    alias_matches: Arc<BTreeMap<String, Option<String>>>,
    /// None marks a family claimed by several primary catalog providers.
    family_providers: Arc<BTreeMap<String, Option<String>>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataSourceStatus {
    pub revision: Option<String>,
    pub fetched_at_ms: Option<u64>,
    pub stale: bool,
}

#[derive(Clone, Debug)]
pub struct ModelMetadataCatalogHandle {
    active_catalog: Arc<RwLock<Arc<ModelMetadataCatalog>>>,
}

impl ModelMetadataCatalogHandle {
    /// Share an already validated reference snapshot with a runtime.
    pub fn new(catalog: ModelMetadataCatalog) -> Self {
        Self {
            active_catalog: Arc::new(RwLock::new(Arc::new(catalog))),
        }
    }

    pub fn snapshot(&self) -> Arc<ModelMetadataCatalog> {
        self.active_catalog
            .read()
            .expect("model metadata catalog lock poisoned")
            .clone()
    }

    pub(crate) fn replace(&self, catalog: ModelMetadataCatalog) {
        *self
            .active_catalog
            .write()
            .expect("model metadata catalog lock poisoned") = Arc::new(catalog);
    }
}

#[cfg(test)]
mod tests;
