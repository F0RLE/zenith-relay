use super::*;
use crate::config::{PublicPricing, ReferenceBand};
use crate::qualification::catalog::{Endpoint, ModelDetails as ObservedDetails};
use std::collections::BTreeMap;
use std::path::Path;
use zenith_relay_core::{
    WireApi, is_hosted_model_id, is_valid_model_id,
    model_metadata::{ModelCapabilities, ModelMetadataCatalog, ModelMetadataCatalogLoader},
    pricing::{
        CatalogRefreshDeadline, CatalogStatus, DEFAULT_CATALOG_MAX_AGE_MS, ImageModelPrice,
        PriceSource, PricingCatalog, PricingCatalogLoader, PricingContext, TokenPrice,
        TokenRateSet, pricing_refresh_delay,
    },
    unix_time_ms,
    usage::{UsageContextBand, UsagePriceClass},
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(in crate::auth) struct Catalogs {
    pub(in crate::auth) metadata: Option<ModelMetadataCatalogLoader>,
    pub(in crate::auth) pricing: Option<PricingCatalogLoader>,
}

impl Catalogs {
    pub(in crate::auth) fn open(dir: &Path) -> Self {
        Self {
            metadata: ModelMetadataCatalogLoader::open(dir.join("models-dev.json")).ok(),
            pricing: PricingCatalogLoader::open(dir.join("litellm-prices.json")).ok(),
        }
    }

    pub(in crate::auth) fn start(self: &Arc<Self>) {
        start_refresh(
            self,
            |c| c.metadata.as_ref(),
            ModelMetadataCatalogLoader::cache_path,
            ModelMetadataCatalogLoader::next_refresh_deadline,
            |loader| async move {
                let _ = loader.refresh(false).await;
            },
        );
        start_refresh(
            self,
            |c| c.pricing.as_ref(),
            PricingCatalogLoader::cache_path,
            PricingCatalogLoader::next_refresh_deadline,
            |loader| async move {
                let _ = loader.refresh(false).await;
            },
        );
    }
}

fn start_refresh<L, F>(
    catalogs: &Arc<Catalogs>,
    select: fn(&Catalogs) -> Option<&L>,
    path: fn(&L) -> &Path,
    deadline: fn(&L, u64) -> CatalogRefreshDeadline,
    refresh: impl Fn(L) -> F + Send + 'static,
) where
    L: Clone + Send + Sync + 'static,
    F: Future<Output = ()> + Send,
{
    let Some(loader) = select(catalogs) else {
        return;
    };
    let instance = path(loader).to_string_lossy().into_owned();
    let catalogs = Arc::downgrade(catalogs);
    tokio::spawn(async move {
        while let Some(loader) = catalogs.upgrade().as_deref().and_then(select).cloned() {
            let now = unix_time_ms();
            tokio::time::sleep(pricing_refresh_delay(
                &instance,
                deadline(&loader, now),
                now,
            ))
            .await;
            if catalogs.strong_count() == 0 {
                break;
            }
            refresh(loader).await;
        }
    });
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Accounts,
    Api,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelQuery {
    model: String,
    scope: Scope,
    source_id: Option<Uuid>,
}

fn model_query(query: Option<&str>) -> Option<ModelQuery> {
    let query = serde_urlencoded::from_str::<ModelQuery>(query?).ok()?;
    let valid = match query.scope {
        Scope::Api => {
            is_hosted_model_id(&query.model) && query.source_id.is_none_or(|id| !id.is_nil())
        }
        Scope::Accounts => {
            query.source_id.is_none()
                && is_valid_model_id(&query.model)
                && query.model.trim() == query.model
                && !query.model.contains('*')
        }
    };
    valid.then_some(query)
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    let query = model_query(query.as_deref()).ok_or_else(|| {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_model_reference",
            "Invalid model ID or scope.",
        )
    })?;
    let source_catalog = if let Some(source) = query.source_id {
        // The owner check and matching the source's current revision belong
        // to the same database snapshot. Never read or refresh the vault here.
        let value = owner.fetch(
            db::current_installation_query!(closed "relay_hosted.owner_source_model_observation($1,$4,$5,$6)"),
            |q| q.bind(source).bind(&query.model),
        ).await?;
        source_reference(source, value)
    } else {
        projection::required(projection::read_mode(&s, owner.tag()).await)?;
        None
    };
    let local_visible = match query.scope {
        Scope::Api => None,
        Scope::Accounts => {
            let Some(workspace) = &owner.admin.local_accounts else {
                return Err(http::not_found().await.into());
            };
            Some(workspace.local_model_visible(&query.model))
        }
    };
    let catalogs = owner.admin.model_reference.as_deref();
    let metadata = catalogs.and_then(|c| c.metadata.as_ref());
    let pricing = catalogs.and_then(|c| c.pricing.as_ref());
    let model_snapshot = metadata.map(ModelMetadataCatalogLoader::snapshot);
    let price_snapshot = pricing.map(PricingCatalogLoader::snapshot);
    let refreshing = |status| matches!(status, CatalogStatus::Unloaded | CatalogStatus::Updating);
    let mut view = view(
        &query,
        model_snapshot.as_deref(),
        price_snapshot.as_deref(),
        &s.public_pricing,
        unix_time_ms(),
    );
    view.local_visible = local_visible;
    view.source_catalog = source_catalog;
    view.refreshing = metadata.is_some_and(|m| refreshing(m.status()))
        || pricing.is_some_and(|p| refreshing(p.status()));
    Ok(http::success(view))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelReference<'a> {
    model: &'a str,
    local_visible: Option<bool>,
    metadata: Option<ModelDetails<'a>>,
    metadata_stale: bool,
    prices: Vec<Schedule>,
    image: Option<ImageModelPrice>,
    pricing_stale: bool,
    official: Option<Official<'a>>,
    refreshing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_catalog: Option<SourceReference>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Observation {
    observed_at_ms: u64,
    expires_at_ms: u64,
    details: ObservedDetails,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceReference {
    source_id: Uuid,
    observed_at_ms: u64,
    expires_at_ms: u64,
    endpoints: BTreeMap<WireApi, Endpoint>,
    prices: Vec<Schedule>,
}

fn source_reference(source_id: Uuid, value: Value) -> Option<SourceReference> {
    let row: Observation = serde_json::from_value(value).ok()?;
    if row.observed_at_ms >= row.expires_at_ms || !row.details.valid() {
        return None;
    }
    Some(SourceReference {
        source_id,
        observed_at_ms: row.observed_at_ms,
        expires_at_ms: row.expires_at_ms,
        endpoints: row.details.endpoints,
        prices: row
            .details
            .price
            .map_or_else(Vec::new, |price| schedules(*price)),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelDetails<'a> {
    source_model_id: &'a str,
    capabilities: &'a ModelCapabilities,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Official<'a> {
    input: Rate,
    cached: Option<Rate>,
    output: Rate,
    source: &'a str,
    expires_at_s: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Schedule {
    tier: &'static str,
    above_input_tokens: u64,
    rates: TokenRateSet,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReferenceKind {
    Official,
    Catalog,
    CachedCatalog,
}

#[derive(Serialize)]
struct ReferenceRates {
    kind: ReferenceKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_kind: Option<ReferenceKind>,
    rates: ReferenceRateSet,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceRateSet {
    #[serde(flatten)]
    base: Prices<Option<Rate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_5m: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_1h: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_30m: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_12h: Option<Rate>,
}

pub(super) fn add_layout_prices(
    layout: &mut Value,
    catalogs: Option<&Catalogs>,
    verified: &PublicPricing,
    now_ms: u64,
) {
    let Some(rows) = layout.get_mut("items").and_then(Value::as_array_mut) else {
        return;
    };
    let pricing = catalogs
        .and_then(|c| c.pricing.as_ref())
        .map(PricingCatalogLoader::snapshot);
    project_layout_prices(rows, pricing.as_deref(), verified, now_ms);
}

fn project_layout_prices(
    rows: &mut [Value],
    pricing: Option<&PricingCatalog>,
    verified: &PublicPricing,
    now_ms: u64,
) {
    for row in rows {
        let Some(model) = row.get("model").and_then(Value::as_str) else {
            continue;
        };
        let scope = if row.pointer("/local/only").and_then(Value::as_bool) == Some(true) {
            Scope::Accounts
        } else {
            Scope::Api
        };
        if let Some(reference) = base_reference(model, scope, pricing, verified, now_ms) {
            row["reference"] = json!(reference);
        }
    }
}

fn base_reference(
    model: &str,
    scope: Scope,
    pricing: Option<&PricingCatalog>,
    verified: &PublicPricing,
    now_ms: u64,
) -> Option<ReferenceRates> {
    let official = verified.reference(model, now_ms / 1000);
    let base = pricing
        .and_then(|catalog| text_quote(catalog, model, scope))
        .map_or(TokenRateSet::EMPTY, |quote| {
            quote.rates_for(UsagePriceClass::Standard, UsageContextBand::Base)
        });
    if official.is_none() && base.is_empty() {
        return None;
    }
    let catalog_kind = || {
        if pricing.is_some_and(|catalog| pricing_stale(catalog, now_ms)) {
            ReferenceKind::CachedCatalog
        } else {
            ReferenceKind::Catalog
        }
    };
    let base_rates = match official {
        Some(price) => Prices {
            input: Some(price.input),
            cached: price.cached,
            output: Some(price.output),
        },
        None => Prices {
            input: base.input.map(Rate::from_micro_usd),
            cached: base.cache_read.map(Rate::from_micro_usd),
            output: base.output.map(Rate::from_micro_usd),
        },
    };
    Some(ReferenceRates {
        kind: if official.is_some() {
            ReferenceKind::Official
        } else {
            catalog_kind()
        },
        // Verified retail references only certify input, output and cache read.
        cache_write_kind: (official.is_some()
            && [
                base.cache_write,
                base.cache_write_5m,
                base.cache_write_1h,
                base.cache_write_30m,
                base.cache_write_12h,
            ]
            .iter()
            .any(Option::is_some))
        .then(catalog_kind),
        rates: ReferenceRateSet {
            base: base_rates,
            cache_write: base.cache_write.map(Rate::from_micro_usd),
            cache_write_5m: base.cache_write_5m.map(Rate::from_micro_usd),
            cache_write_1h: base.cache_write_1h.map(Rate::from_micro_usd),
            cache_write_30m: base.cache_write_30m.map(Rate::from_micro_usd),
            cache_write_12h: base.cache_write_12h.map(Rate::from_micro_usd),
        },
    })
}

fn text_quote(pricing: &PricingCatalog, model: &str, scope: Scope) -> Option<TokenPrice> {
    if scope == Scope::Accounts {
        PricingContext::default()
            .candidate_price(pricing, "account", "", Some(model))
            .quote
    } else {
        pricing.resolve_source(model, None, None, None, None).quote
    }
}

fn pricing_stale(catalog: &PricingCatalog, now_ms: u64) -> bool {
    catalog.stale
        || catalog
            .fetched_at_ms
            .is_some_and(|fetched| now_ms.saturating_sub(fetched) >= DEFAULT_CATALOG_MAX_AGE_MS)
}

pub(crate) struct RetailReference<'a> {
    pub(crate) input: Rate,
    pub(super) cached: Option<Rate>,
    pub(crate) output: Rate,
    pub(crate) bands: Vec<ReferenceBand>,
    pub(super) expires_at_s: u64,
    pub(crate) source: Option<&'a str>,
}

// Resolve one snapshot per response, never one catalog load per model.
pub(crate) struct RetailReferences<'a> {
    pub(crate) official: &'a PublicPricing,
    pub(crate) catalog: Option<Arc<PricingCatalog>>,
    pub(crate) now: u64,
}

impl<'a> RetailReferences<'a> {
    pub(crate) fn snapshot(s: &'a http::StateData, include_catalog: bool, now: u64) -> Self {
        let catalog = s
            .auth
            .as_ref()
            .filter(|_| include_catalog)
            .and_then(|admin| admin.model_reference.as_ref())
            .and_then(|catalogs| catalogs.pricing.as_ref())
            .map(PricingCatalogLoader::snapshot);
        Self {
            official: &s.public_pricing,
            catalog,
            now,
        }
    }

    pub(crate) fn get(&self, model: &str) -> Option<RetailReference<'a>> {
        // An expired operator reference must not silently switch to another feed.
        if self.official.official.contains_key(model) {
            let price = self.official.reference(model, self.now)?;
            return Some(RetailReference {
                input: price.input,
                cached: price.cached,
                output: price.output,
                bands: price.bands.clone(),
                expires_at_s: price.expires_at_s,
                source: Some(&price.source),
            });
        }
        catalog_reference(self.catalog.as_deref()?, model, self.now)
    }
}

// Unlike editor hints, retail drafts and comparisons require current exact
// standard rates, never an inferred price or an account estimate.
fn catalog_reference(
    catalog: &PricingCatalog,
    model: &str,
    now_s: u64,
) -> Option<RetailReference<'static>> {
    let fetched = catalog.fetched_at_ms?;
    let expires = fetched.checked_add(DEFAULT_CATALOG_MAX_AGE_MS)? / 1000;
    if catalog.stale || fetched / 1000 > now_s || expires <= now_s {
        return None;
    }
    let price = catalog.resolve_source(model, None, None, None, None);
    if price.source != PriceSource::LiteLlmExact {
        return None;
    }
    let quote = price.quote?;
    let rates = quote.rates_for(UsagePriceClass::Standard, UsageContextBand::Base);
    let input = Rate::from_micro_usd(rates.input?);
    let output = Rate::from_micro_usd(rates.output?);
    let cached = rates.cache_read.map(Rate::from_micro_usd);
    if !(Prices {
        input: Some(input),
        output: Some(output),
        cached,
    })
    .valid()
    {
        return None;
    }
    let mut bands = Vec::new();
    for (after, schedule) in quote.context_rates() {
        if schedule.standard.is_empty() {
            continue;
        }
        // Resolve partial overrides against the standard base, not the previous band.
        let band = UsageContextBand::from_input_tokens(Some(after + 1));
        let rates = quote.rates_for(UsagePriceClass::Standard, band);
        bands.push(ReferenceBand {
            after,
            input: Rate::from_micro_usd(rates.input?),
            output: Rate::from_micro_usd(rates.output?),
        });
    }
    Some(RetailReference {
        input,
        output,
        cached,
        bands,
        expires_at_s: expires,
        source: None,
    })
}

fn view<'a>(
    query: &'a ModelQuery,
    metadata: Option<&'a ModelMetadataCatalog>,
    pricing: Option<&PricingCatalog>,
    verified: &'a PublicPricing,
    now_ms: u64,
) -> ModelReference<'a> {
    let model = &query.model;
    let accounts = query.scope == Scope::Accounts;
    let (quote, image) = pricing.map_or((None, None), |pricing| {
        let (image, _) = pricing.resolve_image(model, accounts, None, accounts.then_some("openai"));
        (text_quote(pricing, model, query.scope), image)
    });
    ModelReference {
        model,
        local_visible: None,
        metadata: metadata
            .and_then(|catalog| catalog.resolve(model))
            .map(|reference| ModelDetails {
                source_model_id: &reference.source_model_id,
                capabilities: &reference.capabilities,
            }),
        metadata_stale: metadata.is_some_and(|catalog| catalog.stale),
        prices: quote.map_or_else(Vec::new, schedules),
        image,
        pricing_stale: pricing.is_some_and(|catalog| pricing_stale(catalog, now_ms)),
        official: verified
            .reference(model, now_ms / 1000)
            .map(|price| Official {
                input: price.input,
                cached: price.cached,
                output: price.output,
                source: &price.source,
                expires_at_s: price.expires_at_s,
            }),
        refreshing: false,
        source_catalog: None,
    }
}

fn schedules(quote: TokenPrice) -> Vec<Schedule> {
    use UsagePriceClass::{Flex, Priority, Standard, Ultrafast};
    let mut rows = Vec::new();
    for class in [Standard, Flex, Priority, Ultrafast] {
        let mut add = |above_input_tokens, rates: TokenRateSet| {
            if !rates.is_empty() {
                rows.push(Schedule {
                    tier: class.as_label(),
                    above_input_tokens,
                    rates,
                });
            }
        };
        add(0, quote.rates_for(class, UsageContextBand::Base));
        for (threshold, band) in quote.context_rates() {
            if !band.rates_for(class).is_empty() {
                let band = UsageContextBand::from_input_tokens(Some(threshold + 1));
                add(threshold, quote.rates_for(class, band));
            }
        }
    }
    rows
}
