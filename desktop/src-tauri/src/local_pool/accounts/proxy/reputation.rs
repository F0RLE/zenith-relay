//! Manual, read-only checks of a recently observed exit. No account or routing decisions.
use super::ProxyPool;
use crate::local_pool::error::{LocalPoolError, Result};
use reqwest::{Client, RequestBuilder, StatusCode, header::HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{net::IpAddr, path::Path, time::Duration};
use zenith_relay_core::{
    ProxyConfig, collect_limited,
    request_timezone::proxy_timezone_is_current,
    scheduler::refresh::http::{HttpClass, management_http_gate},
    unix_time_ms,
};

mod drop_list;

const UNAVAILABLE: &str = "unavailable";
const INVALID: &str = "invalid";
const BUDGET: Duration = Duration::from_secs(10);
type LookupResult<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Spamhaus,
    AbuseIpdb,
    CrowdSec,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lookup {
    proxy_id: String,
    ip: IpAddr,
    source: Source,
    // Never persisted, logged or placed in a URL.
    api_key: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    source: Source,
    ip: IpAddr,
    checked_at_ms: u64,
    #[serde(flatten)]
    evidence: Evidence,
}

#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Evidence {
    Range {
        cidr: Option<String>,
        published_at_ms: u64,
        copyright: String,
    },
    Reports {
        reports: u64,
        reporters: u64,
        last_report_ms: Option<i64>,
        usage: Option<String>,
        isp: Option<String>,
    },
    Activity {
        reputation: String,
        behaviors: Vec<String>,
        first_seen_ms: Option<i64>,
        last_seen_ms: Option<i64>,
    },
    Error {
        code: &'static str,
    },
}

impl Lookup {
    pub(crate) fn validate(&self, pool: &ProxyPool, now: u64) -> Result<ProxyConfig> {
        let observed = pool
            .refresh_scopes()
            .find(|entry| entry.id == self.proxy_id)
            .and_then(|entry| entry.last_check)
            .is_some_and(|check| {
                check.has_exit_observation()
                    && proxy_timezone_is_current(check.checked_at_ms, now)
                    && (check.ip == Some(self.ip)
                        || check.ipv4.map(IpAddr::V4) == Some(self.ip)
                        || check.ipv6.map(IpAddr::V6) == Some(self.ip))
            });
        if !observed {
            return Err(LocalPoolError::invalid_state(
                "refresh the proxy exit before checking",
            ));
        }
        pool.config(&self.proxy_id)
    }

    pub(crate) async fn check(self, proxy: &ProxyConfig, cache: &Path) -> Report {
        let evidence = tokio::time::timeout(BUDGET, self.lookup(proxy, cache))
            .await
            .unwrap_or(Err("timeout"))
            .unwrap_or_else(|code| Evidence::Error { code });
        Report {
            source: self.source,
            ip: self.ip,
            checked_at_ms: unix_time_ms(),
            evidence,
        }
    }

    async fn lookup(&self, proxy: &ProxyConfig, cache: &Path) -> LookupResult<Evidence> {
        let client = proxy
            .apply(Client::builder().no_proxy())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(BUDGET)
            .build()
            .map_err(|_| UNAVAILABLE)?;
        if matches!(self.source, Source::Spamhaus) {
            return drop_list::lookup(&client, cache, self.ip).await;
        }
        let request = self.keyed_request(&client)?;
        let body = fetch(&client, request, 128 * 1024).await?;
        self.parse(&serde_json::from_slice(&body).map_err(|_| INVALID)?)
    }

    fn keyed_request(&self, client: &Client) -> LookupResult<RequestBuilder> {
        let key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| {
                (1..=512).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())
            })
            .ok_or("key")?;
        let mut value = HeaderValue::from_str(key).map_err(|_| "key")?;
        value.set_sensitive(true);
        let request = match self.source {
            Source::AbuseIpdb => {
                let mut url = url::Url::parse("https://api.abuseipdb.com/api/v2/check")
                    .map_err(|_| INVALID)?;
                url.query_pairs_mut()
                    .append_pair("ipAddress", &self.ip.to_string())
                    .append_pair("maxAgeInDays", "30");
                client.get(url).header("Key", value)
            }
            Source::CrowdSec => client
                .get(format!("https://cti.api.crowdsec.net/v2/smoke/{}", self.ip))
                .header("x-api-key", value),
            Source::Spamhaus => return Err(INVALID),
        };
        Ok(request.header("accept", "application/json"))
    }

    fn parse(&self, body: &Value) -> LookupResult<Evidence> {
        let address = match self.source {
            Source::AbuseIpdb => &body["data"]["ipAddress"],
            Source::CrowdSec => &body["ip"],
            Source::Spamhaus => return Err(INVALID),
        };
        if address
            .as_str()
            .and_then(|value| value.parse::<IpAddr>().ok())
            != Some(self.ip)
        {
            return Err(INVALID);
        }
        if matches!(self.source, Source::AbuseIpdb) {
            let data = &body["data"];
            return Ok(Evidence::Reports {
                reports: data["totalReports"].as_u64().ok_or(INVALID)?,
                reporters: data["numDistinctUsers"].as_u64().ok_or(INVALID)?,
                last_report_ms: date(&data["lastReportedAt"]),
                usage: label(&data["usageType"]),
                isp: label(&data["isp"]),
            });
        }
        let reputation = body["reputation"]
            .as_str()
            .filter(|v| {
                matches!(
                    *v,
                    "malicious" | "suspicious" | "known" | "safe" | "benign" | "unknown"
                )
            })
            .ok_or(INVALID)?;
        Ok(Evidence::Activity {
            reputation: reputation.into(),
            behaviors: body["behaviors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| label(&item["label"]))
                .take(6)
                .collect(),
            first_seen_ms: date(&body["history"]["first_seen"]),
            last_seen_ms: date(&body["history"]["last_seen"]),
        })
    }
}

fn label(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 160 && !v.chars().any(char::is_control))
        .map(str::to_owned)
}

fn date(value: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|date| date.timestamp_millis())
}

async fn fetch(client: &Client, request: RequestBuilder, max: usize) -> LookupResult<Vec<u8>> {
    let (response, _permit) = management_http_gate()
        .send(client, request, HttpClass::Ordinary)
        .await
        .map_err(|_| UNAVAILABLE)?;
    match response.status() {
        StatusCode::OK => collect_limited(response, max).await.map_err(|_| INVALID),
        StatusCode::TOO_MANY_REQUESTS => Err("limited"),
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => Err("denied"),
        _ => Err(UNAVAILABLE),
    }
}

#[cfg(test)]
mod tests;
