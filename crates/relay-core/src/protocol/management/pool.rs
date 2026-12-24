use super::*;
use crate::{PoolMemberKind, pricing::ResolvedPrice};
use serde::Deserialize;

/// Pool membership body shared by the desktop command and the management API.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolMembershipInput {
    #[serde(default)]
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub source_ids: Vec<String>,
    pub in_pool: bool,
}

#[cfg(test)]
pub fn pool_model_summaries(
    sources: &[SourceSummary],
    accounts: &[AccountSummary],
    hidden_models: &[String],
) -> Vec<ModelSummary> {
    let catalog = PricingCatalog::from_litellm_json(include_str!(
        "../../../tests/fixtures/litellm-prices.json"
    ))
    .expect("pricing fixture must be valid");
    pool_model_projection_with_pricing(
        &mut sources.to_vec(),
        accounts,
        hidden_models,
        &catalog,
        &PricingContext::default(),
    )
    .models
}

pub struct PoolModelProjection {
    pub models: Vec<ModelSummary>,
    pub pricing_source: PricingSourceSummary,
}

/// Refresh source editor quotes and use them in the configured pool catalog.
/// Previous quotes are replaced; runtime eligibility does not filter the catalog.
pub fn pool_model_projection_with_pricing(
    sources: &mut [SourceSummary],
    accounts: &[AccountSummary],
    hidden_models: &[String],
    catalog: &PricingCatalog,
    context: &PricingContext,
) -> PoolModelProjection {
    for source in sources.iter_mut() {
        source.resolve_model_prices(catalog, context);
    }
    let models = collect_pool_models(sources, accounts);
    let mut pricing_source = PricingSourceSummary::default();
    let mut summaries = models
        .into_values()
        .map(|model| {
            let quote = resolve_pool_model_price(&model, catalog, context, &mut pricing_source);
            let enabled = !hidden_models
                .iter()
                .any(|hidden| hidden.eq_ignore_ascii_case(&model.id));
            let image_prices = catalog.image_request_prices(&model.id);
            (
                model.upstream_order,
                model_summary(model.id, model.members.len(), enabled, quote, image_prices),
            )
        })
        .collect::<Vec<_>>();
    summaries.sort_by_key(|(upstream_order, _)| *upstream_order);
    PoolModelProjection {
        models: summaries.into_iter().map(|(_, summary)| summary).collect(),
        pricing_source,
    }
}

fn collect_pool_models<'a>(
    sources: &'a [SourceSummary],
    accounts: &'a [AccountSummary],
) -> BTreeMap<String, PoolModel<'a>> {
    let mut models = BTreeMap::new();
    let mut upstream_order = 0usize;
    // Match ModelRegistry: native accounts supply the first order for shared
    // IDs. API sources append models not already present in those inventories.
    for account in accounts.iter().filter(|account| account.in_pool) {
        add_member_models(
            &mut models,
            (PoolMemberKind::Account, &account.id),
            &account.models,
            None,
            &mut upstream_order,
        );
    }
    for source in sources.iter().filter(|source| source.in_pool) {
        let pool_models = crate::normalize_model_ids(source.inventory_model_ids());
        add_member_models(
            &mut models,
            (PoolMemberKind::Source, &source.id),
            &pool_models,
            Some(&source.resolved_model_prices),
            &mut upstream_order,
        );
    }
    models
}

fn model_summary(
    id: String,
    member_count: usize,
    enabled: bool,
    quote: Option<TokenPrice>,
    image_request_prices: Vec<ImageRequestPrice>,
) -> ModelSummary {
    let rates = quote
        .as_ref()
        .map(TokenPrice::standard_rates)
        .unwrap_or_default();
    ModelSummary {
        enabled,
        protocol_routes: Vec::new(),
        codex_visible: enabled && codex_model_is_picker_eligible(&id),
        codex_display_name: codex_model_display_name(&id),
        id,
        member_count,
        catalog_provider: None,
        catalog_source_model_id: None,
        catalog_canonical_model_id: None,
        catalog_family: None,
        catalog_name: None,
        catalog_release_date: None,
        catalog_last_updated: None,
        catalog_status: None,
        catalog_reasoning: None,
        catalog_reasoning_method: None,
        catalog_reasoning_effort_levels: Vec::new(),
        catalog_default_reasoning_effort: None,
        catalog_reasoning_budget_min_tokens: None,
        catalog_reasoning_budget_max_tokens: None,
        catalog_reasoning_budget_default_tokens: None,
        catalog_tool_call: None,
        catalog_structured_output: None,
        catalog_attachment: None,
        catalog_open_weights: None,
        catalog_input_modalities: Vec::new(),
        catalog_output_modalities: Vec::new(),
        catalog_context_limit: None,
        context: None,
        catalog_input_limit: None,
        catalog_output_limit: None,
        catalog_capabilities: None,
        input_micro_usd_per_million: rates.input,
        cached_input_micro_usd_per_million: rates.cache_read,
        cache_write_5m_micro_usd_per_million: rates.cache_write_5m,
        cache_write_1h_micro_usd_per_million: rates.cache_write_1h,
        cache_write_30m_micro_usd_per_million: rates.cache_write_30m,
        cache_write_12h_micro_usd_per_million: rates.cache_write_12h,
        cache_write_micro_usd_per_million: rates.cache_write,
        output_micro_usd_per_million: rates.output,
        token_price: quote,
        image_request_prices,
        custom_price: false,
        reasoning_levels: Vec::new(),
        reasoning_supported_levels: Vec::new(),
        reasoning_allowed_levels: Vec::new(),
        reasoning_configurable: false,
        speed_supported: false,
        speed_tiers: Vec::new(),
        speed_tier: DefaultServiceTier::Standard,
        speed_configurable: false,
    }
}

fn resolve_pool_model_price(
    model: &PoolModel<'_>,
    catalog: &PricingCatalog,
    context: &PricingContext,
    pricing_source: &mut PricingSourceSummary,
) -> Option<TokenPrice> {
    let mut resolved: Option<TokenPrice> = None;
    // Keep account-first precedence, then order by ID within each kind.
    for (&(kind, id), editor_price) in &model.members {
        let (quote, source) = if let Some(price) = editor_price {
            (price.quote, price.source)
        } else {
            // Accounts and models present only in a stored protocol binding
            // have no source editor quote.
            let kind = match kind {
                PoolMemberKind::Account => "account",
                PoolMemberKind::Source => "source",
            };
            let price = context.candidate_price(catalog, kind, id, Some(&model.id));
            (price.quote, price.source)
        };
        let Some(candidate_quote) = quote else {
            continue;
        };
        pricing_source.observe(source);
        if let Some(quote) = &mut resolved {
            // Keep the primary price; fill missing TTL rates only from
            // the route-aware prices resolved for another member.
            quote.cache_write_5m = quote.cache_write_5m.or(candidate_quote.cache_write_5m);
            quote.cache_write_1h = quote.cache_write_1h.or(candidate_quote.cache_write_1h);
            quote.cache_write_30m = quote.cache_write_30m.or(candidate_quote.cache_write_30m);
            quote.cache_write_12h = quote.cache_write_12h.or(candidate_quote.cache_write_12h);
            if quote.flex.is_empty() {
                quote.flex = candidate_quote.flex;
            }
            if quote.priority.is_empty() {
                quote.priority = candidate_quote.priority;
            }
            for (target, (_, candidate)) in quote
                .extra_schedules_mut()
                .contexts
                .into_iter()
                .zip(candidate_quote.context_schedules())
            {
                if target.rates.is_empty() {
                    *target.rates = *candidate;
                }
            }
        } else {
            resolved = Some(candidate_quote);
        }
    }
    resolved
}

struct PoolModel<'a> {
    id: String,
    members: BTreeMap<(PoolMemberKind, &'a str), Option<&'a ResolvedPrice>>,
    upstream_order: usize,
}

fn add_member_models<'a>(
    models: &mut BTreeMap<String, PoolModel<'a>>,
    member: (PoolMemberKind, &'a str),
    member_models: &[String],
    editor_prices: Option<&'a BTreeMap<String, ResolvedPrice>>,
    upstream_order: &mut usize,
) {
    for model in member_models {
        let model_order = *upstream_order;
        *upstream_order = upstream_order.saturating_add(1);
        let key = crate::model_id_key(model);
        let editor_price = editor_prices.and_then(|prices| prices.get(&key));
        let pool_model = models.entry(key).or_insert_with(|| PoolModel {
            id: model.clone(),
            members: BTreeMap::new(),
            upstream_order: model_order,
        });
        pool_model.members.entry(member).or_insert(editor_price);
    }
}
