use super::{OperationalStatus, RefreshStatus};
use crate::model_metadata::ModelMetadataCatalog;
use crate::{
    ApiEquivalentSummary, ApiModelPriceOverride, ModelEndpointCapability, SourceProtocolBinding,
    SourceProtocolConfig, SourceProtocolResolution, WireApi,
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};

/// Stored source fields needed to build one UI summary.
/// Desktop and server records keep their own error and revision columns.
pub trait SourceSummaryRecord: SourceProtocolResolution {
    fn summary_id(&self) -> &str;
    fn summary_name(&self) -> &str;
    fn summary_enabled(&self) -> bool;
    fn summary_in_pool(&self) -> bool;
    fn summary_draining(&self) -> bool;
    fn summary_pricing_provider(&self) -> Option<&str>;
    fn summary_official_provider_family(&self) -> Option<&str>;
    fn summary_proxy_id(&self) -> Option<&str>;
    fn summary_key_access(&self) -> Option<crate::providers::keys::KeyAccess>;
    fn summary_purchase_cost_micro_usd(&self) -> Option<u64>;
    fn summary_priority(&self) -> i32;
    fn summary_weight(&self) -> u32;
    fn summary_recovery_delay_seconds(&self) -> u64;
    fn summary_allowed_models(&self) -> &[String];
    fn summary_excluded_models(&self) -> &[String];
    fn summary_model_price_overrides(&self) -> &BTreeMap<String, ApiModelPriceOverride>;
    fn summary_detected_model_prices(&self) -> &BTreeMap<String, ApiModelPriceOverride>;
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRefreshState {
    pub models: RefreshStatus,
    pub balance: RefreshStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub in_pool: bool,
    pub draining: bool,
    pub operational_status: OperationalStatus,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_provider_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_id: Option<String>,
    pub wire_api: WireApi,
    #[serde(default)]
    pub protocol_bindings: Vec<SourceProtocolBinding>,
    #[serde(default)]
    pub protocol_config: SourceProtocolConfig,
    /// When present, `protocol_config` contains the same snapshot's effective
    /// endpoint observations. An empty route list is authoritative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_protocol_bindings: Option<Vec<SourceProtocolBinding>>,
    pub models: Vec<String>,
    pub allowed_models: Vec<String>,
    pub excluded_models: Vec<String>,
    pub priority: i32,
    pub weight: u32,
    #[serde(default)]
    pub recovery_delay_seconds: u64,
    #[serde(default)]
    pub model_price_overrides: BTreeMap<String, ApiModelPriceOverride>,
    /// Complete token prices discovered from this source's model catalog.
    /// Usage resolves provider prices before reference and manual fallbacks.
    #[serde(default)]
    pub detected_model_prices: BTreeMap<String, ApiModelPriceOverride>,
    /// Query-time prices for this source, using the same resolver as usage.
    /// Pool-wide model summaries may belong to another member and are not a
    /// fallback for a source editor. This projection is never persisted.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved_model_prices: BTreeMap<String, crate::pricing::ResolvedPrice>,
    /// Issuer, credential lifetime and spending policy only. No credential or
    /// identity material is part of this projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_access: Option<crate::providers::keys::KeyAccess>,
    /// One operator-entered cost per subscription, not a token price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_cost_micro_usd: Option<u64>,
    #[serde(default)]
    pub api_equivalent: ApiEquivalentSummary,
    pub secret_available: bool,
    pub last_error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_issue: Option<crate::SourceCatalogIssue>,
    /// Non-secret source incarnation/configuration revision for UI observation scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_revision: Option<u64>,
    /// Independent model and statistics evidence; neither controls routing.
    #[serde(default)]
    pub refresh_state: SourceRefreshState,
    /// Runtime-only cached observation. Snapshot reads never contact a provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_stats: Option<crate::SourceProviderStats>,
}

pub(crate) struct SourceProtocolView<'a> {
    pub(crate) bindings: Cow<'a, [SourceProtocolBinding]>,
    pub(crate) endpoints: Cow<'a, [ModelEndpointCapability]>,
}

impl SourceSummary {
    pub(crate) fn inventory_model_ids(&self) -> impl Iterator<Item = &str> {
        super::super::configured_source_model_ids(&self.models, &self.protocol_bindings)
    }

    pub(in crate::protocol::management) fn resolve_model_prices(
        &mut self,
        catalog: &crate::pricing::PricingCatalog,
        context: &crate::pricing::PricingContext,
    ) {
        self.resolved_model_prices = crate::normalize_model_ids(
            self.models
                .iter()
                .chain(&self.allowed_models)
                .chain(&self.excluded_models)
                .chain(self.model_price_overrides.keys())
                .chain(self.detected_model_prices.keys()),
        )
        .into_iter()
        .map(|model| {
            let price = context.candidate_price(catalog, "source", &self.id, Some(&model));
            (crate::model_id_key(&model), price)
        })
        .collect();
    }

    /// Returns all models available through a client protocol. A source may
    /// expose more than one connector route for the same client protocol,
    /// such as native Responses and a Responses-to-Messages bridge.
    ///
    /// Persisted legacy bindings do not restrict the automatic client surface.
    /// Relay selects a native upstream when available and otherwise adapts.
    pub fn models_for_wire_api(&self, wire_api: WireApi) -> Vec<String> {
        self.routed_models(Some(wire_api))
    }

    pub(crate) fn routed_protocols(&self) -> SourceProtocolView<'_> {
        if let Some(bindings) = &self.resolved_protocol_bindings {
            return SourceProtocolView {
                bindings: Cow::Borrowed(bindings),
                endpoints: Cow::Borrowed(&self.protocol_config.capabilities),
            };
        }
        let snapshot = self.resolved_protocol_snapshot(None);
        SourceProtocolView {
            bindings: Cow::Owned(snapshot.bindings.unwrap_or_default()),
            endpoints: Cow::Owned(snapshot.config.capabilities),
        }
    }

    fn routed_models(&self, client: Option<WireApi>) -> Vec<String> {
        crate::sources::models_from_resolved_bindings(
            &self.models,
            &self.routed_protocols().bindings,
            client,
        )
    }

    pub fn supports_wire_api(&self, wire_api: WireApi) -> bool {
        !self.models_for_wire_api(wire_api).is_empty()
    }

    /// Returns the union of models exposed by every confirmed source route.
    /// Native Gemini and Chat Completions sources must remain visible even
    /// though the desktop profile itself normally speaks Responses.
    pub fn models_for_any_wire_api(&self) -> Vec<String> {
        self.routed_models(None)
    }

    pub fn supports_any_wire_api(&self) -> bool {
        !self.models_for_any_wire_api().is_empty()
    }

    /// Builds the shared summary fields from a stored source record.
    /// `last_error_code` and `refresh_revision` stay with the caller because
    /// the desktop and server records do not use the same column names.
    /// `reference_catalog` supplies each model's native protocol group, so the
    /// summary and the runtime resolve the same upstream protocol.
    pub fn from_stored_source(
        source_record: &impl SourceSummaryRecord,
        secret_available: bool,
        runtime_available: Option<bool>,
        api_equivalent: ApiEquivalentSummary,
        last_error_code: Option<String>,
        refresh_revision: Option<u64>,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> Self {
        let base_url = source_record.protocol_base_url();
        let models = source_record.protocol_models();
        let wire_api = source_record.protocol_fallback();
        let protocol_bindings = source_record.stored_protocol_bindings();
        let snapshot = source_record.resolved_protocol_snapshot(reference_catalog);
        Self {
            id: source_record.summary_id().to_string(),
            name: source_record.summary_name().to_string(),
            enabled: source_record.summary_enabled(),
            in_pool: source_record.summary_in_pool(),
            draining: source_record.summary_draining(),
            operational_status: super::super::operational_status(
                source_record.summary_enabled(),
                false,
                !source_record.summary_draining() && secret_available,
                runtime_available,
            ),
            base_url: base_url.to_string(),
            pricing_provider: source_record.summary_pricing_provider().map(str::to_string),
            official_provider_family: source_record
                .summary_official_provider_family()
                .map(str::to_string),
            proxy_id: source_record.summary_proxy_id().map(str::to_string),
            wire_api,
            protocol_config: snapshot.config,
            protocol_bindings: protocol_bindings.to_vec(),
            resolved_protocol_bindings: Some(snapshot.bindings.unwrap_or_default()),
            models: models.to_vec(),
            allowed_models: source_record.summary_allowed_models().to_vec(),
            excluded_models: source_record.summary_excluded_models().to_vec(),
            priority: source_record.summary_priority(),
            weight: source_record.summary_weight(),
            recovery_delay_seconds: source_record.summary_recovery_delay_seconds(),
            model_price_overrides: source_record.summary_model_price_overrides().clone(),
            detected_model_prices: source_record.summary_detected_model_prices().clone(),
            resolved_model_prices: BTreeMap::new(),
            key_access: source_record.summary_key_access(),
            purchase_cost_micro_usd: source_record.summary_purchase_cost_micro_usd(),
            api_equivalent,
            secret_available,
            last_error_code,
            catalog_issue: None,
            refresh_revision,
            refresh_state: Default::default(),
            provider_stats: None,
        }
    }
}

crate::impl_source_protocol_resolution!(SourceSummary);
