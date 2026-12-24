use super::{AccountSummary, ModelSummary, SourceSummary};
use crate::model_metadata::{DisplayProjection, ModelMetadataCatalog};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Reuses model classification within one snapshot, never live route decisions.
/// Each member still merges its own inventory and saved anchors independently.
pub struct ModelDisplayProjection<'a> {
    display: DisplayProjection<'a>,
}

impl<'a> ModelDisplayProjection<'a> {
    pub fn new(catalog: &'a ModelMetadataCatalog) -> Self {
        Self {
            display: DisplayProjection::new(catalog),
        }
    }
}

/// Applies the operator's explicit presentation order without dropping a
/// newly discovered upstream model. Unknown or stale saved IDs are ignored;
/// models absent from the saved list follow the shared catalog policy.
pub fn apply_model_display_order(models: &mut [ModelSummary], saved_order: &[String]) {
    apply_model_display_order_with_catalog(models, saved_order, &ModelMetadataCatalog::empty());
}

/// Applies saved presentation order while placing new models through the
/// catalog's provider/family/version ordering. This changes presentation only;
/// routing and eligibility continue to use the live pool evidence.
pub fn apply_model_display_order_with_catalog(
    models: &mut [ModelSummary],
    saved_order: &[String],
    catalog: &ModelMetadataCatalog,
) {
    ModelDisplayProjection::new(catalog).apply_model_order(models, saved_order);
}

impl ModelDisplayProjection<'_> {
    pub fn apply_model_order(&mut self, models: &mut [ModelSummary], saved_order: &[String]) {
        let order = self
            .display
            .merge(models.iter().map(|model| &model.id), saved_order);
        let positions = order
            .iter()
            .enumerate()
            .map(|(position, model)| (crate::model_id_key(model), position))
            .collect::<BTreeMap<_, _>>();
        models.sort_by_cached_key(|model| {
            positions
                .get(&crate::model_id_key(&model.id))
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogIdentity {
    pub catalog_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_order: Option<usize>,
}

/// Resolve IDs present in member inventory or exact saved rules/prices.
/// Wildcard rules are not models. Keep this independent from the pool's
/// filtered operational model summaries.
pub fn member_model_catalog(
    sources: &[SourceSummary],
    accounts: &[AccountSummary],
    saved_order: &[String],
    catalog: &ModelMetadataCatalog,
) -> BTreeMap<String, ModelCatalogIdentity> {
    ModelDisplayProjection::new(catalog).member_catalog(sources, accounts, saved_order)
}

impl ModelDisplayProjection<'_> {
    pub fn member_catalog(
        &mut self,
        sources: &[SourceSummary],
        accounts: &[AccountSummary],
        saved_order: &[String],
    ) -> BTreeMap<String, ModelCatalogIdentity> {
        let source_models = sources.iter().flat_map(|source| {
            source
                .inventory_model_ids()
                .chain(exact_model_rules(
                    &source.allowed_models,
                    &source.excluded_models,
                ))
                .chain(source.model_price_overrides.keys().map(String::as_str))
                .chain(source.detected_model_prices.keys().map(String::as_str))
        });
        let account_models = accounts.iter().flat_map(|account| {
            account
                .models
                .iter()
                .map(String::as_str)
                .chain(exact_model_rules(
                    &account.allowed_models,
                    &account.excluded_models,
                ))
        });
        self.display
            .merge(source_models.chain(account_models), saved_order)
            .into_iter()
            .enumerate()
            .map(|(position, model_id)| {
                let (identity, protocol_group) = self.display.identity(&model_id);
                (
                    crate::model_id_key(&model_id),
                    ModelCatalogIdentity {
                        protocol_group: protocol_group.map(str::to_owned),
                        catalog_provider: identity
                            .provider
                            .as_deref()
                            .unwrap_or("other")
                            .to_owned(),
                        catalog_family: (!identity.family.is_empty())
                            .then(|| identity.family.clone()),
                        catalog_order: Some(position),
                    },
                )
            })
            .collect()
    }
}

fn exact_model_rules<'a>(
    allowed: &'a [String],
    excluded: &'a [String],
) -> impl Iterator<Item = &'a str> {
    allowed
        .iter()
        .chain(excluded)
        .filter(|model| !model.contains('*'))
        .map(String::as_str)
}

/// Order complete member inventories for the editors, including excluded models
/// and members outside the pool. Do not use the filtered public catalog here.
/// This changes only snapshot presentation, never discovery or routing rules.
pub fn apply_member_model_display_order(
    sources: &mut [SourceSummary],
    accounts: &mut [AccountSummary],
    saved_order: &[String],
    catalog: &ModelMetadataCatalog,
) {
    ModelDisplayProjection::new(catalog).apply_member_order(sources, accounts, saved_order);
}

impl ModelDisplayProjection<'_> {
    pub fn apply_member_order(
        &mut self,
        sources: &mut [SourceSummary],
        accounts: &mut [AccountSummary],
        saved_order: &[String],
    ) {
        for source in sources {
            source.models = self
                .display
                .merge(source.inventory_model_ids(), saved_order);
        }
        for account in accounts {
            account.models = self.display.merge(account.models.iter(), saved_order);
        }
    }
}

pub fn apply_model_metadata(models: &mut [ModelSummary], catalog: &ModelMetadataCatalog) {
    ModelDisplayProjection::new(catalog).apply_metadata(models);
}

impl ModelDisplayProjection<'_> {
    pub fn apply_metadata(&mut self, models: &mut [ModelSummary]) {
        for model in models {
            // Replace fields even when the current catalog no longer knows the model.
            let presentation = self.display.model(&model.id);
            let reference = presentation.reference;
            let metadata = reference.metadata;
            model.codex_display_name = reference.codex_display_name(&model.id);
            model.catalog_provider = presentation.display_provider().map(str::to_owned);
            model.catalog_source_model_id =
                metadata.map(|metadata| metadata.source_model_id.clone());
            model.catalog_canonical_model_id =
                metadata.and_then(|metadata| metadata.canonical_model_id.clone());
            model.catalog_family = metadata.and_then(|metadata| metadata.family.clone());
            model.catalog_name = metadata.and_then(|metadata| metadata.name.clone());
            model.catalog_release_date =
                metadata.and_then(|metadata| metadata.release_date.clone());
            model.catalog_last_updated =
                metadata.and_then(|metadata| metadata.last_updated.clone());
            model.catalog_status = metadata.and_then(|metadata| metadata.status.clone());
            let capabilities = reference.capabilities();
            model.catalog_capabilities = Some(capabilities.clone());
            model.catalog_reasoning = capabilities.reasoning;
            model.catalog_reasoning_method = capabilities.reasoning_method;
            model.catalog_reasoning_effort_levels = capabilities.reasoning_effort_levels;
            model.catalog_default_reasoning_effort = capabilities.default_reasoning_effort;
            model.catalog_reasoning_budget_min_tokens = capabilities.reasoning_budget_min_tokens;
            model.catalog_reasoning_budget_max_tokens = capabilities.reasoning_budget_max_tokens;
            model.catalog_reasoning_budget_default_tokens =
                capabilities.reasoning_budget_default_tokens;
            model.catalog_tool_call = capabilities.tool_call;
            model.catalog_structured_output = capabilities.structured_output;
            model.catalog_attachment = capabilities.attachment;
            model.catalog_open_weights = capabilities.open_weights;
            model.catalog_input_modalities = capabilities.input_modalities;
            model.catalog_output_modalities = capabilities.output_modalities;
            model.catalog_context_limit = capabilities.context_limit;
            model.catalog_input_limit = capabilities.input_limit;
            model.catalog_output_limit = capabilities.output_limit;
        }
    }
}
