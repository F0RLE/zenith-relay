mod bands;
mod eligibility;
pub(super) fn configured(store: &Store, row: &super::Account, key: &str) -> bool {
    let configuration = eligibility::configuration(store, row);
    configuration(key).is_none()
}

use super::super::store::SaleDiscounts;
use super::{
    App, Store, authorize, catalog, changed, http, invalid, member_rules, now_ms, operations,
    storage_error,
};
use crate::auth::catalog::display_order;
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zenith_relay_core::{
    MAX_MODEL_LIST_LEN, model_id_key,
    pricing::{
        DEFAULT_CATALOG_MAX_AGE_MS, PoolSaleDiscounts, PricingCatalog, PricingCatalogLoader,
        SalePriceTier, TokenPrice, TokenRateSet,
    },
};

#[derive(Serialize)]
struct AccountView<'a> {
    id: Uuid,
    label: std::borrow::Cow<'a, str>,
    subscription: Option<&'a str>,
    available: bool,
    // A configured source retains precedence during a temporary outage.
    supply_configured: bool,
    // The member switch is independent of global publication and runtime readiness.
    allowed: bool,
    settings: member_rules::Settings,
    #[serde(skip_serializing_if = "Option::is_none")]
    supply: Option<super::supply::Proposal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    supply_block: Option<eligibility::Block>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_price_micro_usd: Option<u64>,
    discount_bps: Option<u16>,
    rates: TokenRateSet,
    #[serde(skip_serializing_if = "Option::is_none")]
    inherited: Option<TokenRateSet>,
}

#[derive(Serialize)]
struct View<'a> {
    revision: Uuid,
    discounts: &'a SaleDiscounts,
    accounts: Vec<AccountView<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bands: Option<bands::Bands>,
}

pub(super) fn reference(pricing: Option<&PricingCatalog>, model: &str) -> Option<TokenPrice> {
    pricing?.resolve_account(model, Some("openai")).quote
}

pub(super) fn fresh(pricing: Option<&PricingCatalog>, now: u64) -> bool {
    pricing.is_some_and(|catalog| {
        !catalog.stale
            && catalog
                .fetched_at_ms
                .and_then(|at| now.checked_sub(at))
                .is_some_and(|age| age < DEFAULT_CATALOG_MAX_AGE_MS)
    })
}

fn summary<'a>(store: &'a Store, pricing: Option<&PricingCatalog>, has_bridge: bool) -> View<'a> {
    View {
        revision: store.model_order.revision,
        discounts: &store.model_order.sale_discounts,
        accounts: Vec::new(),
        bands: Some(bands::summarize(
            store,
            has_bridge,
            fresh(pricing, now_ms()),
            |model| reference(pricing, model),
        )),
    }
}

pub(super) type Groups = std::collections::HashMap<String, String>;

// A model with both a paid and a local route takes its publisher from the
// unified catalog. Only bind local IDs, never API-only rows or display names.
fn local_groups(layout: &serde_json::Value) -> http::ResponseResult<Groups> {
    let items = layout["items"].as_array().ok_or_else(storage_error)?;
    let mut groups = Groups::new();
    for item in items {
        let Some(local) = item.get("local") else {
            continue;
        };
        let key = model_id_key(local["model"].as_str().ok_or_else(storage_error)?);
        let group = match item.get("publisher") {
            Some(serde_json::Value::Null) => "other",
            Some(serde_json::Value::String(id)) => id.as_str(),
            _ => return Err(storage_error().into()),
        };
        if groups.insert(key, group.to_owned()).is_some() {
            return Err(storage_error().into());
        }
    }
    Ok(groups)
}

pub(super) async fn groups(s: &App, headers: &HeaderMap) -> http::ResponseResult<Groups> {
    local_groups(&display_order::read_layout(s, headers, None).await?)
}

pub(super) async fn projected_groups<'e>(
    db: impl sqlx::PgExecutor<'e>,
    s: &App,
    tag: &ring::hmac::Tag,
    catalog: &serde_json::Value,
) -> http::ResponseResult<Groups> {
    let view = crate::db::owner_model_display_order(db, &s.origin, tag.as_ref(), catalog).await;
    local_groups(&crate::auth::projection::required(view)?)
}

pub(super) fn available(
    store: &Store,
    row: &super::Account,
    key: &str,
    runtime: &std::collections::HashMap<String, zenith_relay_core::CandidateRuntimeSnapshot>,
    now: u64,
) -> bool {
    eligibility::block(store, row, key, runtime, now).is_none()
}

pub(super) enum Membership {
    Absent,
    Unavailable,
    Busy,
    Ready,
}

// An authenticated pool addition can bind a priced route during a temporary
// wait. This never grants readiness, and is not used for the first listing.
pub(super) fn can_bind(
    store: &Store,
    row: &super::Account,
    key: &str,
    runtime: &std::collections::HashMap<String, zenith_relay_core::CandidateRuntimeSnapshot>,
    now: u64,
) -> bool {
    use eligibility::Block;
    match eligibility::block(store, row, key, runtime, now) {
        None => true,
        Some(Block::Busy | Block::Waiting | Block::Quota) => super::can_admit(row, now),
        _ => false,
    }
}

// Resolve the selected connection and its physical status once per roster
// member. Model rules and cooldowns are still checked for each individual ID.
pub(super) fn membership<'a>(
    store: &'a Store,
    row: &'a super::Account,
    runtime: &'a super::MemberStatuses,
    now: u64,
) -> impl Fn(&str) -> Membership + 'a {
    let configuration = eligibility::configuration(store, row);
    let readiness = eligibility::readiness(row, runtime, now);
    move |key| {
        if configuration(key).is_some() {
            return Membership::Absent;
        }
        match readiness(key) {
            Some(eligibility::Block::Busy) => Membership::Busy,
            Some(_) => Membership::Unavailable,
            None => Membership::Ready,
        }
    }
}

impl SaleDiscounts {
    // Resolve only the current model before passing the fallback to shared
    // account pricing. Account overrides and manual rates still win there.
    pub(super) fn for_model(&self, key: &str, group: &str) -> PoolSaleDiscounts {
        PoolSaleDiscounts {
            discount_bps: self
                .models
                .get(key)
                .or_else(|| self.groups.get(group))
                .copied(),
            ..Default::default()
        }
    }
}

pub(in crate::auth::local_accounts) async fn read(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, false).await?;
    let pricing = workspace
        .pool
        .model_reference
        .pricing
        .as_ref()
        .map(PricingCatalogLoader::snapshot);
    let Some(query) = query.filter(|q| !q.is_empty()) else {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        return Ok(http::success(summary(
            &store,
            pricing.as_deref(),
            workspace.pool.supply.is_some(),
        )));
    };
    let model = eligibility::requested_model(&query)?;
    let groups = groups(&s, &headers).await?;
    let group = groups.get(&model_id_key(&model)).ok_or_else(changed)?;
    workspace.with_member_view(
        zenith_relay_core::GatewayRuntime::candidate_runtime_statuses,
        |store, runtime| {
            let accounts = eligibility::quotes(
                &workspace.pool,
                store,
                runtime,
                &model,
                group,
                pricing.as_deref(),
            );
            Ok(http::success(View {
                revision: store.model_order.revision,
                discounts: &store.model_order.sale_discounts,
                accounts,
                bands: None,
            }))
        },
    )
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scope {
    Group(String),
    Model(String),
}

impl Scope {
    pub(super) fn includes(&self, key: &str, group: &str) -> bool {
        match self {
            Self::Group(id) => id == group,
            Self::Model(id) => id == key,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct Change {
    operation_id: Option<Uuid>,
    expected_revision: Uuid,
    scope: Scope,
    // Require explicit null to clear. An omitted field is not a reset.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    discount_bps: Option<u16>,
}

impl Change {
    fn apply(&self, store: &Store, groups: &Groups) -> http::ResponseResult<SaleDiscounts> {
        if self.expected_revision != store.model_order.revision {
            return Err(changed().into());
        }
        if self.discount_bps.is_some_and(|bps| bps > 10_000) {
            return Err(invalid().into());
        }
        let known = catalog::known_models(store);
        let mut next = store.model_order.sale_discounts.clone();
        let (map, key) = match &self.scope {
            Scope::Model(key) if known.contains(key) && groups.contains_key(key) => {
                (&mut next.models, key)
            }
            Scope::Group(id) if known.iter().any(|key| groups.get(key) == Some(id)) => {
                (&mut next.groups, id)
            }
            _ => return Err(invalid().into()),
        };
        if let Some(discount) = self.discount_bps {
            map.insert(key.clone(), discount);
            if map.len() > MAX_MODEL_LIST_LEN {
                return Err(invalid().into());
            }
        } else {
            map.remove(key);
        }
        Ok(next)
    }
}

pub(in crate::auth::local_accounts) async fn estimate(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Change>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, true).await?;
    let groups = groups(&s, &headers).await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    let next = input.apply(&store, &groups)?;
    let (count, previous, proposed) =
        workspace
            .pool
            .economics
            .compare_discounts(&store, &groups, &input.scope, &next, now_ms());
    Ok(http::success(serde_json::json!({
        "count": count, "previous": previous.to_string(), "proposed": proposed.to_string(),
    })))
}

pub(in crate::auth::local_accounts) async fn save(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Change>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let identity = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        operations::Identity::new(
            &store,
            input.operation_id,
            (
                "sale-discount",
                input.expected_revision,
                &input.scope,
                input.discount_bps,
            ),
        )?
    };
    let groups = groups(&s, &headers).await?;
    let revision = operations::edit_catalog(&s, &workspace, &tag, identity, move |store| {
        let mut order = store.model_order.clone();
        order.sale_discounts = input.apply(store, &groups)?;
        Ok(operations::CatalogEdit {
            order,
            images: Vec::new(),
            groups: Some(groups),
        })
    })
    .await?;
    let pricing = workspace
        .pool
        .model_reference
        .pricing
        .as_ref()
        .map(PricingCatalogLoader::snapshot);
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    if store.model_order.revision != revision {
        return Err(changed().into());
    }
    Ok(http::success(summary(
        &store,
        pricing.as_deref(),
        workspace.pool.supply.is_some(),
    )))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{MODEL, account};
    use super::*;
    use crate::auth::local_accounts::store::fixture_store;
    use serde_json::json;

    #[test]
    fn list_gives_the_same_catalog_base_as_the_saved_account_quote_without_usage() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        store.accounts.push(row);
        store
            .model_order
            .sale_discounts
            .groups
            .insert("openai".into(), 9700);
        let pricing = PricingCatalog::from_litellm_payload(&json!({
            (format!("openai/{MODEL}")): {
                "litellm_provider": "openai", "input_cost_per_token": 8e-6, "output_cost_per_token": 40e-6,
                "cache_read_input_token_cost": 4e-7, "cache_creation_input_token_cost": 10e-6
            }
        }), None, Some(now_ms()), false).unwrap();
        let view = summary(&store, Some(&pricing), true);
        let private = serde_json::to_value(summary(&store, Some(&pricing), false)).unwrap();
        assert!(private["bands"][MODEL].get("catalog").is_none());
        assert_eq!(private["bands"][MODEL]["account_supply"], false);
        let list = serde_json::to_value(&view).unwrap();
        assert_eq!(list["discounts"]["groups"]["openai"], 9700);
        assert_eq!(
            list["bands"][MODEL],
            json!({
                "account_supply": true,
                "catalog": {"input":8000000, "output":40000000, "cacheRead":400000, "cacheWrite":10000000},
                "inherited": {"input":8000000, "output":40000000, "cacheRead":400000, "cacheWrite":10000000},
                "minimum": {}, "maximum": {}
            })
        );
        let rates = store.accounts[0].operating.member_rules.sale_pricing.rates(
            &view.discounts.for_model(MODEL, "openai"),
            MODEL,
            reference(Some(&pricing), MODEL),
            SalePriceTier::Standard,
            0,
        );
        assert_eq!(
            serde_json::to_value(rates).unwrap(),
            json!({
                "input": 240000, "output": 1200000, "cacheRead": 12000, "cacheWrite": 300000
            })
        );
    }

    #[test]
    fn list_keeps_only_inheriting_cells_live_and_summarizes_configured_accounts() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut inherited = account(&store);
        inherited.operating.in_pool = true;
        inherited.operating.member_rules.sale_pricing = serde_json::from_value(json!({
            "models": {(MODEL): {"tiers": {"standard": {"0": {"input": 0}, "128000": {"output": 1}}}}}
        })).unwrap();
        let mut fixed = account(&store);
        fixed.operating.in_pool = true;
        fixed.operating.enabled = false;
        fixed.operating.member_rules.sale_pricing.discount_bps = Some(5000);
        let mut full = account(&store);
        full.operating.in_pool = true;
        full.operating.member_rules.sale_pricing = serde_json::from_value(json!({
            "discountBps": 8000, "models": {(MODEL): {"discountBps": 0}}
        }))
        .unwrap();
        let mut outside = account(&store);
        outside.operating.in_pool = false;
        outside.operating.member_rules.sale_pricing.discount_bps = Some(10000);
        store.accounts = vec![inherited, fixed, full, outside];
        let quote = serde_json::from_value(json!({
            "input": 8000000, "output": 40000000, "cacheRead": 400000, "cacheWrite5m": 10, "cacheWrite1h": 19
        })).unwrap();
        let bands = bands::summarize(&store, true, true, |_| Some(quote));
        assert_eq!(
            serde_json::to_value(&bands).unwrap(),
            json!({(MODEL): {
                "account_supply":true,
                "catalog": {"input":8000000,"output":40000000,"cacheRead":400000,"cacheWrite5m":10,"cacheWrite1h":19},
                "inherited": {"output":40000000,"cacheRead":400000,"cacheWrite5m":10,"cacheWrite1h":19},
                "minimum": {"input":0,"output":20000000,"cacheRead":200000,"cacheWrite5m":5,"cacheWrite1h":10},
                "maximum": {"input":8000000,"output":40000000,"cacheRead":400000,"cacheWrite5m":10,"cacheWrite1h":19}
            }})
        );
        let missing = serde_json::to_value(summary(&store, None, true)).unwrap();
        assert_eq!(missing["accounts"], json!([]));
        assert_eq!(
            missing["bands"][MODEL],
            json!({"account_supply":true, "inherited":{}, "minimum":{"input":0}, "maximum":{"input":0}})
        );
    }

    #[test]
    fn account_discount_follows_catalog_threshold_without_manual_bands() {
        use zenith_relay_core::pricing::{AccountSalePricing, TokenPrice};

        let reference: TokenPrice = serde_json::from_value(json!({
            "input": 10_000_000, "output": 50_000_000, "cacheRead": 1_000_000, "cacheWrite": 12_500_000,
            "above128k": {"standard": {"input": 20_000_000}}
        })).unwrap();
        let discounts: SaleDiscounts =
            serde_json::from_value(json!({"groups": {"openai": 2000}})).unwrap();
        let fallback = discounts.for_model(MODEL, "openai");
        let pricing: AccountSalePricing = serde_json::from_value(json!({
            "models": {(MODEL): {"discountBps": 1250, "tiers": {"standard": {"0": {"input": 0}}}}}
        }))
        .unwrap();
        let quote = |tokens| {
            pricing.rates(
                &fallback,
                MODEL,
                Some(reference),
                SalePriceTier::Standard,
                tokens,
            )
        };
        assert_eq!(quote(128_000).input, Some(0));
        assert_eq!(
            quote(128_001),
            TokenRateSet {
                input: Some(17_500_000),
                output: Some(43_750_000),
                cache_read: Some(875_000),
                cache_write: Some(10_937_500),
                ..TokenRateSet::EMPTY
            }
        );
    }

    #[test]
    fn only_known_groups_and_models_can_change_and_legacy_pool_discount_is_retired() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        row.operating.enabled = false;
        store.accounts.push(row);
        let revision = store.model_order.revision;
        let groups = local_groups(&json!({"items":[
            {"model":"paid-only", "publisher":"api"},
            {"model":"SHARED", "publisher":"openai", "local":{"model":"Shared","only":false}},
            {"model":MODEL, "publisher":null, "local":{"model":MODEL,"only":true}},
        ]}))
        .unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups["shared"], "openai");
        store.model_order.sale_discounts = serde_json::from_value(json!({
            "discountBps": 9900, "models": { (MODEL): 0 },
        }))
        .unwrap();
        let change = |scope, discount_bps| Change {
            operation_id: None,
            expected_revision: revision,
            scope,
            discount_bps,
        };
        let group = || Scope::Group("other".into());
        let discounts = change(group(), Some(1200)).apply(&store, &groups).unwrap();
        assert_eq!(discounts.for_model(MODEL, "other").discount_bps, Some(0));
        assert_eq!(
            discounts.for_model("future", "other").discount_bps,
            Some(1200)
        );
        assert_eq!(discounts.for_model("future", "openai").discount_bps, None);
        assert_eq!(
            serde_json::to_value(&discounts).unwrap(),
            json!({"groups":{"other":1200},"models":{(MODEL):0}})
        );
        store.model_order.sale_discounts = discounts;
        store.save(&store.accounts).unwrap();
        drop(store);
        let mut store = fixture_store(root.path());
        let clear: Change = serde_json::from_value(json!({
            "expected_revision":revision,"scope":{"model":MODEL},"discount_bps":null,
        }))
        .unwrap();
        let inherited = clear.apply(&store, &groups).unwrap();
        assert_eq!(inherited.for_model(MODEL, "other").discount_bps, Some(1200));
        assert!(change(group(), Some(10001)).apply(&store, &groups).is_err());
        assert!(
            change(Scope::Group("unknown".into()), Some(100))
                .apply(&store, &groups)
                .is_err()
        );
        assert!(
            change(Scope::Model("future".into()), Some(100))
                .apply(&store, &groups)
                .is_err()
        );
        assert!(
            serde_json::from_value::<Change>(
                json!({"expected_revision":revision,"discounts":{"discountBps":40}})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<Change>(
                json!({"expected_revision":revision,"scope":{"group":"other"}})
            )
            .is_err()
        );
        store.model_order.revision = Uuid::new_v4();
        assert!(change(group(), None).apply(&store, &groups).is_err());
    }
}
