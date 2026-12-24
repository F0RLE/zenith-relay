//! Fixed RPC destinations for protected grants. Neither the customer body nor
//! a source URL can select an adapter, project, authorization or billing mode.
use super::{INVALID, Provider, Result, exchange, parts};
use crate::protocol::sse::{EventCursor, append_json_event, event_data};
use reqwest::{Client, RequestBuilder, Response, ResponseBuilderExt, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod catalog;
mod cloud;
pub(super) use cloud::load_project;
mod devin;
mod proto;
pub(crate) mod seat;
#[cfg(test)]
mod tests;

pub(super) const GOOGLE_ROOT: &str = "https://cloudcode-pa.googleapis.com/v1internal";
pub(super) const DEVIN_ROOT: &str = "https://server.codeium.com/exa.api_server_pb.ApiServerService";
const GOOGLE_STREAM: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse";
const GOOGLE_GENERATE: &str = "https://cloudcode-pa.googleapis.com/v1internal:generateContent";
const DEVIN_CHAT: &str =
    "https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage";
const LIMIT: usize = 16 * 1024 * 1024;
const BAD_WIRE: &str = "invalid partner RPC response";
const UNSUPPORTED: &str = "unsupported partner RPC request";

pub(crate) fn endpoint(provider: Provider, stream: bool) -> Option<&'static str> {
    match provider {
        Provider::Antigravity if stream => Some(GOOGLE_STREAM),
        Provider::Antigravity => Some(GOOGLE_GENERATE),
        Provider::Devin => Some(DEVIN_CHAT),
        _ => None,
    }
}

pub(super) fn project_id(id: &str) -> Option<&str> {
    (id.len() <= 128
        && id.as_bytes().first()?.is_ascii_lowercase()
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then_some(id)
}

fn strict(bytes: &[u8]) -> Result<Value> {
    let value = crate::strict_json::parse_slice(bytes).map_err(|_| BAD_WIRE)?;
    (value.is_object() && value.get("error").is_none())
        .then_some(value)
        .ok_or(BAD_WIRE)
}

fn id() -> String {
    uuid::Builder::from_random_bytes(rand::random())
        .into_uuid()
        .to_string()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn stable_uuid(domain: &str, key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(domain.as_bytes());
    digest.update([0]);
    digest.update(key.as_bytes());
    let digest = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

fn antigravity_session_id(input: &[u8]) -> String {
    (fnv1a(input) as i64).to_string()
}

fn google_progress(contents: &Value) -> (u32, u32) {
    let mut turns = 0u32;
    let mut results = 0u32;
    if let Some(items) = contents.as_array() {
        for item in items {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("");
            let is_model =
                role.eq_ignore_ascii_case("model") || role.eq_ignore_ascii_case("assistant");
            let mut generated = false;
            if let Some(parts) = item.get("parts").and_then(Value::as_array) {
                for part in parts {
                    if part.get("functionResponse").is_some()
                        || part.get("function_response").is_some()
                    {
                        results = results.saturating_add(1);
                    } else if is_model {
                        generated = true;
                    }
                }
            }
            if generated {
                turns = turns.saturating_add(1);
            }
        }
    }
    (turns, results)
}

fn google_request_field(name: &str) -> bool {
    matches!(
        name,
        "contents"
            | "continuationToken"
            | "systemInstruction"
            | "system_instruction"
            | "generationConfig"
            | "generation_config"
            | "tools"
            | "toolConfig"
            | "tool_config"
            | "safetySettings"
            | "safety_settings"
    )
}

#[derive(Clone, Copy)]
pub(crate) enum Rpc<'a> {
    Google {
        project: &'a str,
        device_key: &'a str,
    },
    Devin {
        session: &'a str,
        device_key: &'a str,
    },
}

impl<'a> Rpc<'a> {
    pub(crate) fn from_grant(key: &'a str, device_key: &'a str) -> Option<Self> {
        match parts(key)? {
            (Provider::Antigravity, Some(project), _) => Some(Self::Google {
                project,
                device_key,
            }),
            (Provider::Devin, _, session) => Some(Self::Devin {
                session,
                device_key,
            }),
            _ => None,
        }
    }

    pub(crate) fn catalog(self, client: &Client) -> RequestBuilder {
        match self {
            Self::Google {
                project,
                device_key,
            } => client
                .post("https://cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels")
                .headers(super::client::antigravity_headers(device_key))
                .header("x-goog-user-project", project)
                .header("x-relay-no-http3", "1")
                .version(reqwest::Version::HTTP_11)
                .json(&json!({"project":project})),
            Self::Devin {
                session,
                device_key,
            } => client
                .post("https://server.codeium.com/exa.api_server_pb.ApiServerService/GetCliModelConfigs")
                .header(header::CONTENT_TYPE, "application/proto")
                .header("connect-protocol-version", "1")
                .header("x-relay-no-http3", "1")
                .body(devin::metadata(session, device_key)),
        }
    }

    pub(crate) fn prepare(
        self,
        request: RequestBuilder,
        model: &str,
    ) -> Result<(RequestBuilder, Decoder)> {
        self.prepare_dialog(request, model, super::Dialog::default())
    }

    pub(crate) fn prepare_dialog(
        self,
        request: RequestBuilder,
        model: &str,
        dialog: super::Dialog<'_>,
    ) -> Result<(RequestBuilder, Decoder)> {
        self.prepare_bounded(request, model, dialog, None)
    }

    pub(crate) fn prepare_bounded(
        self,
        request: RequestBuilder,
        model: &str,
        dialog: super::Dialog<'_>,
        conversion_limit: Option<usize>,
    ) -> Result<(RequestBuilder, Decoder)> {
        let (client, request) = request.build_split();
        let mut request = request.map_err(|_| UNSUPPORTED)?;
        if request.method() != reqwest::Method::POST || !crate::is_hosted_model_id(model) {
            return Err(UNSUPPORTED);
        }
        let bytes = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .ok_or(UNSUPPORTED)?;
        if bytes.len() > LIMIT {
            return Err(UNSUPPORTED);
        }
        let native_request_reason = request
            .headers()
            .get("x-goog-request-reason")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.contains(['\r', '\n']))
            .map(str::to_owned);
        let native_request_type = request
            .headers()
            .get("x-vertex-ai-llm-shared-request-type")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.contains(['\r', '\n']))
            .map(str::to_owned);
        let mut body = crate::strict_json::parse_slice(bytes).map_err(|_| UNSUPPORTED)?;
        let url = request.url().as_str();
        let (stream, payload, chat) = match self {
            Self::Google {
                project,
                device_key,
            } => {
                if !matches!(url, GOOGLE_GENERATE | GOOGLE_STREAM)
                    || !crate::is_hosted_bare_model_id(model)
                    || !body["contents"].is_array()
                    || body
                        .get("continuationToken")
                        .is_some_and(|token| token.as_str().is_none_or(|s| s.trim().is_empty()))
                    || body
                        .as_object()
                        .is_none_or(|map| map.keys().any(|key| !google_request_field(key)))
                {
                    return Err(UNSUPPORTED);
                }
                // Cloud Code correlates explicit sessions only. A shared cache
                // hint or identical input must never identify a conversation.
                let session_key = format!("{project}\0{}", dialog.seed(device_key, &Value::Null));
                let cascade = stable_uuid("antigravity-cascade", &session_key);
                let trajectory = stable_uuid("antigravity-trajectory", &session_key);
                let session_id = antigravity_session_id(cascade.as_bytes());
                let (turns, results) = google_progress(&body["contents"]);
                let last_step = turns.saturating_add(results);
                let step = last_step.saturating_add(1);
                let request_id = format!(
                    "agent/{cascade}/{}/{trajectory}/{step}",
                    crate::unix_time_ms()
                );
                let used_claude = model.to_ascii_lowercase().contains("claude");
                let used_non_gemini = !model.to_ascii_lowercase().starts_with("gemini");
                let labels = json!({
                    "cascade_id": cascade,
                    "root_cascade_id": cascade,
                    "trajectory_id": trajectory,
                    "request_id": format!("{trajectory}-{turns}"),
                    "last_step_index": last_step.to_string(),
                    "used_claude": used_claude.to_string(),
                    "used_claude_conservative": used_claude.to_string(),
                    "used_non_gemini_model": used_non_gemini.to_string(),
                });
                if let Some(object) = body.as_object_mut() {
                    object.insert("sessionId".into(), json!(session_id));
                    object.insert("labels".into(), labels);
                }
                let payload = json!({
                    "project":project,"model":model,"requestId":request_id,"requestType":"agent",
                    "userAgent":"antigravity","request":body
                });
                (
                    url == GOOGLE_STREAM,
                    serde_json::to_vec(&payload).map_err(|_| UNSUPPORTED)?,
                    None,
                )
            }
            Self::Devin {
                session,
                device_key,
            } if url == DEVIN_CHAT => {
                let seed = dialog.seed(device_key, &body);
                let (stream, payload) = devin::encode(session, device_key, model, body, &seed)?;
                (stream, payload, Some(Box::new(devin::Chat::new(model))))
            }
            _ => return Err(UNSUPPORTED),
        };
        // A small compressed body is not evidence that the physical RPC,
        // including project and session metadata, fits the reviewed bound.
        if conversion_limit.is_some_and(|limit| payload.len() > limit) {
            return Err(UNSUPPORTED);
        }
        let mut payload = payload;
        let mut gzip_fallback = None;
        let gzip = if matches!(self, Self::Google { .. }) {
            if let Some(compressed) = gzip_payload(&payload, 4096) {
                gzip_fallback = Some(payload);
                payload = compressed;
                true
            } else {
                false
            }
        } else {
            false
        };
        if matches!(self, Self::Google { .. }) {
            *request.version_mut() = reqwest::Version::HTTP_11;
        }
        let headers = request.headers_mut();
        // Never forward client headers. The caller adds the sealed source
        // authorization after translation, for probes as well as generation.
        headers.clear();
        let provider_headers = match self {
            Self::Google { device_key, .. } => super::client::antigravity_headers(device_key),
            Self::Devin { .. } => super::client::headers(Provider::Devin),
        };
        for (name, value) in provider_headers {
            if let Some(name) = name {
                headers.insert(name, value);
            }
        }
        headers.insert("x-relay-no-http3", header::HeaderValue::from_static("1"));
        let mime = if chat.is_some() {
            headers.insert(
                "connect-protocol-version",
                header::HeaderValue::from_static("1"),
            );
            headers.insert(
                "connect-accept-encoding",
                header::HeaderValue::from_static("identity"),
            );
            headers.insert(
                "sentry-trace",
                header::HeaderValue::from_str(&devin_sentry_trace()).map_err(|_| UNSUPPORTED)?,
            );
            headers.remove(header::USER_AGENT);
            "application/connect+proto"
        } else {
            if let Self::Google { project, .. } = self {
                headers.insert(
                    "x-goog-user-project",
                    header::HeaderValue::from_str(project).map_err(|_| UNSUPPORTED)?,
                );
                if let Some(value) = native_request_reason.as_deref() {
                    headers.insert(
                        "x-goog-request-reason",
                        header::HeaderValue::from_str(value).map_err(|_| UNSUPPORTED)?,
                    );
                }
                if let Some(value) = native_request_type.as_deref() {
                    headers.insert(
                        "x-vertex-ai-llm-shared-request-type",
                        header::HeaderValue::from_str(value).map_err(|_| UNSUPPORTED)?,
                    );
                }
            }
            if gzip {
                headers.insert(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static("gzip"),
                );
            }
            "application/json"
        };
        headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
        *request.body_mut() = Some(payload.into());
        if let Some(plain_body) = gzip_fallback {
            attach_gzip_fallback(&mut request, plain_body);
        }
        #[cfg(feature = "desktop-transport")]
        if let Self::Google { device_key, .. } = self {
            crate::runtime::boring_transport::attach(
                &mut request,
                crate::runtime::boring_transport::BoringTransport {
                    profile: crate::providers::client_profile::TlsProfile::Default,
                    account_key: device_key.to_string(),
                    header_order: &[],
                    header_casing: false,
                    http_version: crate::providers::client_profile::HttpVersion::Http11,
                    tls_session_cache: true,
                },
            );
        }
        Ok((
            RequestBuilder::from_parts(client, request),
            Decoder {
                stream,
                chat,
                pending: Vec::new(),
                terminal: false,
            },
        ))
    }
}

#[derive(Clone, Debug)]
struct GzipFallback {
    plain_body: Vec<u8>,
}

fn attach_gzip_fallback(request: &mut reqwest::Request, plain_body: Vec<u8>) -> bool {
    let placeholder = reqwest::Request::new(request.method().clone(), request.url().clone());
    let current = std::mem::replace(request, placeholder);
    let Ok(mut http_request) = axum::http::Request::<reqwest::Body>::try_from(current) else {
        return false;
    };
    http_request
        .extensions_mut()
        .insert(GzipFallback { plain_body });
    match reqwest::Request::try_from(http_request) {
        Ok(restored) => {
            *request = restored;
            true
        }
        Err(_) => false,
    }
}

/// Rebuilds the uncompressed request for the single 415 fallback. The
/// original request is never mutated, so a rejected gzip attempt can replay
/// exactly the plain payload and headers.
pub(crate) fn plain_gzip_fallback(request: &reqwest::Request) -> Option<reqwest::Request> {
    let mut cloned = request.try_clone()?;
    let mut http_request = axum::http::Request::<reqwest::Body>::try_from(cloned).ok()?;
    let fallback = http_request.extensions_mut().remove::<GzipFallback>()?;
    cloned = reqwest::Request::try_from(http_request).ok()?;
    cloned.headers_mut().remove(header::CONTENT_ENCODING);
    cloned.headers_mut().remove(header::CONTENT_LENGTH);
    *cloned.body_mut() = Some(fallback.plain_body.into());
    Some(cloned)
}

fn gzip_payload(payload: &[u8], min_bytes: usize) -> Option<Vec<u8>> {
    if payload.len() < min_bytes {
        return None;
    }
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(payload).ok()?;
    let compressed = encoder.finish().ok()?;
    (compressed.len() < payload.len()).then_some(compressed)
}

fn devin_sentry_trace() -> String {
    let bytes: [u8; 24] = rand::random();
    format!(
        "{}-{}-1",
        hex::encode(&bytes[..16]),
        hex::encode(&bytes[16..])
    )
}

pub(crate) struct Decoder {
    stream: bool,
    chat: Option<Box<devin::Chat>>,
    pending: Vec<u8>,
    terminal: bool,
}

impl Decoder {
    fn push(&mut self, data: &[u8], eof: bool) -> Result<Vec<u8>> {
        let prefix = self.pending.len();
        if data.len() > LIMIT.saturating_sub(prefix) {
            return Err(BAD_WIRE);
        }
        self.pending.extend_from_slice(data);
        let mut out = Vec::new();
        if let Some(chat) = &mut self.chat {
            chat.decode(&mut self.pending, self.stream, eof, &mut out)?;
        } else if self.stream {
            let mut cursor = EventCursor::after_incomplete_prefix(prefix);
            while let Some(event) = cursor.next(&self.pending) {
                let data = event_data(event);
                if data.is_empty() {
                    continue;
                }
                let envelope = strict(&data)?;
                let response = google_reply(&envelope)?;
                self.terminal |= response.pointer("/candidates/0/finishReason").is_some()
                    || response.pointer("/promptFeedback/blockReason").is_some();
                append_json_event(&mut out, None, response);
            }
            self.pending.drain(..cursor.consumed());
            if eof && (!self.terminal || !self.pending.iter().all(u8::is_ascii_whitespace)) {
                return Err(BAD_WIRE);
            }
        } else if eof {
            let envelope = strict(&self.pending)?;
            out = serde_json::to_vec(google_reply(&envelope)?).map_err(|_| BAD_WIRE)?;
        }
        Ok(out)
    }

    /// Do not expose RPC error bodies or stale content lengths. Distinguish a
    /// rejected envelope from a lost transport; neither permits a new attempt.
    pub(crate) fn response(self, mut upstream: Response) -> Response {
        let status = upstream.status();
        let mut response = axum::http::Response::builder()
            .url(upstream.url().clone())
            .version(upstream.version())
            .status(status)
            .header(
                header::CONTENT_TYPE,
                if self.stream && status.is_success() {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            );
        if let Some(retry) = upstream.headers().get(header::RETRY_AFTER) {
            response = response.header(header::RETRY_AFTER, retry);
        }
        if let Some(extensions) = response.extensions_mut() {
            *extensions = std::mem::take(upstream.extensions_mut());
        }
        let body = if status.is_success() {
            let chunks = futures_util::stream::try_unfold(
                (upstream, self, false),
                |(mut upstream, mut decoder, done)| async move {
                    if done {
                        return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(None);
                    }
                    loop {
                        let chunk = upstream
                            .chunk()
                            .await
                            .map_err(reqwest::Error::without_url)?;
                        let eof = chunk.is_none();
                        let out = decoder
                            .push(chunk.as_deref().unwrap_or_default(), eof)
                            .map_err(|_| crate::transport::InvalidAdapterResponse)?;
                        if !out.is_empty() {
                            return Ok(Some((
                                axum::body::Bytes::from(out),
                                (upstream, decoder, eof),
                            )));
                        }
                        if eof {
                            return Ok(None);
                        }
                    }
                },
            );
            reqwest::Body::wrap_stream(chunks)
        } else {
            reqwest::Body::from(r#"{"error":{"message":"Provider request failed"}}"#)
        };
        response
            .body(body)
            .expect("fixed RPC response headers")
            .into()
    }
}

fn google_reply(envelope: &Value) -> Result<&Value> {
    let response = &envelope["response"];
    if !response.is_object()
        || response.get("error").is_some()
        || !(response["candidates"].is_array()
            || response["usageMetadata"].is_object()
            || response["promptFeedback"].is_object())
    {
        return Err(BAD_WIRE);
    }
    Ok(response)
}
