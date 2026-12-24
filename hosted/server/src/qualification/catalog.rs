//! Background discovery uses the saved route and never claims generation.
use super::{Duration, OutboundPolicy, PgPool, Uuid, Vault};
use crate::inference::SourceBinding;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zenith_relay_core::{
    CapabilityOrigin, CapabilityStatus, DefaultServiceTier, ModelTokenLimits, ProtocolFeature,
    SourceBalanceKind, SourceDiscovery, SourceProviderStats, SourceStatsCurrency, TokenPrice,
    WireApi,
    catalog::{MAX_MODEL_CATALOG_BYTES, canonicalize_known_reasoning_levels},
    is_hosted_model_id,
    providers::{device, openrouter},
    quota::ProviderQuota,
    sources::SourcePlan,
};

#[derive(Deserialize)]
struct Lease {
    lease: Uuid,
    previous_quota: Option<ProviderQuota>,
    #[serde(flatten)]
    supplier: SourceBinding,
}

fn bounded_ids(endpoint: &str, mut ids: Vec<String>) -> Option<Vec<String>> {
    let root = endpoint
        .strip_suffix("/chat/completions")
        .or_else(|| endpoint.strip_suffix("/messages"))
        .unwrap_or(endpoint);
    let limit = if matches!(root, device::API_ROOT | openrouter::API_ROOT) {
        zenith_relay_core::MAX_MODEL_LIST_LEN
    } else {
        128
    };
    ids.retain(|id| is_hosted_model_id(id));
    ids.sort_unstable();
    ids.dedup();
    (ids.len() <= limit).then_some(ids)
}

// The saved observation is deliberately smaller than SourceDiscovery: no
// addresses, labels, raw responses, probe outcomes, manual rules or secrets.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Box<TokenPrice>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub endpoints: BTreeMap<WireApi, Endpoint>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Endpoint {
    status: CapabilityStatus,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    features: BTreeMap<ProtocolFeature, CapabilityStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_limits: Option<ModelTokenLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_tiers: Option<Vec<DefaultServiceTier>>,
}

impl ModelDetails {
    pub(crate) fn valid(&self) -> bool {
        self.price.as_deref().is_none_or(|price| price.is_valid())
            && self.endpoints.values().all(|endpoint| {
                endpoint.status != CapabilityStatus::Confirmed
                    && !endpoint
                        .features
                        .values()
                        .any(|s| *s == CapabilityStatus::Confirmed)
                    && endpoint.reasoning_efforts
                        == canonicalize_known_reasoning_levels(&endpoint.reasoning_efforts)
                    && endpoint.token_limits.is_none_or(ModelTokenLimits::is_valid)
                    && endpoint.service_tiers.as_ref().is_none_or(|tiers| {
                        tiers
                            .iter()
                            .enumerate()
                            .all(|(i, tier)| !tiers[..i].contains(tier))
                    })
            })
    }
}

struct Snapshot {
    ids: Vec<String>,
    details: String,
    balance: Option<Observation>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Observation {
    Monetary(Balance),
    Included {
        #[serde(skip_serializing_if = "Option::is_none")]
        subscription_quota: Option<ProviderQuota>,
        #[serde(skip_serializing_if = "Option::is_none")]
        subscription_plan: Option<SourcePlan>,
    },
}

fn observe_funds(
    stats: SourceProviderStats,
    previous: Option<&ProviderQuota>,
    now: u64,
) -> Option<Observation> {
    use zenith_relay_core::{SourceStatsProvider, SourceStatsStatus};
    if stats.status != SourceStatsStatus::Available {
        return None;
    }
    if !matches!(
        stats.provider,
        SourceStatsProvider::KimiCode
            | SourceStatsProvider::MinimaxPlan
            | SourceStatsProvider::Antigravity
            | SourceStatsProvider::GoogleUltra
            | SourceStatsProvider::Devin
    ) {
        return balance(stats).map(Observation::Monetary);
    }
    // Use the same partial-window merge as Desktop. Never refresh the age
    // of a missing bucket or a failed read. Only the lease can supply history.
    let previous = previous.map(|quota| {
        let mut old = SourceProviderStats::empty(stats.provider, SourceStatsStatus::Available);
        old.balance_kind = SourceBalanceKind::Subscription;
        old.as_of_ms = Some(quota.observed_at_ms);
        old.quota_windows.clone_from(&quota.windows);
        old
    });
    // The SQL claim deadline is exclusive (observedAtMs + 900000).
    let stats = stats.observed_with_ttl(previous.as_ref(), now, 900_000 - 1);
    if stats.stale || stats.balance_kind != SourceBalanceKind::Subscription {
        return None;
    }
    let subscription_quota = stats.subscription_quota();
    let subscription_plan = stats
        .subscription_plan
        .filter(|_| stats.provider == SourceStatsProvider::Devin);
    (subscription_quota.is_some() || subscription_plan.is_some()).then_some(Observation::Included {
        subscription_quota,
        subscription_plan,
    })
}

/// Narrow projection, not a wallet ledger or a customer spending allowance.
#[derive(Serialize)]
struct Balance {
    kind: SourceBalanceKind,
    currency: SourceStatsCurrency,
    unlimited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_micros: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spent_micros: Option<String>,
}

fn balance(stats: SourceProviderStats) -> Option<Balance> {
    let (currency, remaining, spent) = match stats.amounts.as_slice() {
        [value] => (value.currency, value.balance_micros, value.spent_micros),
        [] if stats.balance_kind == SourceBalanceKind::KeyQuota && stats.balance_unlimited => {
            (SourceStatsCurrency::Usd, None, None)
        }
        _ => return None,
    };
    Some(Balance {
        kind: stats.balance_kind,
        currency,
        unlimited: stats.balance_unlimited,
        remaining_micros: remaining.map(|n| n.to_string()),
        spent_micros: spent.map(|n| n.to_string()),
    })
}

fn snapshot(endpoint: &str, read: SourceDiscovery) -> Option<Snapshot> {
    if !read.failures.is_empty() || read.resolved_base_url.is_some() {
        return None;
    }
    let ids = bounded_ids(endpoint, read.models)?;
    let mut details = BTreeMap::<String, ModelDetails>::new();
    for (id, price) in read.detected_model_prices {
        if ids.binary_search(&id).is_ok() {
            details.entry(id).or_default().price = Some(Box::new(price.into()));
        }
    }
    for cap in read.capabilities {
        if cap.origin != CapabilityOrigin::Catalog || ids.binary_search(&cap.model_id).is_err() {
            continue;
        }
        let row = details.entry(cap.model_id).or_default();
        let observation = Endpoint {
            status: cap.status,
            features: cap.features,
            reasoning_efforts: cap.reasoning_efforts,
            token_limits: (cap.token_limits != ModelTokenLimits::default())
                .then_some(cap.token_limits),
            service_tiers: cap.service_tiers,
        };
        if row
            .endpoints
            .insert(cap.upstream_wire_api, observation)
            .is_some()
        {
            return None;
        }
    }
    if !details.values().all(ModelDetails::valid) {
        return None;
    }
    let details = serde_json::to_string(&details).ok()?;
    (details.len() <= MAX_MODEL_CATALOG_BYTES).then_some(Snapshot {
        ids,
        details,
        balance: None,
    })
}

pub(super) async fn refresh_one(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    policy: &OutboundPolicy,
    ids: &[Uuid],
    balances: bool,
) -> Result<(), &'static str> {
    let lease: Option<sqlx::types::Json<Lease>> =
        sqlx::query_scalar("SELECT relay_hosted.take_web_catalog_refresh($1,$2)")
            .bind(origin)
            .bind(ids)
            .fetch_one(pool)
            .await
            .map_err(|_| "catalog refresh claim unavailable")?;
    let Some(sqlx::types::Json(lease)) = lease else {
        return Ok(());
    };
    let read = observe(pool, origin, vault, policy, &lease, balances).await;
    sqlx::query("SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3,$4::text::jsonb,$5)")
        .bind(origin)
        .bind(lease.lease)
        .bind(read.as_ref().map(|s| s.ids.as_slice()))
        .bind(read.as_ref().map(|s| s.details.as_str()))
        .bind(
            read.as_ref()
                .and_then(|s| s.balance.as_ref())
                .map(sqlx::types::Json),
        )
        .execute(pool)
        .await
        .map_err(|_| "catalog refresh completion unavailable")?;
    Ok(())
}

async fn observe(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    policy: &OutboundPolicy,
    lease: &Lease,
    balances: bool,
) -> Option<Snapshot> {
    let (mut source, client, _proxy, mut result) =
        tokio::time::timeout(Duration::from_secs(25), async {
            let route = lease.supplier.for_check(policy).ok()?;
            let (source, client) = route.load(vault, None).await.ok()?;
            let proxy = client.auxiliary(pool, origin, None, None).await.ok()?;
            let result = snapshot(&source.base_url, client.catalog(&source).await.ok()?)?;
            Some((source, client, proxy, result))
        })
        .await
        .ok()??;
    if balances {
        source.models.clone_from(&result.ids);
        // No concurrent use of the proxy slot. A slow or rejected optional
        // read cannot discard a successful model list or extend an old balance.
        result.balance = tokio::time::timeout(Duration::from_secs(4), client.balance(&source))
            .await
            .ok()
            .flatten()
            .and_then(|mut stats| {
                // Counter data is not discovery. Do not save private, disabled
                // or otherwise unlisted model names from a second RPC.
                stats.quota_windows.retain(|w| {
                    w.model
                        .as_ref()
                        .is_none_or(|id| result.ids.binary_search(id).is_ok())
                });
                observe_funds(
                    stats,
                    lease.previous_quota.as_ref(),
                    zenith_relay_core::unix_time_ms(),
                )
            });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn included_windows_are_not_a_wallet_and_partial_reads_keep_the_original_reset() {
        use zenith_relay_core::{SourceStatsProvider, SourceStatsStatus};
        let mut previous: ProviderQuota = serde_json::from_value(json!({
            "observedAtMs": 1000, "windows":[{
                "unit":"credits","periodSeconds":18000,"limit":100,"remaining":0,
                "resetAtMs":10000, "attribution":{"origin":"subscription_usage","funding":"included"}
            }]
        })).unwrap();
        let mut stats =
            SourceProviderStats::empty(SourceStatsProvider::KimiCode, SourceStatsStatus::Available);
        stats.balance_kind = SourceBalanceKind::Subscription;
        let mut current = previous.windows[0].clone();
        current.period_seconds = None;
        current.remaining = 15;
        stats.quota_windows.push(current);
        let result = observe_funds(stats.clone(), Some(&previous), 2000).unwrap();
        let json = serde_json::to_value(result).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 1);
        previous = serde_json::from_value(json["subscription_quota"].clone()).unwrap();
        assert_eq!(previous.windows[1].retained_at_ms, Some(1000));
        assert_eq!(previous.windows[1].reset_at_ms, Some(10000));
        stats.status = SourceStatsStatus::RateLimited;
        assert!(observe_funds(stats, Some(&previous), 3000).is_none());
    }

    #[test]
    fn devin_plan_alone_never_becomes_quota_or_credit() {
        use zenith_relay_core::{SourceStatsProvider, SourceStatsStatus, sources::SourcePlanTier};
        let mut stats =
            SourceProviderStats::empty(SourceStatsProvider::Devin, SourceStatsStatus::Available);
        stats.balance_kind = SourceBalanceKind::Subscription;
        stats.subscription_plan = Some(SourcePlan {
            tier: Some(SourcePlanTier::Pro),
            ..Default::default()
        });
        let result = observe_funds(stats.clone(), None, 1000).unwrap();
        assert_eq!(json!(result), json!({"subscription_plan":{"tier":"pro"}}));
        let prior = serde_json::from_value(json!({"observedAtMs":1000,"windows":[
            {"unit":"basis_points","periodSeconds":86400,"limit":10000,"remaining":0,
                "attribution":{"origin":"provider_counter","funding":"included","bucket":"daily"}},
            {"unit":"basis_points","periodSeconds":604800,"limit":10000,"remaining":5000,
                "attribution":{"origin":"provider_counter","funding":"included","bucket":"weekly"}}
        ]}))
        .unwrap();
        let last = json!(observe_funds(stats.clone(), Some(&prior), 900_999));
        let windows = last["subscription_quota"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["retainedAtMs"], 1000);
        assert!(windows[0]["resetAtMs"].is_null());
        let later = json!(observe_funds(stats.clone(), Some(&prior), 901_000));
        assert_eq!(later, json!({"subscription_plan":{"tier":"pro"}}));
        stats.status = SourceStatsStatus::RateLimited;
        assert!(observe_funds(stats.clone(), None, 1001).is_none());
        stats.status = SourceStatsStatus::Available;
        stats.provider = SourceStatsProvider::GoogleUltra;
        assert!(observe_funds(stats, None, 1002).is_none());
    }

    #[test]
    fn google_counters_are_included_observations_not_balances_or_grant_status() {
        use zenith_relay_core::{SourceStatsProvider, SourceStatsStatus};
        for (provider, model) in [
            (SourceStatsProvider::Antigravity, Some("gemini")),
            (SourceStatsProvider::GoogleUltra, None),
        ] {
            let mut stats = SourceProviderStats::empty(provider, SourceStatsStatus::Available);
            stats.balance_kind = SourceBalanceKind::Subscription;
            assert!(observe_funds(stats.clone(), None, 1000).is_none());
            stats.quota_windows.push(
                serde_json::from_value(json!({
                    "model":model,"unit":"basis_points","limit":10000,"remaining":1234,
                    "attribution":{"origin":"provider_counter","funding":"included"}
                }))
                .unwrap(),
            );
            let saved = serde_json::to_value(observe_funds(stats.clone(), None, 1000)).unwrap();
            let subscription_quota: ProviderQuota =
                serde_json::from_value(saved["subscription_quota"].clone()).unwrap();
            assert_eq!(subscription_quota.windows, stats.quota_windows);
            stats.status = SourceStatsStatus::RateLimited;
            assert!(observe_funds(stats, Some(&subscription_quota), 2000).is_none());
            assert_eq!(subscription_quota.observed_at_ms, 1000);
        }
    }

    #[test]
    fn owner_balance_keeps_the_native_currency_and_unknown_amounts() {
        use zenith_relay_core::{SourceStatsAmount, SourceStatsProvider, SourceStatsStatus};
        let mut stats =
            SourceProviderStats::empty(SourceStatsProvider::Moonshot, SourceStatsStatus::Available);
        assert!(balance(stats.clone()).is_none());
        stats.amounts.push(SourceStatsAmount {
            currency: SourceStatsCurrency::Cny,
            balance_micros: Some(0),
            spent_micros: None,
        });
        assert_eq!(
            serde_json::to_value(balance(stats)).unwrap(),
            json!({"kind":"wallet","currency":"CNY","remaining_micros":"0","unlimited":false})
        );
        let mut key = SourceProviderStats::empty(
            SourceStatsProvider::OpenRouter,
            SourceStatsStatus::Available,
        );
        key.balance_kind = SourceBalanceKind::KeyQuota;
        key.balance_unlimited = true;
        assert_eq!(
            serde_json::to_value(balance(key)).unwrap(),
            json!({"kind":"key_quota","currency":"USD","unlimited":true})
        );
    }

    #[test]
    fn lease_requires_the_saved_route_and_does_not_need_a_qualified_pin() {
        let lease = Uuid::from_u128(1);
        let mut binding = json!({
            "lease": lease, "source": Uuid::from_u128(2), "endpoint": "http://127.0.0.1:1332/v1",
            "provider_revision": 1, "proxy_revision": 4, "uses_proxy": true,
            "source_revision": 3, "authorization_epoch": 1
        });
        let observed: Lease = serde_json::from_value(binding.clone()).unwrap();
        assert_eq!(observed.lease, lease);
        let route = observed
            .supplier
            .for_check(&OutboundPolicy::default())
            .unwrap();
        assert_eq!(
            route.outbound().client(None).err(),
            Some("qualified proxy unavailable")
        );
        binding.as_object_mut().unwrap().remove("uses_proxy");
        assert!(serde_json::from_value::<Lease>(binding).is_err());
    }

    #[test]
    fn bounds_only_distinct_valid_ids_and_preserves_exact_case() {
        let custom = "https://openrouter.ai.example.test/api/v1";
        let mut ids = vec!["model".into(); 129];
        ids.extend([" invalid".into(), "Model".into(), "provider/A:fast".into()]);
        assert_eq!(
            bounded_ids(custom, ids).unwrap(),
            ["Model", "model", "provider/A:fast"]
        );
        let ids = |count| (0..count).map(|i| format!("model-{i}")).collect();
        assert_eq!(bounded_ids(custom, ids(128)).unwrap().len(), 128);
        assert_eq!(bounded_ids(custom, ids(129)), None);
        for base in [device::API_ROOT, openrouter::API_ROOT] {
            for suffix in ["", "/messages", "/chat/completions"] {
                let endpoint = format!("{base}{suffix}");
                assert_eq!(bounded_ids(&endpoint, ids(4096)).unwrap().len(), 4096);
                assert_eq!(bounded_ids(&endpoint, ids(4097)), None);
            }
        }
    }
}
