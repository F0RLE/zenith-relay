mod formats;
mod hosted;
pub use hosted::observed_hosted_balance_via;
mod subscriptions;
pub use subscriptions::read_subscription_stats;
#[cfg(test)]
mod tests;
mod transport;

use super::services::Service;
use crate::scheduler::refresh::http::ManagementHttpScope;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use transport::{StatsClient, StatsResult};
use url::Url;

#[cfg(test)]
pub(super) use formats::{openrouter_stats, zenith_stats};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatsProvider {
    Zenith,
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "sub2api")]
    Sub2Api,
    NewApi,
    Billing,
    Deepseek,
    #[serde(rename = "siliconflow")]
    SiliconFlow,
    Moonshot,
    KimiCode,
    MinimaxPlan,
    Antigravity,
    GoogleUltra,
    Devin,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatsStatus {
    #[default]
    Available,
    Unsupported,
    Unauthorized,
    RateLimited,
    Unavailable,
    InvalidResponse,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceBalanceKind {
    #[default]
    Wallet,
    KeyQuota,
    Subscription,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SourceStatsCurrency {
    Usd,
    Cny,
    Credits,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatsAmount {
    pub currency: SourceStatsCurrency,
    pub balance_micros: Option<i64>,
    pub spent_micros: Option<i64>,
}

/// Closed display facts, never a credential, balance or permission to spend.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePlanTier {
    Pro,
    Other,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourcePlan {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<SourcePlanTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProviderStats {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_windows: Vec<crate::quota::ProviderWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_plan: Option<SourcePlan>,
    pub provider: SourceStatsProvider,
    pub balance_micro_usd: Option<i64>,
    pub spent_micro_usd: Option<i64>,
    pub requests: Option<u64>,
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub status: SourceStatsStatus,
    #[serde(default)]
    pub balance_kind: SourceBalanceKind,
    #[serde(default)]
    pub balance_unlimited: bool,
    #[serde(default)]
    pub amounts: Vec<SourceStatsAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_error: Option<SourceStatsStatus>,
}

fn is_false(flag: &bool) -> bool {
    !flag
}

impl SourceProviderStats {
    pub fn subscription_quota(&self) -> Option<crate::quota::ProviderQuota> {
        if self.status != SourceStatsStatus::Available || self.quota_windows.is_empty() {
            return None;
        }
        let mut quota = crate::quota::ProviderQuota {
            observed_at_ms: self.as_of_ms?,
            windows: self.quota_windows.clone(),
        };
        if self.stale {
            quota.keep_blocks_only();
        }
        Some(quota)
    }

    /// Preserve a successful value only inside the same fenced source scope.
    pub fn observed(self, previous_stats: Option<&Self>, now_ms: u64) -> Self {
        self.observed_with_ttl(previous_stats, now_ms, crate::QUOTA_STALE_AFTER_MS)
    }

    pub fn observed_with_ttl(
        mut self,
        previous_stats: Option<&Self>,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Self {
        if self.status == SourceStatsStatus::Available
            && self.balance_kind == SourceBalanceKind::Subscription
            && let Some(previous) = previous_stats.filter(|p| p.provider == self.provider)
            && let Some(previous) = previous.subscription_quota()
        {
            let mut next = crate::quota::ProviderQuota {
                observed_at_ms: now_ms,
                windows: std::mem::take(&mut self.quota_windows),
            };
            if now_ms <= previous.observed_at_ms
                || !next.valid()
                || !next.retain_blocks(
                    &previous,
                    subscriptions::plan_counter(self.provider),
                    ttl_ms,
                )
            {
                self.status = SourceStatsStatus::InvalidResponse;
            } else {
                self.quota_windows = next.windows;
            }
        }
        if self.status == SourceStatsStatus::Available {
            self.as_of_ms = Some(now_ms);
            self.stale = false;
            self.refresh_error = None;
        } else if self.status != SourceStatsStatus::Unsupported
            && let Some(previous_stats) = previous_stats.filter(|stats| {
                // Autodetection can fail before identifying a compatible API.
                // Never reuse a different named provider's quota in this case.
                let unidentified = self.provider == SourceStatsProvider::Unsupported
                    && matches!(
                        stats.provider,
                        SourceStatsProvider::Sub2Api
                            | SourceStatsProvider::NewApi
                            | SourceStatsProvider::Billing
                    );
                stats.status == SourceStatsStatus::Available
                    && (stats.provider == self.provider || unidentified)
            })
        {
            let mut retained = previous_stats.clone();
            retained.stale = true;
            retained.refresh_error = Some(self.status);
            return retained;
        }
        self
    }

    pub fn empty(provider: SourceStatsProvider, status: SourceStatsStatus) -> Self {
        Self {
            quota_windows: Vec::new(),
            subscription_plan: None,
            provider,
            status,
            balance_micro_usd: None,
            spent_micro_usd: None,
            requests: None,
            total_tokens: None,
            balance_kind: SourceBalanceKind::Wallet,
            balance_unlimited: false,
            amounts: Vec::new(),
            as_of_ms: None,
            stale: false,
            refresh_error: None,
        }
    }

    fn amount(&mut self, currency: SourceStatsCurrency, balance: Option<i64>, spent: Option<i64>) {
        if currency == SourceStatsCurrency::Usd {
            self.balance_micro_usd = balance;
            self.spent_micro_usd = spent;
        }
        if balance.is_some() || spent.is_some() {
            self.amounts.push(SourceStatsAmount {
                currency,
                balance_micros: balance,
                spent_micros: spent,
            });
        }
    }
}

pub async fn fetch_source_provider_stats(
    base_url: &str,
    api_key: &str,
) -> Result<SourceProviderStats, String> {
    fetch_source_provider_stats_with_proxy(base_url, api_key, None).await
}

pub async fn fetch_source_provider_stats_with_proxy(
    base_url: &str,
    api_key: &str,
    proxy_url: Option<&str>,
) -> Result<SourceProviderStats, String> {
    read_source_provider_stats_with_proxy(base_url, api_key, proxy_url)
        .await
        .read_value
}

pub async fn read_source_provider_stats(
    base_url: &str,
    api_key: &str,
) -> super::SourceRead<Result<SourceProviderStats, String>> {
    read_source_provider_stats_with_proxy(base_url, api_key, None).await
}

pub async fn read_source_provider_stats_with_proxy(
    base_url: &str,
    api_key: &str,
    proxy_url: Option<&str>,
) -> super::SourceRead<Result<SourceProviderStats, String>> {
    read_source_provider_stats_with_scope_and_proxy(
        base_url,
        api_key,
        proxy_url,
        ManagementHttpScope::default(),
    )
    .await
}

pub async fn read_source_provider_stats_with_scope(
    base_url: &str,
    api_key: &str,
    scope: ManagementHttpScope,
) -> super::SourceRead<Result<SourceProviderStats, String>> {
    read_source_provider_stats_with_scope_and_proxy(base_url, api_key, None, scope).await
}

pub async fn read_source_provider_stats_with_scope_and_proxy(
    base_url: &str,
    api_key: &str,
    proxy_url: Option<&str>,
    scope: ManagementHttpScope,
) -> super::SourceRead<Result<SourceProviderStats, String>> {
    // Vertex uses project/location-specific origins, not one of Service's
    // fixed hosts. Never try generic billing paths with its cloud bearer.
    if crate::providers::vertex::is_root(base_url)
        || crate::providers::partner::reserved_credential(api_key)
    {
        return super::SourceRead {
            read_value: Ok(SourceProviderStats::empty(
                SourceStatsProvider::Unsupported,
                SourceStatsStatus::Unsupported,
            )),
            retry_after_ms: None,
        };
    }
    let client = match StatsClient::new_with_scope_and_proxy(base_url, api_key, proxy_url, scope) {
        Ok(client) => client,
        Err(error) => {
            return super::SourceRead {
                read_value: Err(error),
                retry_after_ms: None,
            };
        }
    };
    let provider = source_stats_provider(base_url);
    let stats_timeout =
        tokio::time::timeout(Duration::from_secs(20), fetch_stats(&client, provider)).await;
    let stats_read = Ok(match stats_timeout {
        Ok(Ok(stats)) => stats,
        Ok(Err(status)) => SourceProviderStats::empty(provider, status),
        Err(_) => SourceProviderStats::empty(provider, SourceStatsStatus::Unavailable),
    });
    super::SourceRead {
        read_value: stats_read,
        retry_after_ms: client.hints.delay(),
    }
}

async fn fetch_stats(
    client: &StatsClient,
    provider: SourceStatsProvider,
) -> StatsResult<SourceProviderStats> {
    use SourceStatsProvider as P;
    match provider {
        P::Zenith => formats::zenith_stats(&client.get("zenith/key/stats", false, true).await?),
        P::OpenRouter => {
            let key_stats_payload = client.get("key", false, true).await?;
            let key_stats = formats::openrouter_key_stats(&key_stats_payload)?;
            if key_stats_payload
                .pointer("/data/is_management_key")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                // Ordinary inference keys cannot query account-wide credits.
                if let Ok(wallet) = client.get("credits", false, true).await
                    && let Ok(stats) = formats::openrouter_stats(&wallet)
                {
                    return Ok(stats);
                }
            }
            Ok(key_stats)
        }
        P::Deepseek => formats::deepseek_stats(&client.get("user/balance", true, true).await?),
        P::Moonshot => moonshot_balance(client).await,
        // SiliconFlow retired /user/info on 2026-08-14 and has not announced
        // a replacement account endpoint. Do not send a key to a dead API.
        P::SiliconFlow | P::KimiCode | P::MinimaxPlan => Err(SourceStatsStatus::Unsupported),
        _ => autodetect(client).await,
    }
}

async fn moonshot_balance(client: &StatsClient) -> StatsResult<SourceProviderStats> {
    let currency = match client.host() {
        Some("api.moonshot.cn") => SourceStatsCurrency::Cny,
        _ => SourceStatsCurrency::Usd,
    };
    formats::moonshot_stats(
        &client.get("/v1/users/me/balance", false, true).await?,
        currency,
    )
}

async fn autodetect(client: &StatsClient) -> StatsResult<SourceProviderStats> {
    use SourceStatsStatus as S;
    // Official APIs need a verified stats adapter. Custom compatible services
    // retain autodetection; do not probe unrelated billing APIs on known hosts.
    if client.host().and_then(Service::from_host).is_some() {
        return Err(S::Unsupported);
    }
    let mut failure = S::Unsupported;
    match client.get("usage", false, true).await {
        Ok(stats_payload) => match formats::sub2api_stats(&stats_payload) {
            Ok(stats) => return Ok(stats),
            Err(S::Unsupported) => {}
            Err(status) => {
                return Ok(SourceProviderStats::empty(
                    SourceStatsProvider::Sub2Api,
                    status,
                ));
            }
        },
        Err(S::RateLimited) => return Err(S::RateLimited),
        Err(status) => remember_failure(&mut failure, status),
    }
    match client.get("api/usage/token/", true, true).await {
        Ok(stats_payload) if formats::is_new_api(&stats_payload) => {
            let metadata = client.get("api/status", true, false).await.ok();
            return Ok(
                formats::new_api_stats(&stats_payload, metadata.as_ref()).unwrap_or_else(
                    |status| SourceProviderStats::empty(SourceStatsProvider::NewApi, status),
                ),
            );
        }
        Ok(_) => {}
        Err(S::RateLimited) => return Err(S::RateLimited),
        Err(status) => remember_failure(&mut failure, status),
    }
    for site_path in [true, false] {
        match client
            .get("dashboard/billing/subscription", site_path, true)
            .await
        {
            Ok(subscription_payload) if formats::is_billing(&subscription_payload) => {
                let usage_payload = client
                    .get("dashboard/billing/usage", site_path, true)
                    .await?;
                let metadata = client.get("api/status", true, false).await.ok();
                return Ok(formats::billing_stats(
                    &subscription_payload,
                    &usage_payload,
                    metadata.as_ref(),
                )
                .unwrap_or_else(|status| {
                    SourceProviderStats::empty(SourceStatsProvider::Billing, status)
                }));
            }
            Ok(_) => {}
            Err(S::RateLimited) => return Err(S::RateLimited),
            Err(status) => remember_failure(&mut failure, status),
        }
    }
    Err(failure)
}

fn remember_failure(retained_status: &mut SourceStatsStatus, incoming_status: SourceStatsStatus) {
    use SourceStatsStatus as S;
    let rank = |status| match status {
        S::Unauthorized => 3,
        S::Unavailable => 2,
        S::InvalidResponse => 1,
        _ => 0,
    };
    if rank(incoming_status) > rank(*retained_status) {
        *retained_status = incoming_status;
    }
}

pub(super) fn source_stats_provider(base_url: &str) -> SourceStatsProvider {
    let Ok(url) = Url::parse(base_url) else {
        return SourceStatsProvider::Unsupported;
    };
    match url.host_str().and_then(Service::from_host) {
        Some(Service::Zenith) => SourceStatsProvider::Zenith,
        Some(Service::OpenRouter) => SourceStatsProvider::OpenRouter,
        Some(Service::Deepseek) => SourceStatsProvider::Deepseek,
        Some(Service::SiliconFlow) => SourceStatsProvider::SiliconFlow,
        Some(Service::Moonshot) => SourceStatsProvider::Moonshot,
        _ => SourceStatsProvider::Unsupported,
    }
}

#[cfg(test)]
pub(super) fn source_stats_endpoint(
    provider: SourceStatsProvider,
    base_url: &str,
) -> Result<Url, String> {
    let client = StatsClient::new(base_url, "synthetic")?;
    let path = match provider {
        SourceStatsProvider::Zenith => "zenith/key/stats",
        SourceStatsProvider::OpenRouter => "key",
        _ => return Err("source does not provide stats".to_owned()),
    };
    client
        .endpoint(path, false)
        .map_err(|_| "source stats URL is invalid".to_owned())
}
