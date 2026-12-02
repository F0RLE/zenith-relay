use super::check::ProxyCheckResult;
use super::{MAX_PROXY_POOL_ENTRIES, PROXY_POOL_SECRET_REF, PROXY_POOL_VERSION};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;
use zenith_relay_core::{
    ProxyConfig,
    accounts::normalize_country_code,
    request_timezone::{ProxyTimezone, proxy_timezone_is_current},
};

mod assign;
mod persist;

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.trim() == label
        && label.chars().count() <= 80
        && !label.chars().any(char::is_control)
}

pub(crate) struct ProxyRefreshScope<'a> {
    pub id: &'a str,
    pub created_at_ms: u64,
    pub url: &'a str,
    pub last_check: Option<&'a ProxyCheckResult>,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProxyPool {
    pub(super) version: u32,
    entries: Vec<StoredProxy>,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredProxy {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    url: String,
    assigned_account_ids: Vec<String>,
    created_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone_observed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_check: Option<ProxyCheckResult>,
}

impl StoredProxy {
    fn timezone_observation(&self) -> Option<ProxyTimezone> {
        let (timezone, observed_at_ms) =
            self.timezone.as_ref().zip(self.timezone_observed_at_ms)?;
        Some(ProxyTimezone {
            timezone: timezone.clone(),
            observed_at_ms,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedProxyPool {
    version: u32,
    entries: Vec<PersistedStoredProxy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedStoredProxy {
    id: String,
    #[serde(default)]
    label: Option<String>,
    url: String,
    #[serde(default)]
    assigned_account_ids: Vec<String>,
    #[serde(default)]
    assigned_account_id: Option<String>,
    created_at_ms: u64,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    timezone_observed_at_ms: Option<u64>,
    #[serde(default)]
    last_check: Option<ProxyCheckResult>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyPoolEntrySummary {
    pub id: String,
    pub label: Option<String>,
    pub endpoint: String,
    pub assigned_account_ids: Vec<String>,
    pub country_code: Option<String>,
    pub region: Option<String>,
    pub created_at_ms: u64,
    pub timezone: Option<String>,
    pub last_check: Option<ProxyCheckResult>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyPoolSummary {
    pub entries: Vec<ProxyPoolEntrySummary>,
    pub total: usize,
    pub free: usize,
    pub assigned: usize,
}

impl Default for ProxyPool {
    fn default() -> Self {
        Self {
            version: PROXY_POOL_VERSION,
            entries: Vec::new(),
        }
    }
}

impl ProxyPool {
    pub(crate) fn refresh_scopes(&self) -> impl Iterator<Item = ProxyRefreshScope<'_>> {
        self.entries.iter().map(|entry| ProxyRefreshScope {
            id: &entry.id,
            created_at_ms: entry.created_at_ms,
            url: &entry.url,
            last_check: entry.last_check.as_ref(),
        })
    }

    pub(crate) fn rename(&mut self, proxy_id: &str, label: &str) -> Result<()> {
        let label = label.trim();
        if !label.is_empty() && !valid_label(label) {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "proxy name must contain at most 80 characters without control characters",
            ));
        }
        let proxy = self
            .entries
            .iter_mut()
            .find(|proxy| proxy.id == proxy_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))?;
        proxy.label = (!label.is_empty()).then(|| label.to_owned());
        Ok(())
    }

    /// A deleted/replaced proxy or an older completion cannot overwrite a newer check.
    pub(crate) fn record_check(&mut self, expected_url: &str, result: ProxyCheckResult) -> bool {
        let Some(stored_proxy) = self.entries.iter_mut().find(|stored_proxy| {
            stored_proxy.id == result.proxy_id && stored_proxy.url == expected_url
        }) else {
            return false;
        };
        if stored_proxy
            .last_check
            .as_ref()
            .is_some_and(|previous| previous.checked_at_ms >= result.checked_at_ms)
        {
            return false;
        }
        let mut result = result;
        if result.has_exit_observation() {
            result.timezone = zenith_relay_core::normalize_timezone(result.timezone.take())
                .ok()
                .flatten();
            if let Some(timezone) = &result.timezone {
                stored_proxy.timezone = Some(timezone.clone());
                stored_proxy.timezone_observed_at_ms = Some(result.checked_at_ms);
            } else if result.has_location_conflict()
                || stored_proxy.last_check.as_ref().and_then(|check| check.ip) != result.ip
            {
                // An observed exit change invalidates its old zone. A failed
                // geolocation must not assign a guessed or stale timezone.
                stored_proxy.timezone = None;
                stored_proxy.timezone_observed_at_ms = None;
            }
        } else {
            result.timezone = None;
        }
        stored_proxy.last_check = Some(result);
        true
    }

    pub(crate) fn assigned_account_ids(&self, proxy_id: &str) -> Result<Vec<String>> {
        self.entries
            .iter()
            .find(|stored_proxy| stored_proxy.id == proxy_id)
            .map(|stored_proxy| stored_proxy.assigned_account_ids.clone())
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))
    }

    pub(crate) fn proxy_id_for_account(&self, account_id: &str) -> Option<String> {
        self.entries
            .iter()
            .find(|stored_proxy| {
                stored_proxy
                    .assigned_account_ids
                    .iter()
                    .any(|assigned_account_id| assigned_account_id == account_id)
            })
            .map(|stored_proxy| stored_proxy.id.clone())
    }

    pub(crate) fn id_for_url(&self, proxy_url: &str) -> Option<String> {
        self.entry_for_url(proxy_url)
            .map(|stored| stored.id.clone())
    }

    pub(super) fn id_for_canonical_url(&self, url: &str) -> Option<String> {
        self.entry_for_canonical_url(url)
            .map(|stored| stored.id.clone())
    }

    pub(super) fn timezone_for_canonical_url(&self, url: &str) -> Option<ProxyTimezone> {
        self.entry_for_canonical_url(url)?.timezone_observation()
    }

    pub(crate) fn checked_country_for_url(&self, proxy_url: &str) -> Option<String> {
        let check = self.entry_for_url(proxy_url)?.last_check.as_ref()?;
        if !check.has_exit_observation()
            || check.location_source.is_none()
            || check.has_location_conflict()
        {
            return None;
        }
        check
            .country_code
            .as_deref()
            .and_then(normalize_country_code)
    }

    fn entry_for_url(&self, proxy_url: &str) -> Option<&StoredProxy> {
        let normalized_url = zenith_relay_core::normalize_proxy_url(proxy_url).ok()?;
        self.entry_for_canonical_url(&normalized_url)
    }

    fn entry_for_canonical_url(&self, url: &str) -> Option<&StoredProxy> {
        self.index_for_canonical_url(url)
            .map(|index| &self.entries[index])
    }

    fn index_for_canonical_url(&self, url: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|stored_proxy| stored_proxy.url == url)
    }

    pub(crate) fn config(&self, proxy_id: &str) -> Result<ProxyConfig> {
        let stored_proxy = self
            .entries
            .iter()
            .find(|stored_proxy| stored_proxy.id == proxy_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))?;
        ProxyConfig::parse(&stored_proxy.url)
            .map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "stored proxy is invalid"))
    }

    pub(crate) fn stored_url(&self, proxy_id: &str) -> Result<String> {
        self.entries
            .iter()
            .find(|stored_proxy| stored_proxy.id == proxy_id)
            .map(|stored_proxy| stored_proxy.url.clone())
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))
    }

    pub(crate) fn export_text(&self, proxy_ids: &[String]) -> Result<String> {
        if proxy_ids.is_empty() || proxy_ids.len() > MAX_PROXY_POOL_ENTRIES {
            return Err(LocalPoolError::invalid_state(
                "proxy export selection is invalid",
            ));
        }
        let mut remaining = proxy_ids.iter().map(String::as_str).collect::<HashSet<_>>();
        if remaining.len() != proxy_ids.len() {
            return Err(LocalPoolError::invalid_state(
                "proxy export selection is invalid",
            ));
        }
        let mut content = String::new();
        for proxy in &self.entries {
            if remaining.remove(proxy.id.as_str()) {
                content.push_str(&proxy.url);
                content.push('\n');
            }
        }
        if !remaining.is_empty() {
            return Err(LocalPoolError::new(
                ErrorCode::NotFound,
                "selected proxy not found",
            ));
        }
        Ok(content)
    }

    /// Resolves the proxy URL of an API source. A source without a proxy uses
    /// no proxy; a source whose proxy is missing or invalid is an error and
    /// must never fall back to a direct connection.
    pub(crate) fn source_url(&self, proxy_id: Option<&str>) -> Result<Option<String>> {
        let Some(proxy_id) = proxy_id else {
            return Ok(None);
        };
        let proxy_url = self.stored_url(proxy_id).map_err(|_| {
            LocalPoolError::new(ErrorCode::InvalidState, "source proxy is not available")
        })?;
        zenith_relay_core::normalize_proxy_url(&proxy_url)
            .map(Some)
            .map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "source proxy is invalid"))
    }

    pub(crate) fn timezone_observation(&self, proxy_id: &str) -> Result<Option<ProxyTimezone>> {
        self.entries
            .iter()
            .find(|stored_proxy| stored_proxy.id == proxy_id)
            .map(StoredProxy::timezone_observation)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))
    }

    pub(crate) fn summary(&self) -> ProxyPoolSummary {
        self.summary_at(zenith_relay_core::unix_time_ms())
    }

    fn summary_at(&self, now_ms: u64) -> ProxyPoolSummary {
        let proxy_summaries = self
            .entries
            .iter()
            .map(|stored_proxy| {
                let url = Url::parse(&stored_proxy.url).ok();
                let (country_code, region) =
                    url.as_ref().map_or((None, None), declared_proxy_location);
                ProxyPoolEntrySummary {
                    id: stored_proxy.id.clone(),
                    label: stored_proxy.label.clone(),
                    endpoint: url
                        .as_ref()
                        .map_or_else(|| "invalid".to_owned(), proxy_endpoint),
                    assigned_account_ids: stored_proxy.assigned_account_ids.clone(),
                    country_code,
                    region,
                    created_at_ms: stored_proxy.created_at_ms,
                    timezone: stored_proxy
                        .timezone
                        .as_ref()
                        .zip(stored_proxy.timezone_observed_at_ms)
                        .filter(|(_, at)| proxy_timezone_is_current(*at, now_ms))
                        .map(|(timezone, _)| timezone.clone()),
                    last_check: stored_proxy.last_check.clone(),
                }
            })
            .collect::<Vec<_>>();
        let free = proxy_summaries
            .iter()
            .filter(|proxy| proxy.assigned_account_ids.is_empty())
            .count();
        ProxyPoolSummary {
            total: proxy_summaries.len(),
            assigned: proxy_summaries.len() - free,
            free,
            entries: proxy_summaries,
        }
    }
}

#[cfg(test)]
mod checks;

fn proxy_endpoint(url: &Url) -> String {
    let host = url.host_str().unwrap_or("invalid");
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!(
        "{}://{}:{}",
        url.scheme(),
        host,
        url.port_or_known_default().unwrap_or_default()
    )
}

fn declared_proxy_location(url: &Url) -> (Option<String>, Option<String>) {
    let username = url::form_urlencoded::parse(url.username().as_bytes())
        .next()
        .map(|(username, _)| username.into_owned())
        .unwrap_or_default();
    let country = selector_value(
        &username,
        &[
            "__cr.",
            ";cr.",
            "__country.",
            ";country.",
            "_country-",
            "-country-",
        ],
    )
    .filter(|country_code| {
        country_code.len() == 2
            && country_code
                .chars()
                .all(|character| character.is_ascii_alphabetic())
    })
    .map(|country_code| country_code.to_ascii_uppercase());
    let region = selector_value(
        &username,
        &[
            "__region.",
            ";region.",
            "__state.",
            ";state.",
            "_region-",
            "-region-",
            "_state-",
            "-state-",
        ],
    );
    (country, region)
}

fn selector_value(username: &str, markers: &[&str]) -> Option<String> {
    let lower = username.to_ascii_lowercase();
    markers.iter().find_map(|marker| {
        let start = lower.find(marker)? + marker.len();
        let selection = username[start..]
            .chars()
            .take_while(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
            .take(32)
            .collect::<String>();
        (!selection.is_empty()).then_some(selection)
    })
}
