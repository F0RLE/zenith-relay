//! BoringSSL-backed transport for provider profiles whose TLS fingerprint and
//! HTTP/1 header order are part of the official client contract.
//!
//! The runtime keeps `reqwest` for ordinary traffic. Requests that carry a
//! [`BoringTransport`] marker are executed through `wreq`, which uses
//! BoringSSL and preserves the exact HTTP/1 header order and casing described
//! by the profile.

use super::MAX_IDLE_CONNECTIONS_PER_HOST;
use super::support::CONNECT_TIMEOUT;
use crate::ProxyConfig;
use crate::providers::client_profile::{HttpVersion, TlsProfile};
use futures_util::TryStreamExt;
use reqwest::header::{CONTENT_LENGTH, HOST, HeaderMap, HeaderName, HeaderValue};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use wreq::http2::{Http2Options, PseudoId, PseudoOrder, SettingId, SettingsOrder};
use wreq::tls::trust::CertStore;
use wreq::tls::{AlpnProtocol, ExtensionType, KeyShare, TlsOptions, TlsVersion};

/// Request extension that selects the BoringSSL transport and its wire shape.
#[derive(Clone, Debug)]
pub(crate) struct BoringTransport {
    pub(crate) profile: TlsProfile,
    pub(crate) account_key: String,
    pub(crate) header_order: &'static [&'static str],
    pub(crate) header_casing: bool,
    pub(crate) http_version: HttpVersion,
    pub(crate) tls_session_cache: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct BoringError {
    #[allow(dead_code)]
    pub(crate) connect: bool,
    pub(crate) message: String,
}

impl BoringError {
    fn new(connect: bool, message: impl Into<String>) -> Self {
        Self {
            connect,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for BoringError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BoringError {}

fn describe(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        message.push_str(": ");
        message.push_str(&error.to_string());
        source = error.source();
    }
    message
}

static CLIENTS: LazyLock<Mutex<HashMap<String, wreq::Client>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `reqwest::Request` keeps extensions private in 0.13. Round-trip through
/// `http::Request` to attach request-local transport metadata.
pub(crate) fn attach(request: &mut reqwest::Request, value: BoringTransport) -> bool {
    let placeholder = reqwest::Request::new(request.method().clone(), request.url().clone());
    let current = std::mem::replace(request, placeholder);
    let Ok(mut http_request) = axum::http::Request::<reqwest::Body>::try_from(current) else {
        return false;
    };
    http_request.extensions_mut().insert(value);
    match reqwest::Request::try_from(http_request) {
        Ok(restored) => {
            *request = restored;
            true
        }
        Err(_) => false,
    }
}

pub(super) fn select(
    request: &mut reqwest::Request,
    candidate_id: &str,
) -> Option<BoringTransport> {
    let placeholder = reqwest::Request::new(request.method().clone(), request.url().clone());
    let current = std::mem::replace(request, placeholder);
    let Ok(mut http_request) = axum::http::Request::<reqwest::Body>::try_from(current) else {
        return None;
    };
    let value = http_request.extensions_mut().remove::<BoringTransport>();
    if let Ok(restored) = reqwest::Request::try_from(http_request) {
        *request = restored;
    }
    if value.is_some()
        || request.url().scheme() != "https"
        || request.url().host_str() != Some("chatgpt.com")
    {
        return value;
    }
    Some(BoringTransport {
        profile: TlsProfile::Chrome,
        account_key: candidate_id.to_string(),
        header_order: &[],
        header_casing: false,
        http_version: HttpVersion::Http2,
        tls_session_cache: true,
    })
}

#[cfg(test)]
static TEST_ROOTS: LazyLock<Mutex<Vec<Vec<u8>>>> = LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
pub(crate) fn add_test_root(der: &[u8]) {
    crate::poison::mutex(&TEST_ROOTS).push(der.to_vec());
}

const CLAUDE_CIPHERS: &str = "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:ECDHE-ECDSA-AES128-SHA:ECDHE-RSA-AES128-SHA:ECDHE-ECDSA-AES256-SHA:ECDHE-RSA-AES256-SHA:AES128-GCM-SHA256:AES256-GCM-SHA384:AES128-SHA:AES256-SHA";
const CHROME_CIPHERS: &str = "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:ECDHE-ECDSA-AES128-SHA:ECDHE-RSA-AES128-SHA:ECDHE-ECDSA-AES256-SHA:ECDHE-RSA-AES256-SHA:AES128-GCM-SHA256:AES256-GCM-SHA384:AES128-SHA:AES256-SHA";
const CLAUDE_SIGALGS: &str = "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:rsa_pss_rsae_sha512:rsa_pkcs1_sha512:ed25519:ecdsa_secp521r1_sha512:rsa_pkcs1_sha1";
const CHROME_SIGALGS: &str = "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:rsa_pss_rsae_sha512:rsa_pkcs1_sha512:ed25519:ecdsa_secp521r1_sha512:rsa_pkcs1_sha1";

const CLAUDE_EXTENSION_ORDER: &[ExtensionType] = &[
    ExtensionType::SERVER_NAME,
    ExtensionType::EXTENDED_MASTER_SECRET,
    ExtensionType::RENEGOTIATE,
    ExtensionType::SUPPORTED_GROUPS,
    ExtensionType::EC_POINT_FORMATS,
    ExtensionType::SESSION_TICKET,
    ExtensionType::APPLICATION_LAYER_PROTOCOL_NEGOTIATION,
    ExtensionType::STATUS_REQUEST,
    ExtensionType::SIGNATURE_ALGORITHMS,
    ExtensionType::CERTIFICATE_TIMESTAMP,
    ExtensionType::KEY_SHARE,
    ExtensionType::PSK_KEY_EXCHANGE_MODES,
    ExtensionType::SUPPORTED_VERSIONS,
    ExtensionType::PADDING,
    ExtensionType::PRE_SHARED_KEY,
];

fn tls_options(profile: TlsProfile) -> TlsOptions {
    let builder = TlsOptions::builder()
        .min_tls_version(TlsVersion::TLS_1_2)
        .max_tls_version(TlsVersion::TLS_1_3)
        .enable_ocsp_stapling(true)
        .enable_signed_cert_timestamps(true)
        .renegotiation(true)
        .session_ticket(true)
        .pre_shared_key(true)
        .key_shares(vec![KeyShare::X25519_MLKEM768, KeyShare::X25519]);
    match profile {
        TlsProfile::ClaudeCodeBoringSsl => builder
            .alpn_protocols([AlpnProtocol::HTTP1])
            .grease_enabled(false)
            .permute_extensions(false)
            .extension_permutation(CLAUDE_EXTENSION_ORDER)
            .cipher_list(CLAUDE_CIPHERS)
            .preserve_tls13_cipher_list(true)
            .curves_list("X25519MLKEM768:X25519:P-256:P-384")
            .sigalgs_list(CLAUDE_SIGALGS)
            .build(),
        TlsProfile::Chrome => builder
            .alpn_protocols([AlpnProtocol::HTTP2, AlpnProtocol::HTTP1])
            .grease_enabled(true)
            .permute_extensions(true)
            .cipher_list(CHROME_CIPHERS)
            .preserve_tls13_cipher_list(true)
            .curves_list("X25519MLKEM768:X25519:P-256:P-384")
            .sigalgs_list(CHROME_SIGALGS)
            .build(),
        TlsProfile::Default => builder
            .alpn_protocols([AlpnProtocol::HTTP2, AlpnProtocol::HTTP1])
            .build(),
    }
}

/// Chrome's HTTP/2 preface shape: pseudo-header order and SETTINGS order/values.
/// The official Codex client runs on Chrome's network stack, so matching only
/// the TLS ClientHello leaves a measurable HTTP/2 fingerprint difference.
fn chrome_http2_options() -> Http2Options {
    let pseudo_order = PseudoOrder::builder()
        .push(PseudoId::Method)
        .push(PseudoId::Authority)
        .push(PseudoId::Scheme)
        .push(PseudoId::Path)
        .build();
    let settings_order = SettingsOrder::builder()
        .push(SettingId::HeaderTableSize)
        .push(SettingId::EnablePush)
        .push(SettingId::InitialWindowSize)
        .push(SettingId::MaxHeaderListSize)
        .push(SettingId::EnableConnectProtocol)
        .push(SettingId::NoRfc7540Priorities)
        .build();
    Http2Options::builder()
        .header_table_size(65_536)
        .enable_push(false)
        .initial_window_size(6_291_456)
        .max_header_list_size(262_144)
        .enable_connect_protocol(true)
        .no_rfc7540_priorities(true)
        .headers_pseudo_order(pseudo_order)
        .settings_order(settings_order)
        .build()
}

fn cert_store() -> Result<CertStore, BoringError> {
    let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(AsRef::as_ref);
    #[cfg(test)]
    let test_roots = crate::poison::mutex(&TEST_ROOTS);
    #[cfg(test)]
    let all = roots
        .map(|root| root.to_vec())
        .chain(test_roots.iter().cloned())
        .collect::<Vec<_>>();
    #[cfg(test)]
    let all = all.iter().map(Vec::as_slice);
    #[cfg(not(test))]
    let all = roots;
    CertStore::from_der_certs(all)
        .map_err(|error| BoringError::new(true, format!("BoringSSL roots: {error}")))
}

fn build_client(
    marker: &BoringTransport,
    proxy: Option<&ProxyConfig>,
) -> Result<wreq::Client, BoringError> {
    let mut builder = wreq::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_nodelay(true)
        .redirect(wreq::redirect::Policy::none())
        .retry(wreq::retry::Policy::never())
        .tls_cert_store(cert_store()?)
        .tls_options(tls_options(marker.profile));
    if let Some(proxy) = proxy {
        let proxy = wreq::Proxy::all(proxy.transport_url())
            .map_err(|error| BoringError::new(true, format!("BoringSSL proxy: {error}")))?;
        builder = builder.proxy(proxy);
    }
    if marker.http_version == HttpVersion::Http11
        || marker.profile == TlsProfile::ClaudeCodeBoringSsl
    {
        builder = builder.http1_only();
    }
    if marker.profile == TlsProfile::Chrome {
        builder = builder.http2_options(chrome_http2_options());
    }
    builder
        .build()
        .map_err(|error| BoringError::new(true, format!("BoringSSL client: {error}")))
}

fn client_for(
    marker: &BoringTransport,
    proxy: Option<&ProxyConfig>,
) -> Result<wreq::Client, BoringError> {
    #[cfg(test)]
    {
        let _ = (&CLIENTS, &marker.account_key, marker.tls_session_cache);
        build_client(marker, proxy)
    }
    #[cfg(not(test))]
    {
        let proxy_url = proxy.map(ProxyConfig::transport_url).unwrap_or_default();
        let key = format!(
            "{:?}|{}|{}|{:?}|{}",
            marker.profile,
            marker.account_key,
            proxy_url,
            marker.http_version,
            marker.tls_session_cache
        );
        if let Some(client) = crate::poison::mutex(&CLIENTS).get(&key).cloned() {
            return Ok(client);
        }
        let client = build_client(marker, proxy)?;
        let mut clients = crate::poison::mutex(&CLIENTS);
        if clients.len() >= 256 {
            clients.clear();
        }
        clients.insert(key, client.clone());
        Ok(client)
    }
}

fn host_header(url: &url::Url) -> Option<String> {
    let host = url.host_str()?;
    let port = url
        .port()
        .filter(|port| Some(*port) != url.port_or_known_default());
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

fn prepare_headers(
    marker: &BoringTransport,
    url: &url::Url,
    headers: &mut HeaderMap,
    body_len: usize,
) -> Result<(), BoringError> {
    if marker.header_order.is_empty() {
        return Ok(());
    }
    if marker.header_order.contains(&"Host")
        && !headers.contains_key(HOST)
        && let Some(host) = host_header(url)
    {
        let value = HeaderValue::from_str(&host)
            .map_err(|_| BoringError::new(false, "invalid Host header"))?;
        headers.insert(HeaderName::from_static("host"), value);
    }
    if marker.header_order.contains(&"Content-Length") && !headers.contains_key(CONTENT_LENGTH) {
        headers.insert(CONTENT_LENGTH, HeaderValue::from(body_len));
    }
    Ok(())
}

fn orig_headers(marker: &BoringTransport) -> wreq::header::OrigHeaderMap {
    let mut orig = wreq::header::OrigHeaderMap::new();
    if marker.header_casing {
        for name in marker.header_order {
            orig.insert(*name);
        }
    }
    orig
}

pub(crate) async fn execute(
    request: reqwest::Request,
    marker: &BoringTransport,
    proxy: Option<&ProxyConfig>,
) -> Result<reqwest::Response, BoringError> {
    let client = client_for(marker, proxy)?;
    let method = request.method().clone();
    let url = request.url().clone();
    let mut headers = request.headers().clone();
    let body = request
        .body()
        .and_then(reqwest::Body::as_bytes)
        .map(<[u8]>::to_vec)
        .unwrap_or_default();
    let timeout = request.timeout().copied();
    prepare_headers(marker, &url, &mut headers, body.len())?;
    let mut builder = client
        .request(method, url.as_str())
        .headers(headers)
        .body(body);
    if !marker.header_order.is_empty() && marker.header_casing {
        builder = builder.orig_headers(orig_headers(marker));
    }
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    if marker.http_version == HttpVersion::Http11 {
        builder = builder.version(axum::http::Version::HTTP_11);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| BoringError::new(error.is_connect(), describe(&error)))?;
    let status = response.status();
    let version = response.version();
    let headers = response.headers().clone();
    let stream = response
        .bytes_stream()
        .map_err(|error| std::io::Error::other(error.to_string()));
    let body = reqwest::Body::wrap_stream(stream);
    let builder = reqwest::ResponseBuilderExt::url(
        axum::http::Response::builder()
            .status(status)
            .version(version),
        url,
    );
    let response = builder
        .body(body)
        .map_err(|error| BoringError::new(false, error.to_string()))?;
    let mut response = reqwest::Response::from(response);
    *response.headers_mut() = headers;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::auth_fixture;
    use crate::providers::client_profile::CLAUDE_MESSAGES_HEADER_ORDER;

    #[test]
    fn unmarked_requests_keep_their_original_client_path_and_payload() {
        let mut request = reqwest::Client::new()
            .post("https://supplier.test/v1/messages")
            .header("x-test", "fixture")
            .body("payload")
            .build()
            .unwrap();
        assert!(select(&mut request, "fixture").is_none());
        assert_eq!(request.headers()["x-test"], "fixture");
        assert_eq!(request.body().unwrap().as_bytes().unwrap(), b"payload");
    }

    #[tokio::test]
    async fn claude_profile_uses_boring_tls_and_exact_header_order() {
        let payload = br#"{"id":"msg_test","type":"message","content":[]}"#;
        let (client, proxy, cert_der, peer) = auth_fixture::serve_gated_parts(
            vec!["api.anthropic.com".into()],
            std::future::ready(vec![(
                "api.anthropic.com".into(),
                "POST /v1/messages?beta=true".into(),
                200,
                "application/json",
                payload.to_vec(),
            )]),
            "",
            |_| std::future::ready(()),
            None,
        )
        .await;
        drop(client);
        add_test_root(&cert_der);
        let proxy = ProxyConfig::parse(&proxy).unwrap();
        let mut request = reqwest::Client::new()
            .post("https://api.anthropic.com/v1/messages?beta=true")
            .body(br#"{"model":"claude-sonnet-4-5","messages":[]}"#.to_vec())
            .build()
            .unwrap();
        for name in CLAUDE_MESSAGES_HEADER_ORDER.iter().rev() {
            if matches!(*name, "Host" | "Content-Length") {
                continue;
            }
            let value = match *name {
                "Accept" => "application/json",
                "Authorization" => "Bearer synthetic",
                "Content-Type" => "application/json",
                "Connection" => "keep-alive",
                "Accept-Encoding" => "gzip, deflate, br, zstd",
                _ => "fixture",
            };
            request.headers_mut().insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_static(value),
            );
        }
        let marker = BoringTransport {
            profile: TlsProfile::ClaudeCodeBoringSsl,
            account_key: "boring-test".into(),
            header_order: CLAUDE_MESSAGES_HEADER_ORDER,
            header_casing: true,
            http_version: HttpVersion::Http11,
            tls_session_cache: true,
        };
        let response = execute(request, &marker, Some(&proxy)).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), payload);
        let sent = peer.await.unwrap();
        assert_eq!(sent.len(), 1);
        let names = sent[0]
            .headers
            .lines()
            .skip(1)
            .take_while(|line| !line.is_empty())
            .map(|line| line.split_once(':').unwrap().0)
            .collect::<Vec<_>>();
        assert_eq!(names, CLAUDE_MESSAGES_HEADER_ORDER);
        assert!(sent[0].headers.contains("Host: api.anthropic.com\r\n"));
        assert!(sent[0].headers.contains(&format!(
            "Content-Length: {}\r\n",
            br#"{"model":"claude-sonnet-4-5","messages":[]}"#.len()
        )));
    }

    #[test]
    fn chrome_http2_options_match_chrome_pseudo_and_settings_order() {
        let options = chrome_http2_options();
        let pseudo = options
            .headers_pseudo_order
            .as_ref()
            .expect("Chrome pseudo order")
            .into_iter()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(
            &pseudo[..4],
            &[
                PseudoId::Method,
                PseudoId::Authority,
                PseudoId::Scheme,
                PseudoId::Path
            ]
        );
        let settings = options
            .settings_order
            .as_ref()
            .expect("Chrome settings order")
            .into_iter()
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(
            &settings[..6],
            &[
                SettingId::HeaderTableSize,
                SettingId::EnablePush,
                SettingId::InitialWindowSize,
                SettingId::MaxHeaderListSize,
                SettingId::EnableConnectProtocol,
                SettingId::NoRfc7540Priorities
            ]
        );
        assert_eq!(options.header_table_size, Some(65_536));
        assert_eq!(options.enable_push, Some(false));
        assert_eq!(options.initial_window_size, 6_291_456);
        assert_eq!(options.max_header_list_size, Some(262_144));
        assert_eq!(options.enable_connect_protocol, Some(true));
        assert_eq!(options.no_rfc7540_priorities, Some(true));
    }

    #[tokio::test]
    async fn chrome_profile_uses_boring_tls_with_http_fallback() {
        let payload = br#"{"ok":true}"#;
        let (client, proxy, cert_der, peer) = auth_fixture::serve_gated_parts(
            vec!["chatgpt.com".into()],
            std::future::ready(vec![(
                "chatgpt.com".into(),
                "GET /backend-api/codex/responses".into(),
                200,
                "application/json",
                payload.to_vec(),
            )]),
            "",
            |_| std::future::ready(()),
            None,
        )
        .await;
        drop(client);
        add_test_root(&cert_der);
        let proxy = ProxyConfig::parse(&proxy).unwrap();
        let request = reqwest::Client::new()
            .get("https://chatgpt.com/backend-api/codex/responses")
            .build()
            .unwrap();
        let marker = BoringTransport {
            profile: TlsProfile::Chrome,
            account_key: "chrome-test".into(),
            header_order: &[],
            header_casing: false,
            http_version: HttpVersion::Http2,
            tls_session_cache: true,
        };
        let response = execute(request, &marker, Some(&proxy)).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), payload);
        assert_eq!(peer.await.unwrap().len(), 1);
    }
}
