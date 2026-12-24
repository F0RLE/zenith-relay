//! Direct Claude Messages execution. The connector owns the credential and
//! the common dispatcher owns the send, retries, streaming and settlement.
use crate::protocol::message_threads;
use crate::providers::client_profile::{
    ClientClassifier, ClientProfile, ClientProvider, CompressionProfile, CredentialKind,
    HttpVersion,
};
use crate::providers::partner::Provider;
use crate::transport::{is_credential_header, media_type, single_header};
use crate::{SourceProtocolBindingKey, UpstreamProtocol};
use reqwest::{Method, RequestBuilder, Url, header};
use serde_json::Value;

mod cloak;
pub(crate) mod mcp;

pub(crate) const API_ROOT: &str = "https://api.anthropic.com/v1";
pub(crate) const DEFAULT_VERSION: &str = "2023-06-01";
const OAUTH: &str = "oauth-2025-04-20";
pub(crate) const COUNT: &str = "token-counting-2024-11-01";
const LONG_CACHE: &str = "extended-cache-ttl-2025-04-11";
const EFFORT: &str = "effort-2025-11-24";
const STRUCTURED: &str = "structured-outputs-2025-12-15";
const BETA: &str = "anthropic-beta";

pub(crate) fn is_messages_endpoint(url: &Url) -> bool {
    url.as_str().strip_prefix(API_ROOT) == Some("/messages")
}

// Derive options from the final Messages representation, not the client
// protocol, a model-name heuristic or a second parse of the serialized body.
#[derive(Clone, Copy, Default)]
pub(crate) struct Generation {
    effort: bool,
    structured: bool,
    advanced_tools: bool,
    fast: bool,
    long_cache: bool,
    thinking_binding: bool,
    thinking_updates: bool,
}

impl Generation {
    pub(crate) fn from_body(body: &Value) -> Self {
        Self::read(body, None)
    }

    pub(crate) fn with_cache_policy(body: &Value, long_cache: bool) -> Self {
        Self::read(body, Some(long_cache))
    }

    // Hosted has already validated every cache marker. Counts never need
    // the generation TTL flag. Only scan history for a fresh Desktop turn.
    fn read(body: &Value, long_cache: Option<bool>) -> Self {
        fn long(block: &Value) -> bool {
            block["cache_control"]["ttl"] == "1h"
        }
        fn marked(blocks: &Value) -> bool {
            blocks
                .as_array()
                .is_some_and(|parts| parts.iter().any(long))
        }
        let mut profile = Self {
            effort: body["output_config"]["effort"].is_string(),
            structured: body["output_config"]["format"].is_object(),
            advanced_tools: false,
            fast: body["speed"] == "fast",
            long_cache: long_cache.unwrap_or_else(|| long(body)),
            thinking_binding: body["thinking"]["block_binding"].is_object(),
            thinking_updates: body["thinking"]["display"] == "updates"
                && body["thinking"]["type"] != "disabled",
        };
        if let Some(tools) = body["tools"].as_array() {
            for tool in tools {
                profile.structured |= tool["strict"] == true;
                profile.advanced_tools |= tool["defer_loading"] == true
                    || tool["allowed_callers"].is_array()
                    || tool["input_examples"].is_array();
                if long_cache.is_none() && !profile.long_cache {
                    profile.long_cache = long(tool);
                }
            }
        }
        if long_cache.is_none() && !profile.long_cache {
            profile.long_cache = marked(&body["system"])
                || body["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| marked(&message["content"]))
                });
        }
        profile
    }

    fn flags(self) -> impl Iterator<Item = &'static str> {
        [
            (self.effort, EFFORT),
            (self.structured, STRUCTURED),
            (self.advanced_tools, "advanced-tool-use-2025-11-20"),
            (self.fast, "fast-mode-2026-02-01"),
            (self.long_cache, LONG_CACHE),
            (
                self.thinking_binding,
                "thinking-binding-controls-2026-08-01",
            ),
            (self.thinking_updates, "thinking-display-updates-2026-08-18"),
        ]
        .into_iter()
        .filter_map(|(active, flag)| active.then_some(flag))
    }

    pub(crate) fn apply(self, headers: &mut header::HeaderMap) {
        for flag in self.flags() {
            headers.append(BETA, header::HeaderValue::from_static(flag));
        }
    }

    pub(crate) fn for_count(body: &Value) -> Self {
        Self {
            fast: false,
            ..Self::with_cache_policy(body, false)
        }
    }

    /// Public clients may declare capabilities already selected by the
    /// validated body, but cannot add independent upstream options.
    pub(crate) fn accepts(self, flag: &str) -> bool {
        self.flags().any(|selected| flag == selected)
    }

    /// A count header must name the read operation exactly once. Other
    /// assertions can only describe controls already present in this input.
    pub(crate) fn accepts_count_beta(self, header: &str) -> bool {
        let mut count = false;
        for flag in header.split(',').map(str::trim) {
            match flag {
                COUNT if !count => count = true,
                EFFORT | STRUCTURED if self.accepts(flag) => (),
                _ => return false,
            }
        }
        count
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Executor {
    native: bool,
    oauth: bool,
    profile: ClientProfile,
}

impl Executor {
    pub(crate) fn native(oauth: bool) -> Self {
        Self {
            native: true,
            oauth,
            profile: ClientProfile::for_partner(
                Provider::Claude,
                "public-claude-profile",
                if oauth {
                    CredentialKind::OAuthGrant
                } else {
                    CredentialKind::ApiKey
                },
            ),
        }
    }

    /// Select on the connector's physical endpoint, never the public model
    /// name, a caller header, or the URL supplied to the request builder.
    #[cfg(test)]
    pub(crate) fn select(
        endpoint: &Url,
        binding: SourceProtocolBindingKey,
        oauth: bool,
    ) -> Option<Self> {
        Self::select_for_account(endpoint, binding, oauth, "public-claude-profile")
    }

    pub(crate) fn select_for_account(
        endpoint: &Url,
        binding: SourceProtocolBindingKey,
        oauth: bool,
        account_key: &str,
    ) -> Option<Self> {
        if binding.adapter.upstream_protocol(binding.wire_api) != UpstreamProtocol::Messages
            || !is_messages_endpoint(endpoint)
        {
            return None;
        }
        Some(Self {
            native: binding.adapter.is_passthrough(),
            oauth,
            profile: ClientProfile::for_partner(
                Provider::Claude,
                account_key,
                if oauth {
                    CredentialKind::OAuthGrant
                } else {
                    CredentialKind::ApiKey
                },
            ),
        })
    }

    // The upstream grant, never the downstream client's key or headers,
    // determines whether the OAuth extension is sent.
    fn betas(&self, headers: &mut header::HeaderMap, count: bool) -> Option<()> {
        let mut seen = std::collections::HashSet::new();
        let mut merged = String::new();
        let flags = self
            .oauth
            .then_some(OAUTH.as_bytes())
            .into_iter()
            .chain(
                message_threads::betas(headers)
                    .filter(|flag| !flag.starts_with(b"oauth-") && *flag != COUNT.as_bytes()),
            )
            .chain(count.then_some(COUNT.as_bytes()));
        for flag in flags {
            if !seen.insert(flag) {
                continue;
            }
            if !merged.is_empty() {
                merged.push(',');
            }
            merged.push_str(std::str::from_utf8(flag).ok()?);
        }
        if merged.is_empty() {
            headers.remove(BETA);
        } else {
            headers.insert(BETA, header::HeaderValue::from_str(&merged).ok()?);
        }
        Some(())
    }

    /// Check the actual wire target before attaching an API key or OAuth
    /// grant and before consuming a Hosted claim. The body is rewritten only
    /// when the selected policy says to cloak; native passthrough keeps the
    /// already prepared tool catalog, signatures and history untouched.
    pub(crate) fn prepare(
        self,
        builder: RequestBuilder,
    ) -> Option<(RequestBuilder, Option<mcp::AliasDecoder>)> {
        self.prepare_bounded(builder, None)
    }

    pub(crate) fn prepare_bounded(
        self,
        builder: RequestBuilder,
        limit: Option<usize>,
    ) -> Option<(RequestBuilder, Option<mcp::AliasDecoder>)> {
        let (client, request) = builder.build_split();
        let mut request = request.ok()?;
        let headers = request.headers();
        if request.method() != Method::POST
            || headers
                .keys()
                .any(|name| is_credential_header(name.as_str()))
            || !single_header(headers, "content-type")
                .and_then(media_type)?
                .eq_ignore_ascii_case("application/json")
        {
            return None;
        }
        let version = single_header(headers, "anthropic-version")?
            .to_str()
            .ok()?
            .to_string();
        if version.trim().is_empty() || version.contains(',') {
            return None;
        }
        let count = match request.url().as_str().strip_prefix(API_ROOT)? {
            "/messages" | "/messages?beta=true" => false,
            "/messages/count_tokens" | "/messages/count_tokens?beta=true" if self.native => true,
            _ => return None,
        };
        if !self.native
            && (headers.contains_key("anthropic-workspace-id")
                || headers.contains_key("anthropic-user-profile-id"))
        {
            return None;
        }
        if message_threads::betas(headers).any(|flag| flag == message_threads::BETA.as_bytes())
            && (!self.native || count || version != message_threads::VERSION)
        {
            return None;
        }
        if headers.contains_key(header::ACCEPT) {
            let accept = single_header(headers, "accept")?;
            if accept != "application/json" && (accept != "text/event-stream" || count) {
                return None;
            }
        } else {
            request.headers_mut().insert(
                header::ACCEPT,
                header::HeaderValue::from_static("application/json"),
            );
        }

        let body_bytes = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .map(<[u8]>::to_vec);
        if let Some(limit) = limit
            && body_bytes.as_ref()?.len() > limit
        {
            return None;
        }
        let body_value = body_bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let should_cloak = body_value.as_ref().is_some_and(|body| {
            self.profile.policy().should_cloak(ClientClassifier::detect(
                ClientProvider::ClaudeCode,
                request.headers(),
                body,
            ))
        });
        let mut decoder = None;
        if should_cloak {
            let mut body = body_value.expect("checked above");
            let outcome = cloak::apply(
                &mut body,
                &self.profile,
                request.headers(),
                count,
                crate::unix_time_ms(),
            );
            decoder = outcome.aliases.map(mcp::AliasDecoder::new);
            let mut wire_body = outcome.body_bytes;
            // A smaller compressed transfer cannot authorize a larger
            // converted request than the reviewed supplier limit.
            if limit.is_some_and(|limit| wire_body.len() > limit) {
                return None;
            }
            if let CompressionProfile::Gzip { min_bytes } = self.profile.transport().compression
                && !request.headers().contains_key(header::CONTENT_ENCODING)
                && let Some(compressed) = cloak::gzip_body(&wire_body, min_bytes)
            {
                wire_body = compressed;
                request.headers_mut().insert(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static("gzip"),
                );
            }
            *request.body_mut() = Some(wire_body.into());
            request.headers_mut().remove(header::CONTENT_LENGTH);
            let identity_headers = self.profile.claude_headers(
                &outcome.session_id,
                &outcome.prompt_id,
                &outcome.client_request_id,
                count,
            );
            let headers = request.headers_mut();
            for name in [
                "user-agent",
                "x-app",
                "anthropic-dangerous-direct-browser-access",
                "anthropic-version",
                "anthropic-beta",
                "x-stainless-retry-count",
                "x-stainless-runtime",
                "x-stainless-lang",
                "x-stainless-timeout",
                "x-stainless-arch",
                "x-stainless-os",
                "x-stainless-package-version",
                "x-stainless-runtime-version",
                "x-claude-code-session-id",
                "x-client-request-id",
                "x-claude-code-prompt-id",
                "x-claude-1p-request-class",
                "x-claude-code-request-class",
                "x-claude-code-sandy-plover",
                "accept",
                "accept-encoding",
                "connection",
            ] {
                headers.remove(name);
            }
            for (name, value) in &identity_headers {
                headers.insert(name.clone(), value.clone());
            }
            if version == message_threads::VERSION {
                headers.insert(
                    "anthropic-version",
                    header::HeaderValue::from_str(&version).ok()?,
                );
            }
            if !outcome.betas.is_empty() {
                headers.insert(
                    BETA,
                    header::HeaderValue::from_str(&outcome.betas.join(",")).ok()?,
                );
            }
            if self.profile.transport().http_version == HttpVersion::Http11 {
                *request.version_mut() = reqwest::Version::HTTP_11;
            }
        } else {
            self.betas(request.headers_mut(), count)?;
        }
        if !self.profile.transport().http3 {
            request
                .headers_mut()
                .insert("x-relay-no-http3", header::HeaderValue::from_static("1"));
        }
        if request.headers().contains_key(BETA) {
            request.url_mut().set_query(Some("beta=true"));
        }
        #[cfg(feature = "desktop-transport")]
        if self.profile.transport().tls
            == crate::providers::client_profile::TlsProfile::ClaudeCodeBoringSsl
        {
            crate::runtime::boring_transport::attach(
                &mut request,
                crate::runtime::boring_transport::BoringTransport {
                    profile: self.profile.transport().tls,
                    account_key: self.profile.account_key().to_string(),
                    header_order: if should_cloak {
                        self.profile.transport().header_order
                    } else {
                        &[]
                    },
                    header_casing: should_cloak && self.profile.transport().header_casing,
                    http_version: self.profile.transport().http_version,
                    tls_session_cache: self.profile.transport().tls_session_cache,
                },
            );
        }
        Some((RequestBuilder::from_parts(client, request), decoder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceAdapter, WireApi};

    fn native() -> Executor {
        Executor::native(false)
    }

    fn bridge() -> Executor {
        Executor {
            native: false,
            oauth: true,
            profile: ClientProfile::for_partner(
                Provider::Claude,
                "public-claude-profile",
                CredentialKind::OAuthGrant,
            ),
        }
    }

    #[test]
    fn extended_headers_are_request_local_and_only_selected_from_envelope_fields() {
        let mut headers = header::HeaderMap::new();
        let mut body = serde_json::json!({
            "tools":[{"name":"lookup","input_schema":{"type":"object","speed":"fast"}}],
            "messages":[{"role":"assistant","content":[{"type":"tool_use",
                "input":{"cache_control":{"ttl":"1h"},"output_config":{"effort":"high"}}}]}]
        });
        Generation::from_body(&body).apply(&mut headers);
        assert!(headers.is_empty());
        let mut short = header::HeaderMap::new();
        body["cache_control"] = serde_json::json!({"type":"ephemeral","ttl":"5m"});
        Generation::from_body(&body).apply(&mut short);
        bridge().betas(&mut short, false).unwrap();
        assert_eq!(short[BETA], OAUTH);
        body["tools"][0]["defer_loading"] = true.into();
        body["system"] =
            serde_json::json!([{"type":"text","text":"prefix","cache_control":{"ttl":"1h"}}]);
        body["output_config"] =
            serde_json::json!({"effort":"high","format":{"type":"json_schema"}});
        Generation::from_body(&body).apply(&mut headers);
        bridge().betas(&mut headers, false).unwrap();
        assert_eq!(headers.get_all(BETA).iter().count(), 1);
        assert_eq!(
            headers[BETA],
            "oauth-2025-04-20,effort-2025-11-24,structured-outputs-2025-12-15,advanced-tool-use-2025-11-20,extended-cache-ttl-2025-04-11"
        );
        let mut key = header::HeaderMap::new();
        key.insert(BETA, header::HeaderValue::from_static(OAUTH));
        key.append(BETA, header::HeaderValue::from_static("oauth-other"));
        key.append(BETA, header::HeaderValue::from_static(COUNT));
        native().betas(&mut key, false).unwrap();
        assert!(key.is_empty());
    }

    #[test]
    fn only_the_direct_messages_binding_selects_the_executor() {
        let endpoint = Url::parse(&format!("{API_ROOT}/messages")).unwrap();
        let native = SourceProtocolBindingKey {
            wire_api: WireApi::Messages,
            adapter: SourceAdapter::Native,
        };
        assert!(
            Executor::select(&endpoint, native, false)
                .is_some_and(|executor| executor.native && !executor.oauth)
        );
        let responses = SourceProtocolBindingKey {
            wire_api: WireApi::Responses,
            adapter: SourceAdapter::Native,
        };
        assert!(Executor::select(&endpoint, responses, false).is_none());
        let bridge = SourceProtocolBindingKey {
            adapter: SourceAdapter::ResponsesToMessages,
            ..responses
        };
        assert!(
            Executor::select(&endpoint, bridge, true)
                .is_some_and(|executor| !executor.native && executor.oauth)
        );
        for other in [
            "https://api.anthropic.com.invalid/v1/messages",
            "https://api.anthropic.com:8443/v1/messages",
            "https://api.anthropic.com/compat/v1/messages",
            "https://compatible.test/v1/messages",
        ] {
            let url = Url::parse(other).unwrap();
            assert!(Executor::select(&url, native, false).is_none());
            assert!(Executor::select(&url, bridge, true).is_none());
        }
    }

    #[test]
    fn preparation_does_not_reencode_body_or_accept_a_foreign_authority() {
        let client = reqwest::Client::new();
        let body = r#"{ "messages": [], "tools": [], "stream": true }"#;
        let post = |url: &str| {
            client
                .post(url)
                .header("anthropic-version", message_threads::VERSION)
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
        };
        let messages = format!("{API_ROOT}/messages");
        let thread = format!("{messages}?beta=true");
        for executor in [native(), bridge()] {
            let (request, _) = executor
                .clone()
                .prepare(post(&messages).header(header::ACCEPT, "text/event-stream"))
                .unwrap();
            let request = request.build().unwrap();
            let wire: Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(wire["messages"], serde_json::json!([]));
            assert_eq!(wire["tools"], serde_json::json!([]));
            assert_eq!(wire["stream"], true);
            assert_eq!(
                request.headers()[header::ACCEPT],
                if executor.oauth {
                    "application/json"
                } else {
                    "text/event-stream"
                }
            );
            for bad in [
                post("https://other.test/v1/messages"),
                post(&format!("{API_ROOT}/models")),
                post(&format!("{messages}?unknown=true")),
                post(&messages).header("anthropic-version", "different"),
                post(&messages).header("x-api-key", "synthetic"),
                post(&messages).bearer_auth("synthetic"),
                post(&format!("{thread}&beta=true")),
            ] {
                assert!(executor.clone().prepare(bad).is_none());
            }
        }
        let beta = |url: &str| post(url).header("anthropic-beta", message_threads::BETA);
        assert!(native().prepare(beta(&thread)).is_some());
        assert!(bridge().prepare(beta(&thread)).is_none());
        assert!(bridge().prepare(beta(&messages)).is_none());
        assert!(
            bridge()
                .prepare(post(&messages).header("anthropic-workspace-id", "foreign"))
                .is_none()
        );
        let count = format!("{messages}/count_tokens");
        assert!(bridge().prepare(post(&count)).is_none());
        assert!(
            native()
                .prepare(post(&count).header(header::ACCEPT, "text/event-stream"))
                .is_none()
        );
    }

    #[test]
    fn oauth_bridge_cloaks_body_headers_and_uses_http1() {
        let client = reqwest::Client::new();
        let body = serde_json::json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1024,
            "system": "You are a helpful coding assistant.",
            "messages": [{"role": "user", "content": "hello"}],
            "thinking": {"type": "adaptive"}
        });
        let (request, _) = bridge()
            .prepare(
                client
                    .post(format!("{API_ROOT}/messages"))
                    .header("anthropic-version", DEFAULT_VERSION)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
            )
            .unwrap();
        let request = request.build().unwrap();
        assert_eq!(request.version(), reqwest::Version::HTTP_11);
        assert_eq!(request.headers()["x-relay-no-http3"], "1");
        let api_key = Executor {
            native: true,
            oauth: false,
            profile: ClientProfile::for_partner(
                Provider::Claude,
                "api-key",
                crate::providers::client_profile::CredentialKind::ApiKey,
            ),
        };
        let api_key_request = api_key
            .prepare(
                client
                    .post(format!("{API_ROOT}/messages"))
                    .header("anthropic-version", "2023-06-01")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(
                        serde_json::json!({"model":"claude-sonnet-4-5","max_tokens":16,"messages":[{"role":"user","content":"hi"}]})
                            .to_string(),
                    ),
            )
            .unwrap()
            .0
            .build()
            .unwrap();
        assert_eq!(api_key_request.headers()["x-relay-no-http3"], "1");
        assert_eq!(
            request.headers()["user-agent"],
            "claude-cli/2.1.353 (external, cli)"
        );
        assert_eq!(request.headers()["x-app"], "cli");
        assert_eq!(request.headers()["accept"], "application/json");
        assert_eq!(
            request.headers()["accept-encoding"],
            "gzip, deflate, br, zstd"
        );
        assert!(request.headers().contains_key("x-claude-code-session-id"));
        assert!(request.headers().contains_key("x-client-request-id"));
        let beta = request.headers()["anthropic-beta"].to_str().unwrap();
        assert!(beta.contains("oauth-2025-04-20"));
        assert!(beta.contains("claude-code-20250219"));
        let parsed: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert!(
            parsed["system"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("x-anthropic-billing-header: cc_version=2.1.353.")
        );
        assert_eq!(
            parsed["system"][1]["text"],
            "You are Claude Code, Anthropic's official CLI for Claude."
        );
        assert_eq!(parsed["messages"][1]["role"], "system");
        let user_id: Value =
            serde_json::from_str(parsed["metadata"]["user_id"].as_str().unwrap()).unwrap();
        assert_eq!(user_id["device_id"].as_str().unwrap().len(), 64);
        assert!(user_id["session_id"].as_str().is_some());
        assert_eq!(user_id["cc_entrypoint"], "cli");
        assert!(parsed["diagnostics"].is_object());
        assert!(parsed["context_management"].is_object());
    }

    #[test]
    fn large_cloaked_body_is_gzipped() {
        let client = reqwest::Client::new();
        let body = serde_json::json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "x".repeat(8192)}]
        });
        let (request, _) = bridge()
            .prepare(
                client
                    .post(format!("{API_ROOT}/messages"))
                    .header("anthropic-version", DEFAULT_VERSION)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
            )
            .unwrap();
        let request = request.build().unwrap();
        assert_eq!(request.headers()[header::CONTENT_ENCODING], "gzip");
        let compressed = request.body().unwrap().as_bytes().unwrap();
        let mut decoder = flate2::read::GzDecoder::new(compressed);
        let mut decoded = String::new();
        std::io::Read::read_to_string(&mut decoder, &mut decoded).unwrap();
        let parsed: Value = serde_json::from_str(&decoded).unwrap();
        assert!(
            parsed["system"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("x-anthropic-billing-header:")
        );
    }
}
