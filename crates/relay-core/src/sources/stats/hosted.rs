use super::{ManagementHttpScope, SourceProviderStats, StatsClient, formats, moonshot_balance};
use crate::{
    ProviderSource,
    providers::{
        keys::{KeyConnector, KeyEndpoint, SubscriptionKey},
        partner::{self, Provider},
    },
    transport::HostedTransport,
};
use std::sync::Arc;

impl SubscriptionKey {
    /// Only the verified plan slot can select this reader. Keep the pinned
    /// catalog client, even for a counter on a different path of that host.
    pub async fn hosted_quota(
        self,
        client: &reqwest::Client,
        source: &ProviderSource,
    ) -> Option<SourceProviderStats> {
        if source.proxy_url.is_some() {
            return None;
        }
        let root = self.validate(&source.base_url, source.wire_api, &source.api_key)?;
        let meter = self.connector().plan_meter()?;
        let stats = StatsClient::with_client(
            meter.counter_base(root),
            &source.api_key,
            client.clone(),
            Default::default(),
        )
        .ok()?;
        let mut result = meter.read(&stats, source).await;
        // Legacy counters can mention paid-only or unlisted SKUs. They are
        // not discovery evidence and must not enter the owner's snapshot.
        result.quota_windows.retain(|window| {
            window
                .model
                .as_ref()
                .is_none_or(|id| self.connector().allows_model(id) && source.models.contains(id))
        });
        Some(result)
    }
}

/// One optional read on the already pinned catalog connection. No automatic
/// billing probes, management-key credit lookups, alternate hosts or redirects.
pub async fn observed_hosted_balance_via(
    client: &reqwest::Client,
    source: &ProviderSource,
    transport: Option<Arc<dyn HostedTransport>>,
) -> Option<SourceProviderStats> {
    let scope = transport
        .map(ManagementHttpScope::hosted)
        .unwrap_or_default();
    if partner::reserved_credential(&source.api_key) {
        let (provider, token) = partner::bearer(&source.api_key)?;
        if Provider::hosted_route(&source.base_url) != Some((provider, source.wire_api))
            || source.proxy_url.is_some()
        {
            return None;
        }
        // Only an already opened, region-bound grant can reach this path.
        // The same pinned transport is used for the catalog and the counter.
        let meter = KeyConnector::Partner(provider).plan_meter()?;
        let base = meter.counter_base(provider.route()?.base_url);
        let stats = StatsClient::with_client(base, token, client.clone(), scope).ok()?;
        return Some(meter.read(&stats, source).await);
    }
    let entry = KeyEndpoint::hosted_routes(&source.base_url, source.wire_api).find(|entry| {
        matches!(
            entry.connector,
            KeyConnector::Openrouter | KeyConnector::Moonshot
        )
    })?;
    let stats =
        StatsClient::with_client(entry.base_url, &source.api_key, client.clone(), scope).ok()?;
    match entry.connector {
        KeyConnector::Openrouter => {
            formats::openrouter_key_stats(&stats.get("key", false, true).await.ok()?).ok()
        }
        KeyConnector::Moonshot => moonshot_balance(&stats).await.ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceBalanceKind, SourceStatsCurrency, WireApi};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn plan_counters_do_not_publish_models_outside_the_admitted_catalog() {
        let reply = json!({"model_remains":[
            {"model_name":"general","current_weekly_remaining_percent":45},
            {"model_name":"MiniMax-M3","current_interval_remaining_percent":0},
            {"model_name":"MiniMax-M4-Highspeed","current_interval_remaining_percent":5},
            {"model_name":"unlisted","current_interval_remaining_percent":10}
        ]});
        let (client, peer) = crate::providers::auth_fixture::peer(vec![(
            "api.minimax.io",
            "GET /backend/account/token_plan/remains_percent",
            200,
            reply,
        )])
        .await;
        let mut source = ProviderSource {
            id: "fixture".into(),
            name: "fixture".into(),
            proxy_url: None,
            base_url: "https://api.minimax.io/v1".into(),
            wire_api: WireApi::Responses,
            api_key: "sk-cp-fixture".into(),
            models: vec!["MiniMax-M3".into(), "MiniMax-M4-Highspeed".into()],
        };
        let plan = SubscriptionKey::MinimaxPlan;
        let stats = plan.hosted_quota(&client, &source).await.unwrap();
        assert_eq!(stats.quota_windows.len(), 2);
        assert_eq!(stats.quota_windows[0].model, None);
        assert_eq!(stats.quota_windows[1].model.as_deref(), Some("MiniMax-M3"));
        assert_eq!(stats.quota_windows[1].remaining, 0);
        source.api_key = "metered-fixture".into();
        assert!(plan.hosted_quota(&client, &source).await.is_none());
        assert_eq!(peer.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn kimi_counter_follows_the_grant_region_and_protocol_not_a_url_or_static_key() {
        use crate::providers::{auth_fixture, connectors::AccountConnector, keys::KeyAccess};
        const DEVICE: &str = "b9aa71bb-4bac-4844-9ff3-724da1f2095b";
        for (provider, host) in [
            (Provider::KimiAi, "api.kimi.ai"),
            (Provider::KimiCom, "api.kimi.com"),
        ] {
            let route = provider.route().unwrap();
            let body = json!({"usage":{"limit":80,"remaining":0},"private":"secret"});
            let steps = vec![(host, "GET /coding/v1/usages", 200, body); route.upstream.len() * 2];
            let (client, peer) = auth_fixture::peer(steps).await;
            let key = format!(
                "{}{}@{DEVICE}:synthetic",
                partner::PREFIX,
                provider.connector_id()
            );
            let access = KeyAccess {
                connector: route.connector,
                grant_expires_at_ms: Some(100),
                extra_usage_disabled: true,
                reserve_basis_points: 0,
            };
            let scope =
                ManagementHttpScope::hosted(Arc::new(auth_fixture::Exchange(client.clone())));
            for &wire in route.upstream {
                let mut source = ProviderSource {
                    id: "fixture".into(),
                    name: "fixture".into(),
                    models: vec![],
                    base_url: provider.hosted_endpoint_for(wire).unwrap(),
                    wire_api: wire,
                    api_key: key.clone(),
                    proxy_url: None,
                };
                let stats = observed_hosted_balance_via(&client, &source, None)
                    .await
                    .unwrap();
                assert_eq!(stats.balance_kind, SourceBalanceKind::Subscription);
                assert_eq!(stats.quota_windows[0].remaining, 0);
                assert_eq!(stats.balance_micro_usd, None);
                assert!(!serde_json::to_string(&stats).unwrap().contains("secret"));
                let mut desktop = source.clone();
                desktop.base_url = route.base_url.into();
                let local = crate::read_subscription_stats(access, &desktop, scope.clone()).await;
                assert_eq!(local.read_value.unwrap(), stats);
                source.api_key = "sk-kimi-synthetic".into();
                let wrong_key = observed_hosted_balance_via(&client, &source, None).await;
                assert!(wrong_key.is_none());
                source.api_key = key.clone();
                source.base_url = "https://openrouter.ai/api/v1".into();
                let wrong_host = observed_hosted_balance_via(&client, &source, None).await;
                assert!(wrong_host.is_none());
            }
            let device = DEVICE.replace('-', "");
            for request in peer.await.unwrap() {
                assert!(request.headers.contains("Bearer synthetic"));
                assert!(request.headers.contains(&device));
                assert!(request.headers.contains("kimi-code-cli/2.10.1"));
                assert!(!request.headers.contains(partner::PREFIX));
            }
        }
    }

    #[derive(Default)]
    struct Route(AtomicUsize);

    impl HostedTransport for Route {
        fn exchange(
            &self,
            request: reqwest::Request,
        ) -> futures_util::future::BoxFuture<'_, std::io::Result<reqwest::Response>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(request.method(), "GET");
                assert_eq!(request.headers()["authorization"], "Bearer fixture-balance");
                let body = match request.url().as_str() {
                    "https://openrouter.ai/api/v1/key" => json!({"data":{
                        "limit":100,"limit_remaining":0,"usage":202.5,
                        "is_management_key":true,"label":"fixture-balance"
                    }}),
                    "https://api.moonshot.ai/v1/users/me/balance"
                    | "https://api.moonshot.cn/v1/users/me/balance" => json!({
                        "code":0,"status":true,"data":{"available_balance":12.75}
                    }),
                    _ => return Err(std::io::Error::other("unexpected balance route")),
                };
                Ok(axum::http::Response::new(body.to_string()).into())
            })
        }
    }

    #[tokio::test]
    async fn only_registered_roots_use_one_pinned_balance_read_and_keep_native_currency() {
        let route = Arc::new(Route::default());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut src = ProviderSource {
            id: "test".into(),
            name: "test".into(),
            api_key: "fixture-balance".into(),
            base_url: "https://openrouter.ai/api/v1/chat/completions".into(),
            wire_api: WireApi::ChatCompletions,
            models: vec![],
            proxy_url: None,
        };
        let read = |s: &ProviderSource| {
            let route = route.clone();
            let client = client.clone();
            let s = s.clone();
            async move { observed_hosted_balance_via(&client, &s, Some(route)).await }
        };
        let stats = read(&src).await.unwrap();
        assert_eq!(stats.balance_kind, SourceBalanceKind::KeyQuota);
        assert_eq!(stats.balance_micro_usd, Some(0));
        assert_eq!(stats.spent_micro_usd, Some(202_500_000));
        assert!(
            !serde_json::to_string(&stats)
                .unwrap()
                .contains("fixture-balance")
        );
        src.wire_api = WireApi::Messages;
        for (region, currency) in [
            ("ai", SourceStatsCurrency::Usd),
            ("cn", SourceStatsCurrency::Cny),
        ] {
            src.base_url = format!("https://api.moonshot.{region}/anthropic/v1/messages");
            let stats = read(&src).await.unwrap();
            assert_eq!(stats.amounts[0].currency, currency);
            assert_eq!(stats.amounts[0].balance_micros, Some(12_750_000));
            assert_eq!(stats.spent_micro_usd, None);
        }
        for invalid in [
            "https://openrouter.ai.example.test/api/v1/messages",
            "https://openrouter.ai/api/v1/another/messages",
            "https://api.moonshot.cn/v1/messages",
            "https://api.kimi.ai/coding/v1/messages",
            "https://router.huggingface.co/v1/messages",
            "http://127.0.0.1:1/v1/messages",
        ] {
            src.base_url = invalid.into();
            assert!(read(&src).await.is_none());
        }
        assert_eq!(route.0.load(Ordering::SeqCst), 3);
    }
}
