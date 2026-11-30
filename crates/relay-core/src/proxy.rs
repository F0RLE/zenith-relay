use reqwest::ClientBuilder;
use sha2::{Digest, Sha256};
use std::fmt;
use url::Url;

use crate::url_has_userinfo;

const MAX_PROXY_URL_BYTES: usize = 2_048;

#[derive(Clone)]
pub struct ProxyConfig {
    proxy: reqwest::Proxy,
}

impl ProxyConfig {
    pub fn parse(proxy_url: &str) -> Result<Self, &'static str> {
        parse_proxy(proxy_url).map(|(_, config)| config)
    }

    /// Returns the canonical URL and the transport validated from that URL.
    pub fn parse_with_normalized_url(proxy_url: &str) -> Result<(String, Self), &'static str> {
        parse_proxy(proxy_url).map(|(url, config)| (url.to_string(), config))
    }

    pub fn apply(&self, builder: ClientBuilder) -> ClientBuilder {
        builder.proxy(self.proxy.clone())
    }
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProxyConfig([redacted])")
    }
}

pub fn normalize_proxy_url(proxy_url: &str) -> Result<String, &'static str> {
    parse_proxy(proxy_url).map(|(url, _)| url.to_string())
}

fn parse_proxy(proxy_url: &str) -> Result<(Url, ProxyConfig), &'static str> {
    let proxy_url = proxy_url.trim();
    if proxy_url.is_empty()
        || proxy_url.len() > MAX_PROXY_URL_BYTES
        || proxy_url.chars().any(char::is_control)
    {
        return Err("proxy URL is invalid");
    }
    let (scheme, authority) = proxy_url.split_once("://").unwrap_or(("http", proxy_url));
    let candidate = format!("{scheme}://{}", normalize_proxy_authority(authority));
    let url = Url::parse(&candidate).map_err(|_| "proxy URL is invalid")?;
    if !matches!(url.scheme(), "http" | "https") || !has_proxy_endpoint(&url) {
        return Err("proxy URL must use HTTP or HTTPS with an explicit host and port");
    }
    let proxy = reqwest::Proxy::all(url.as_str()).map_err(|_| "proxy URL is invalid")?;
    Ok((url, ProxyConfig { proxy }))
}

pub fn proxy_reference_id(proxy_url: &str) -> Result<String, &'static str> {
    let (url, _) = parse_proxy(proxy_url)?;
    Ok(format!(
        "proxy_{}",
        hex::encode(Sha256::digest(url.as_str().as_bytes()))
    ))
}

fn normalize_proxy_authority(authority: &str) -> String {
    if authority
        .rsplit_once('@')
        .is_some_and(|(_, endpoint)| is_proxy_endpoint(endpoint))
    {
        return authority.to_string();
    }
    if let Some((endpoint, credentials)) = authority.split_once('@')
        && is_proxy_endpoint(endpoint)
        && has_proxy_credentials(credentials)
    {
        return format!("{credentials}@{endpoint}");
    }

    let mut leading = authority.splitn(3, ':');
    if let (Some(host), Some(port), Some(credentials)) =
        (leading.next(), leading.next(), leading.next())
    {
        let endpoint = format!("{host}:{port}");
        if is_proxy_endpoint(&endpoint) && has_proxy_credentials(credentials) {
            return format!("{credentials}@{endpoint}");
        }
    }
    let mut trailing = authority.rsplitn(3, ':');
    if let (Some(port), Some(host), Some(credentials)) =
        (trailing.next(), trailing.next(), trailing.next())
    {
        let endpoint = format!("{host}:{port}");
        if is_proxy_endpoint(&endpoint) && has_proxy_credentials(credentials) {
            return format!("{credentials}@{endpoint}");
        }
    }
    authority.to_string()
}

fn is_proxy_endpoint(endpoint: &str) -> bool {
    Url::parse(&format!("http://{endpoint}"))
        .is_ok_and(|url| !url_has_userinfo(&url) && has_proxy_endpoint(&url))
}

fn has_proxy_endpoint(url: &Url) -> bool {
    url.host_str().is_some()
        && url.port().is_some()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none()
}

fn has_proxy_credentials(credentials: &str) -> bool {
    credentials
        .split_once(':')
        .is_some_and(|(username, password)| !username.is_empty() && !password.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode, header::PROXY_AUTHORIZATION},
        routing::any,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn proxy_url_accepts_popular_http_shape_and_redacts_debug() {
        let expected = "http://user:pass@proxy.example:8080/";
        for proxy_url in [
            "user:pass@proxy.example:8080",
            "proxy.example:8080:user:pass",
            "proxy.example:8080@user:pass",
            "user:pass:proxy.example:8080",
            "http://user:pass@proxy.example:8080",
        ] {
            assert_eq!(normalize_proxy_url(proxy_url).unwrap(), expected);
        }
        let provider_style = "proxy.example:8080:user__cr.us;anon.1;sessttl.5:pass";
        assert_eq!(
            normalize_proxy_url(provider_style).unwrap(),
            "http://user__cr.us%3Banon.1%3Bsessttl.5:pass@proxy.example:8080/"
        );
        assert_eq!(
            normalize_proxy_url("proxy.example:8080@user__cr.us;anon.1;sessttl.5:pass").unwrap(),
            "http://user__cr.us%3Banon.1%3Bsessttl.5:pass@proxy.example:8080/"
        );
        let proxy = ProxyConfig::parse(expected).unwrap();
        let rendered = format!("{proxy:?}");
        assert!(!rendered.contains("user"));
        assert!(!rendered.contains("pass"));
        for invalid in [
            "socks5://proxy.example:1080",
            "http://proxy.example",
            "http://proxy.example:8080/path",
            "http://proxy.example:8080/?query",
            "http://proxy.example:8080/#fragment",
        ] {
            let expected = normalize_proxy_url(invalid).unwrap_err();
            assert_eq!(ProxyConfig::parse(invalid).unwrap_err(), expected);
            assert_eq!(
                ProxyConfig::parse_with_normalized_url(invalid).unwrap_err(),
                expected
            );
            assert_eq!(proxy_reference_id(invalid).unwrap_err(), expected);
        }
    }

    #[test]
    fn proxy_reference_is_stable_across_supported_input_shapes() {
        let expected = proxy_reference_id("http://user:pass@proxy.example:8080").unwrap();
        assert_eq!(
            proxy_reference_id("proxy.example:8080:user:pass").unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn configured_proxy_is_used_without_direct_fallback() {
        let reached = Arc::new(AtomicBool::new(false));
        let marker = reached.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().fallback(any(move |headers: HeaderMap| {
                    let marker = marker.clone();
                    async move {
                        if headers
                            .get(PROXY_AUTHORIZATION)
                            .is_some_and(|proxy_authorization| {
                                proxy_authorization == "Basic dXNlcjpwYXNz"
                            })
                        {
                            marker.store(true, Ordering::SeqCst);
                            StatusCode::NO_CONTENT
                        } else {
                            StatusCode::PROXY_AUTHENTICATION_REQUIRED
                        }
                    }
                })),
            )
            .await
            .unwrap();
        });
        let (url, proxy) =
            ProxyConfig::parse_with_normalized_url(&format!("{address}:user:pass")).unwrap();
        assert_eq!(url, format!("http://user:pass@{address}/"));
        let client = proxy.apply(reqwest::Client::builder()).build().unwrap();
        let response = client
            .get("http://direct-target.invalid/proxy-check")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(reached.load(Ordering::SeqCst));
        server.abort();
    }
}
