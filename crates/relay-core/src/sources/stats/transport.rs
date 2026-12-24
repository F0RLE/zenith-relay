use serde_json::Value;
use std::time::Duration;
use url::Url;

use super::super::{is_http_endpoint, url_has_userinfo};
use super::SourceStatsStatus;
use crate::scheduler::refresh::http::{HttpClass, ManagementHttpScope};

pub(super) type StatsResult<T> = Result<T, SourceStatsStatus>;
const MAX_STATS_BYTES: usize = 1024 * 1024;

enum Body {
    Json,
    UnaryProto,
}

pub(super) struct StatsClient {
    client: reqwest::Client,
    base: Url,
    site: Url,
    api_key: String,
    pub(super) hints: crate::sources::observations::SourceReadHints,
    scope: ManagementHttpScope,
}

impl StatsClient {
    #[cfg(test)]
    pub(super) fn new(base_url: &str, api_key: &str) -> Result<Self, String> {
        Self::new_with_scope_and_proxy(base_url, api_key, None, ManagementHttpScope::default())
    }

    pub(super) fn new_with_scope_and_proxy(
        base_url: &str,
        api_key: &str,
        proxy_url: Option<&str>,
        scope: ManagementHttpScope,
    ) -> Result<Self, String> {
        let client_builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6));
        let client_builder = match proxy_url {
            Some(proxy_url) if !proxy_url.trim().is_empty() => crate::ProxyConfig::parse(proxy_url)
                .map_err(|_| "source stats proxy is invalid".to_owned())?
                .apply(client_builder),
            _ => client_builder,
        };
        let client = client_builder
            .build()
            .map_err(|_| "source stats request could not be initialized".to_owned())?;
        Self::with_client(base_url, api_key, client, scope)
    }

    pub(super) fn with_client(
        base_url: &str,
        api_key: &str,
        client: reqwest::Client,
        scope: ManagementHttpScope,
    ) -> Result<Self, String> {
        let invalid = || "source stats base URL is invalid".to_owned();
        let mut base = super::super::normalized_base_url(base_url).map_err(|_| invalid())?;
        if !is_http_endpoint(&base) || url_has_userinfo(&base) {
            return Err(invalid());
        }
        base.set_query(None);
        base.set_fragment(None);
        let prefix = base.path().trim_end_matches('/').to_owned();
        let site_prefix = prefix.strip_suffix("/v1").unwrap_or(&prefix);
        let mut site = base.clone();
        site.set_path(&format!("{site_prefix}/"));
        base.set_path(&format!("{prefix}/"));
        Ok(Self {
            client,
            base,
            site,
            api_key: api_key.to_owned(),
            hints: Default::default(),
            scope,
        })
    }

    pub(super) fn host(&self) -> Option<&str> {
        self.base.host_str()
    }

    pub(super) fn endpoint(&self, path: &str, site: bool) -> StatsResult<Url> {
        let endpoint = if site { &self.site } else { &self.base }
            .join(path)
            .map_err(|_| SourceStatsStatus::InvalidResponse)?;
        if endpoint.origin() != self.base.origin() {
            return Err(SourceStatsStatus::InvalidResponse);
        }
        Ok(endpoint)
    }

    pub(super) async fn get(
        &self,
        path: &str,
        site: bool,
        authenticated: bool,
    ) -> StatsResult<Value> {
        self.get_with_headers(path, site, authenticated, Default::default())
            .await
    }

    pub(super) async fn get_with_headers(
        &self,
        path: &str,
        site: bool,
        authenticated: bool,
        headers: reqwest::header::HeaderMap,
    ) -> StatsResult<Value> {
        let mut stats_request = self
            .client
            .get(self.endpoint(path, site)?)
            .headers(headers)
            .header("Accept", "application/json");
        if authenticated {
            stats_request = stats_request.bearer_auth(&self.api_key);
        }
        self.send_json(stats_request).await
    }

    pub(super) async fn post_json_with_headers(
        &self,
        path: &str,
        site: bool,
        authenticated: bool,
        headers: reqwest::header::HeaderMap,
        body: &Value,
    ) -> StatsResult<Value> {
        let mut stats_request = self
            .client
            .post(self.endpoint(path, site)?)
            .headers(headers)
            .header("Accept", "application/json")
            .json(body);
        if authenticated {
            stats_request = stats_request.bearer_auth(&self.api_key);
        }
        self.send_json(stats_request).await
    }

    async fn send_json(&self, stats_request: reqwest::RequestBuilder) -> StatsResult<Value> {
        let bytes = self.send_bytes(stats_request, Body::Json).await?;
        serde_json::from_slice(&bytes).map_err(|_| SourceStatsStatus::InvalidResponse)
    }

    pub(super) async fn devin_seat(
        &self,
        source: &crate::ProviderSource,
    ) -> StatsResult<(Vec<crate::quota::ProviderWindow>, Option<super::SourcePlan>)> {
        use crate::providers::partner::rpc::seat;
        let (seat, request) =
            seat::Seat::request(&self.client, source).ok_or(SourceStatsStatus::InvalidResponse)?;
        let bytes = self.send_bytes(request, Body::UnaryProto).await?;
        seat.read(&bytes, crate::unix_time_ms())
            .map_err(|_| SourceStatsStatus::InvalidResponse)
    }

    async fn send_bytes(
        &self,
        stats_request: reqwest::RequestBuilder,
        body: Body,
    ) -> StatsResult<Vec<u8>> {
        use SourceStatsStatus as S;
        let (stats_response, permit) = self
            .scope
            .send(&self.client, stats_request, HttpClass::Ordinary)
            .await
            .map_err(|_| S::Unavailable)?;
        self.hints.observe(stats_response.headers());
        match stats_response.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err(S::Unauthorized),
            429 => return Err(S::RateLimited),
            300..=399 | 404 | 405 => return Err(S::Unsupported),
            _ => return Err(S::Unavailable),
        }
        let content_type = stats_response
            .headers()
            .get("content-type")
            .and_then(|header_value| header_value.to_str().ok())
            .unwrap_or_default();
        if content_type.to_ascii_lowercase().contains("text/html") {
            return Err(S::Unsupported);
        }
        let limit = match body {
            Body::Json => MAX_STATS_BYTES,
            Body::UnaryProto => {
                if stats_response.status() != reqwest::StatusCode::OK
                    || !content_type
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .eq_ignore_ascii_case("application/proto")
                {
                    return Err(S::InvalidResponse);
                }
                4 * 1024 * 1024
            }
        };
        let response_bytes = crate::collect_limited(stats_response, limit)
            .await
            .map_err(|error| match error {
                crate::Error::UpstreamBodyTooLarge => S::InvalidResponse,
                _ => S::Unavailable,
            })?;
        drop(permit);
        Ok(response_bytes)
    }
}
