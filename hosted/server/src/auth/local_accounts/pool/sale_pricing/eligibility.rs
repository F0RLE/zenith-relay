use super::super::{Account, MemberStatuses, Pool, has_models, supply::Bridge};
use super::{
    AccountView, PricingCatalog, SalePriceTier, Store, bands, http, invalid, member_rules,
    model_id_key, now_ms, reference,
};
use crate::auth::local_accounts::display_label;
use serde::Serialize;
use zenith_relay_core::{
    is_valid_model_id,
    scheduler::{ModelReadiness, account_member_key},
};

pub(super) fn requested_model(query: &str) -> http::ResponseResult<String> {
    if query.len() > 1024 {
        return Err(invalid().into());
    }
    let mut fields = url::form_urlencoded::parse(query.as_bytes());
    let (name, value) = fields.next().ok_or_else(invalid)?;
    if name != "model"
        || fields.next().is_some()
        || !is_valid_model_id(&value)
        || value.contains('*')
    {
        return Err(invalid().into());
    }
    Ok(value.into_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Block {
    Disabled,
    SignIn,
    Paused,
    Excluded,
    Quota,
    Waiting,
    Unavailable,
    #[serde(rename = "waiting")]
    Busy,
    Unsupported,
    NotConfigured,
    Unpriced,
}

// Membership is distinct from readiness: a missing grant or occupied slot
// must not authorize a paid substitute.
pub(super) fn configuration<'a>(
    store: &'a Store,
    row: &'a Account,
) -> impl Fn(&str) -> Option<Block> + 'a {
    let selected = store.auth.account(row.method)
        && row.trash.is_none()
        && row.operating.in_pool
        && has_models(row)
        && store.is_selected(row.id);
    move |key| {
        if !store
            .model_order
            .enabled_models
            .as_ref()
            .is_some_and(|models| models.contains(key))
        {
            return Some(Block::Disabled);
        }
        if !selected {
            return Some(Block::Unavailable);
        }
        member_block(row, key)
    }
}

pub(super) fn member_block(row: &Account, key: &str) -> Option<Block> {
    let op = &row.operating;
    if !op.enabled || op.member_rules.draining {
        return Some(Block::Paused);
    }
    if !member_rules::allowed(row, key)
        || !op.allowed_models.is_empty()
            && !op.allowed_models.iter().any(|id| model_id_key(id) == key)
    {
        return Some(Block::Excluded);
    }
    None
}

// The switch reports the same eligibility decision used for dispatch and lease renewal.
pub(super) fn block(
    store: &Store,
    row: &Account,
    key: &str,
    runtime: &MemberStatuses,
    now: u64,
) -> Option<Block> {
    let configuration = configuration(store, row);
    configuration(key).or_else(|| {
        let readiness = readiness(row, runtime, now);
        readiness(key)
    })
}

pub(super) fn readiness<'a>(
    row: &Account,
    runtime: &'a MemberStatuses,
    now: u64,
) -> impl Fn(&str) -> Option<Block> + 'a {
    let op = &row.operating;
    let sign_in = row.needs_sign_in(now);
    let entry = runtime.get(&account_member_key(&op.binding.to_string()));
    move |key| {
        if sign_in {
            return Some(Block::SignIn);
        }
        let Some(entry) = entry else {
            return Some(Block::Unavailable);
        };
        match entry.model_readiness(key, now) {
            ModelReadiness::Ready => None,
            ModelReadiness::Quota => Some(Block::Quota),
            ModelReadiness::Retry => Some(Block::Waiting),
            ModelReadiness::Busy => Some(Block::Busy),
            ModelReadiness::Unavailable => Some(Block::Unavailable),
        }
    }
}

pub(super) fn quotes<'a>(
    pool: &Pool,
    store: &'a Store,
    runtime: &MemberStatuses,
    model: &str,
    group: &str,
    pricing: Option<&PricingCatalog>,
) -> Vec<AccountView<'a>> {
    let key = model_id_key(model);
    let now = now_ms();
    let fallback = store.model_order.sale_discounts.for_model(&key, group);
    let quote = reference(pricing, model);
    let per_image = pool.supply.is_some() && crate::inference::images::account::image_id(model);
    bands::members(store)
        .filter_map(|row| {
            if !member_rules::models(row).any(|id| model_id_key(id) == key) {
                return None;
            }
            let rules = &row.operating.member_rules;
            let base = bands::MemberBase::new(&rules.sale_pricing, &key, quote);
            let reason = block(store, row, &key, runtime, now);
            if per_image {
                let price = store.model_order.image_prices.get(model).copied();
                let blocked = reason.or_else(|| price.is_none().then_some(Block::Unpriced));
                return Some(AccountView {
                    id: row.id,
                    label: display_label(&row.label),
                    subscription: row.observed_plan().or(row.plan.as_deref()),
                    allowed: member_rules::allowed(row, &key),
                    settings: member_rules::settings(row),
                    available: blocked.is_none(),
                    supply_configured: member_block(row, &key).is_none(),
                    supply_block: blocked,
                    supply: None,
                    image_price_micro_usd: price,
                    discount_bps: None,
                    rates: Default::default(),
                    inherited: None,
                });
            }
            let adapter = if !Bridge::supports(row, model) {
                Err(Block::Unsupported)
            } else {
                pool.supply.as_ref().ok_or(Block::NotConfigured)
            };
            // Like the summary, count configured members even before publication.
            // A transient wait or a missing price never implies an empty pool.
            let supply_configured = adapter.is_ok() && member_block(row, &key).is_none();
            let proposal = adapter.and_then(|bridge| {
                if let Some(reason) = reason {
                    return Err(reason);
                }
                bridge
                    .proposal(store, row, model, group, pricing)
                    .ok_or(Block::Unpriced)
            });
            Some(AccountView {
                id: row.id,
                label: display_label(&row.label),
                subscription: row.observed_plan().or(row.plan.as_deref()),
                allowed: member_rules::allowed(row, &key),
                settings: member_rules::settings(row),
                available: reason.is_none(),
                supply_configured,
                supply_block: proposal.as_ref().err().copied(),
                supply: proposal.ok(),
                image_price_micro_usd: None,
                discount_bps: base.discount_bps.or(fallback.discount_bps),
                rates: rules.sale_pricing.rates(
                    &fallback,
                    model,
                    quote,
                    SalePriceTier::Standard,
                    0,
                ),
                inherited: base.inherited,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::local_accounts::{
        pool::{
            can_dispatch,
            tests::{MODEL, account, native_account},
        },
        store::fixture_store,
    };
    use std::sync::{Arc, Mutex};
    use zenith_relay_core::{
        accounts::{AccountAuthState, ReauthReason},
        providers::chatgpt::OAuthClientKind,
    };

    fn fixture_bridge() -> Bridge {
        let db = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(Default::default());
        Bridge::new(
            db,
            "https://localhost:1443".into(),
            "127.0.0.1:12345".parse().unwrap(),
        )
    }

    #[test]
    fn only_a_single_exact_model_is_accepted() {
        assert_eq!(requested_model("model=a%2Fb").unwrap(), "a/b");
        for bad in [
            "model=",
            "group=openai",
            "model=x&model=y",
            "model=x&group=b",
            "model=*",
        ] {
            assert!(requested_model(bad).is_err());
        }
    }

    #[tokio::test]
    async fn account_text_supply_uses_the_selected_executor_and_model_rules() {
        for method in [
            OAuthClientKind::Codex,
            OAuthClientKind::ExcelBps,
            OAuthClientKind::Siwc,
        ] {
            check_account_text_supply(method).await;
        }
    }

    async fn check_account_text_supply(method: OAuthClientKind) {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = if method == OAuthClientKind::Siwc {
            account(&store)
        } else {
            native_account(
                &store,
                method,
                "fixture",
                "http://fixture.example.test:8080",
            )
        };
        row.operating.in_pool = true;
        row.operating.member_rules.sale_pricing = serde_json::from_value(serde_json::json!({
            "models": {(MODEL): {"tiers": {"standard": {"0":{"input":200000,"cacheRead":0,"output":1000000}}}}}
        })).unwrap();
        store.accounts.push(row);
        store.model_order.enabled_models = Some([MODEL.to_owned()].into());
        let store = Arc::new(Mutex::new(store));
        let pool = Pool::with_supply(store.clone(), Some(fixture_bridge())).unwrap();
        let store = store.lock().unwrap();
        let quote = &quotes(
            &pool,
            &store,
            &pool.member_statuses(),
            MODEL,
            "openai",
            None,
        )[0];
        assert!(quote.allowed && quote.available);
        assert!(quote.supply_configured && quote.supply.is_some());
        assert_eq!(quote.supply_block, None);
        assert!(Bridge::supports(&store.accounts[0], MODEL));
        assert!(!Bridge::supports(
            &store.accounts[0],
            "gpt-image-2.6-sunburst"
        ));
        let summary = serde_json::to_value(super::super::summary(&store, None, true)).unwrap();
        assert_eq!(summary["bands"][MODEL]["account_supply"], true);
        let view = serde_json::to_value(quote).unwrap();
        assert!(view.get("method").is_none());
        assert_eq!(view["supply"]["protocol"], "responses");
        assert_eq!(view["rates"]["input"], 200000);
    }

    #[tokio::test]
    async fn a_cached_ready_member_cannot_outlive_its_access_only_grant() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        let expiry = row.expires_at_ms().unwrap();
        store.model_order.enabled_models = Some([MODEL.to_owned()].into());
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let pool = Pool::new(store.clone()).unwrap();
        let runtime = pool.member_statuses();
        let mut store = store.lock().unwrap();
        let row = &mut store.accounts[0];
        assert_eq!(readiness(row, &runtime, expiry - 1)(MODEL), None);
        assert_eq!(readiness(row, &runtime, expiry)(MODEL), Some(Block::SignIn));
        assert!(!can_dispatch(row, expiry));
        row.credential.as_mut().unwrap().refresh = Some("synthetic-refresh".into());
        assert_eq!(readiness(row, &runtime, expiry)(MODEL), None);
        assert!(can_dispatch(row, expiry));
    }

    #[tokio::test]
    async fn roster_reuses_the_member_without_sharing_model_readiness() {
        use super::super::{Membership, membership};
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        row.operating.models = Some(
            [MODEL, "cooling", "excluded", "off"]
                .map(String::from)
                .into(),
        );
        row.operating
            .member_rules
            .excluded_models
            .insert("excluded".into());
        store.model_order.enabled_models =
            Some([MODEL, "cooling", "excluded"].map(String::from).into());
        let binding = row.operating.binding.to_string();
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let pool = Pool::new(store.clone()).unwrap();
        let now = now_ms();
        assert!(
            pool.runtime()
                .set_candidate_cooldown(&binding, "cooling", now + 60_000)
        );
        let runtime = pool.member_statuses();
        let store = store.lock().unwrap();
        let row = &store.accounts[0];
        let state = membership(&store, row, &runtime, now);
        assert!(matches!(state("cooling"), Membership::Unavailable));
        assert!(matches!(state("excluded"), Membership::Absent));
        assert!(matches!(state(MODEL), Membership::Ready));
        assert!(matches!(state("off"), Membership::Absent));
        assert!(matches!(state("cooling"), Membership::Unavailable));
        assert_eq!(
            block(&store, row, "cooling", &runtime, now),
            Some(Block::Waiting)
        );
        assert_eq!(block(&store, row, MODEL, &runtime, now), None);
    }

    #[tokio::test]
    async fn only_enabled_eligible_models_get_their_saved_offer() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        row.operating.models = Some(vec![MODEL.into(), "second".into(), "excluded".into()]);
        row.operating
            .member_rules
            .excluded_models
            .insert("excluded".into());
        row.operating.member_rules.sale_pricing = serde_json::from_value(serde_json::json!({
            "models": {(MODEL): {"tiers": {"standard": {"0":{"input":200000,"cacheRead":0,"output":1000000}}}}}
        })).unwrap();
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let pool = Pool::with_supply(store.clone(), Some(fixture_bridge())).unwrap();
        let mut store = store.lock().unwrap();
        let runtime = pool.member_statuses();
        let disabled = &quotes(&pool, &store, &runtime, MODEL, "openai", None)[0];
        assert_eq!(disabled.supply_block, Some(Block::Disabled));
        assert!(disabled.allowed && disabled.supply_configured && !disabled.available);
        let settings = serde_json::to_value(&disabled.settings).unwrap();
        let op = &store.accounts[0].operating;
        assert_eq!(settings["revision"], op.revision.to_string());
        assert_eq!(
            settings["rules_revision"],
            op.member_rules.revision.to_string()
        );
        assert!(!quotes(&pool, &store, &runtime, "excluded", "openai", None)[0].allowed);
        store.model_order.enabled_models =
            Some([MODEL, "second", "excluded"].map(String::from).into());
        let offer =
            serde_json::to_value(&quotes(&pool, &store, &runtime, MODEL, "openai", None)[0])
                .unwrap();
        assert_eq!(offer["supply_configured"], true);
        assert_eq!(offer["supply"]["protocol"], "responses");
        assert_eq!(offer["supply"]["terms"]["input"], "0.200000000000");
        assert_eq!(offer["supply"]["terms"]["cached"], "0.000000000000");
        let check = |store: &Store, model: &str, configured, expected| {
            let row = &quotes(&pool, store, &runtime, model, "openai", None)[0];
            assert!(row.supply.is_none());
            assert_eq!(row.supply_block, Some(expected));
            assert_eq!(row.supply_configured, configured);
        };
        check(&store, "second", true, Block::Unpriced);
        check(&store, "excluded", false, Block::Excluded);
        check(&store, &MODEL.to_uppercase(), false, Block::Unsupported);
        store.accounts[0].operating.auth =
            AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
        check(&store, MODEL, true, Block::SignIn);
        store.accounts[0].operating.enabled = false;
        check(&store, MODEL, false, Block::Paused);
    }
}
