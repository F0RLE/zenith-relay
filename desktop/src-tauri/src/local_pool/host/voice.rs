//! Local ChatGPT application traffic, not model inference. Never schedule,
//! retry or trace an audio upload, call offer or sideband frame.
mod calls;

use self::calls::Calls;
use crate::{
    launcher::settings::Application,
    local_pool::{
        accounts::{NativeSecretBackend, credentials::CredentialStore, proxy},
        profiles::codex,
        store::LocalPoolStore,
    },
    platform::default_codex_home,
};
use axum::{
    Router,
    body::{Bytes, to_bytes},
    extract::{
        Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message as Upstream, Upgrade};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;
use zenith_relay_core::{GatewayRuntime, ProxyConfig, providers::connectors::AccountAction};

const CALL: &str = "/backend-api/codex/realtime/calls";
const TRANSCRIBE: &str = "/backend-api/transcribe";
const BAD_GATEWAY: StatusCode = StatusCode::BAD_GATEWAY;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const FRAME_LIMIT: usize = 4 * 1024 * 1024;
type Reply<T> = Result<T, StatusCode>;
type Fingerprint = [u8; 32];

#[derive(Clone)]
pub(super) struct Profile {
    pub(super) backups: PathBuf,
    pub(super) store: Arc<Mutex<LocalPoolStore>>,
}

struct Identity {
    binding: String,
    account: String,
    access: String,
    proxy: Option<ProxyConfig>,
}

impl Profile {
    fn resolve(&self, base_url: &str) -> Option<Identity> {
        let login = codex::voice_login(&default_codex_home(), &self.backups, base_url).ok()?;
        let proxy = if let Some(id) = login
            .managed_id
            .as_ref()
            .or(login.matching_import_id.as_ref())
        {
            let grant = CredentialStore::from_backend(NativeSecretBackend)
                .require(id)
                .ok()?;
            if grant.provider_account_id() != Some(&login.account)
                || grant.access_token() != login.access
            {
                return None;
            }
            let store = self.store.lock().ok()?;
            let record = store.account(id)?;
            if login.managed_id.is_some() {
                record
                    .authorize_grant(&grant, AccountAction::GatewayBinding)
                    .ok()?;
            } else if !record.can_match_codex_login(&grant) {
                return None;
            }
            proxy::effective_proxy_config(store.gateway(), &grant).ok()?
        } else {
            proxy::common_proxy_config(self.store.lock().ok()?.gateway()).ok()?
        };
        Some(Identity {
            binding: login.binding,
            account: login.account,
            access: login.access,
            proxy,
        })
    }
}

impl Identity {
    fn request(
        &self,
        method: reqwest::Method,
        url: String,
        headers: &HeaderMap,
    ) -> Reply<reqwest::RequestBuilder> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = &self.proxy {
            builder = proxy.apply(builder);
        }
        let sideband = method == reqwest::Method::GET;
        let mut request = builder
            .build()
            .map_err(|_| UNAVAILABLE)?
            .request(method, url)
            .bearer_auth(&self.access)
            .header("chatgpt-account-id", &self.account);
        for name in [
            "user-agent",
            "originator",
            "version",
            "openai-beta",
            "x-oai-attestation",
            "x-codex-turn-metadata",
            "session_id",
            "conversation_id",
        ] {
            if let Some(value) = headers.get(name) {
                request = request.header(name, value);
            }
        }
        if sideband {
            for name in [
                "openai-alpha",
                "x-session-id",
                "voice-session-id",
                "session-id",
                "thread-id",
            ] {
                if let Some(value) = headers.get(name) {
                    request = request.header(name, value);
                }
            }
        }
        Ok(request)
    }

    fn owner(&self, headers: &HeaderMap) -> Fingerprint {
        let mut hash = Sha256::new();
        for field in [
            self.binding.as_bytes(),
            self.account.as_bytes(),
            self.access.as_bytes(),
            self.proxy
                .as_ref()
                .map_or("", ProxyConfig::transport_url)
                .as_bytes(),
            headers[header::AUTHORIZATION].as_bytes(),
        ] {
            hash.update(Sha256::digest(field));
        }
        hash.finalize().into()
    }
}

#[derive(Clone)]
pub(super) struct Listener {
    resolve: Arc<dyn Fn() -> Option<Identity> + Send + Sync>,
    calls: Arc<Mutex<Calls>>,
    slots: Arc<tokio::sync::Semaphore>,
    stopped: tokio::sync::watch::Sender<bool>,
    backend: String,
    realtime: String,
}

impl Listener {
    pub(super) fn new(profile: Profile, address: SocketAddr) -> Self {
        let base = format!("http://{address}/v1");
        Self {
            resolve: Arc::new(move || profile.resolve(&base)),
            calls: Default::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
            stopped: tokio::sync::watch::channel(false).0,
            backend: "https://chatgpt.com".into(),
            realtime: "https://api.openai.com/v1".into(),
        }
    }

    pub(super) fn stop(&self) {
        self.stopped.send_replace(true);
    }

    pub(super) fn router(&self, runtime: Arc<GatewayRuntime>) -> Router {
        Router::new()
            .route(CALL, post(upload))
            .route(TRANSCRIBE, post(upload))
            .route("/v1/audio/transcriptions", post(upload))
            .route("/v1/live/{id}", get(join))
            .route("/v1/realtime", get(join))
            .with_state(Voice {
                listener: self.clone(),
                runtime,
            })
    }
}

#[derive(Clone)]
struct Voice {
    listener: Listener,
    runtime: Arc<GatewayRuntime>,
}

impl Voice {
    fn authorize(&self, headers: &HeaderMap) -> Reply<()> {
        if *self.listener.stopped.borrow() {
            return Err(UNAVAILABLE);
        }
        if !zenith_relay_core::gateway::allows_local_application(
            &self.runtime,
            headers,
            Application::Chatgpt.pool_key_id(),
        ) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }

    async fn identity(&self, headers: &HeaderMap) -> Reply<Identity> {
        let resolve = self.listener.resolve.clone();
        let identity = tokio::task::spawn_blocking(move || resolve())
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(UNAVAILABLE)?;
        self.authorize(headers)?;
        Ok(identity)
    }
}

fn valid_id(id: &str) -> bool {
    (id.len() == 36 && uuid::Uuid::try_parse(id).is_ok())
        || id.strip_prefix("rtc_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix.len() <= 252
                && suffix
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
}

fn call_id(headers: &HeaderMap) -> Option<&str> {
    let mut locations = headers.get_all(header::LOCATION).iter();
    let location = locations.next()?.to_str().ok()?;
    let id = location.split(['?', '#']).next()?.rsplit('/').next()?;
    (locations.next().is_none() && valid_id(id)).then_some(id)
}

async fn upload(State(voice): State<Voice>, request: Request) -> Reply<Response> {
    let (parts, body) = request.into_parts();
    voice.authorize(&parts.headers)?;
    let _slot = voice
        .listener
        .slots
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let call = parts.uri.path() == CALL;
    let query = match parts.uri.query() {
        None => "",
        Some("intent=quicksilver&architecture=avas") if call => {
            "?intent=quicksilver&architecture=avas"
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let content = parts
        .headers
        .get(header::CONTENT_TYPE)
        .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    let mime = content
        .to_str()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if !mime.eq_ignore_ascii_case(if call {
        "application/json"
    } else {
        "multipart/form-data"
    }) {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let limit = if call { 1024 * 1024 } else { 25 * 1024 * 1024 };
    // A slow upload must not cross an account or proxy switch.
    let owner = voice.identity(&parts.headers).await?.owner(&parts.headers);
    let body = timeout(Duration::from_secs(30), to_bytes(body, limit))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let identity = voice.identity(&parts.headers).await?;
    if identity.owner(&parts.headers) != owner {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = if call { CALL } else { TRANSCRIBE };
    let url = format!("{}{path}{query}", voice.listener.backend);
    let mut upstream = identity
        .request(reqwest::Method::POST, url, &parts.headers)?
        .header(header::CONTENT_TYPE, content)
        .timeout(Duration::from_secs(90))
        .body(body)
        .send()
        .await
        .map_err(|_| BAD_GATEWAY)?;
    let status = upstream.status();
    if !status.is_success() {
        return Err(if status.is_client_error() {
            status
        } else {
            BAD_GATEWAY
        });
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if call {
        let id = call_id(upstream.headers()).ok_or(BAD_GATEWAY)?;
        calls::record_offer(&voice.listener.calls, id, owner)?;
        headers.insert(
            header::LOCATION,
            format!("{CALL}/{id}").parse().map_err(|_| BAD_GATEWAY)?,
        );
    }
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(if call {
            "application/sdp"
        } else {
            "application/json"
        }),
    );
    let mut result = Vec::new();
    while let Some(chunk) = upstream.chunk().await.map_err(|_| BAD_GATEWAY)? {
        if result.len() + chunk.len() > FRAME_LIMIT {
            return Err(BAD_GATEWAY);
        }
        result.extend_from_slice(&chunk);
    }
    Ok((status, headers, Bytes::from(result)).into_response())
}

fn sideband(uri: &Uri) -> Reply<(String, String)> {
    let legacy = uri.path() == "/v1/realtime";
    let mut id = if legacy {
        None
    } else {
        uri.path().rsplit('/').next().map(str::to_owned)
    };
    let mut intent = false;
    for (name, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match name.as_ref() {
            "call_id" if legacy && id.is_none() => id = Some(value.into_owned()),
            "intent" if !intent && value == "quicksilver" => intent = true,
            _ => return Err(StatusCode::BAD_REQUEST),
        }
    }
    let id = id
        .filter(|id| valid_id(id))
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mut path = if legacy {
        format!("/realtime?call_id={id}")
    } else {
        format!("/live/{id}")
    };
    if intent {
        path.push_str(if legacy {
            "&intent=quicksilver"
        } else {
            "?intent=quicksilver"
        });
    }
    Ok((id, path))
}

async fn join(
    State(voice): State<Voice>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Reply<Response> {
    voice.authorize(&headers)?;
    let (id, path) = sideband(&uri)?;
    let slot = voice
        .listener
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let identity = voice.identity(&headers).await?;
    let owner = identity.owner(&headers);
    let pending = calls::begin_join(&voice.listener.calls, &id, owner, &path, &headers)?;
    let url = format!("{}{path}", voice.listener.realtime);
    let request = identity.request(reqwest::Method::GET, url, &headers)?;
    let upstream = timeout(Duration::from_secs(15), async {
        let response = request.upgrade().send().await.map_err(|_| BAD_GATEWAY)?;
        if response.status().is_client_error() {
            return Err(response.status());
        }
        response.into_websocket().await.map_err(|_| BAD_GATEWAY)
    })
    .await
    .map_err(|_| BAD_GATEWAY)??;
    let mut stopped = voice.listener.stopped.subscribe();
    if voice.identity(&headers).await?.owner(&headers) != owner {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(pending) = pending {
        pending.accept()?;
    }
    Ok(ws
        .max_frame_size(FRAME_LIMIT)
        .max_message_size(FRAME_LIMIT)
        .on_upgrade(move |client| async move {
            let _slot = slot;
            tokio::select! {
                _ = stopped.wait_for(|stop| *stop) => {}
                _ = timeout(Duration::from_secs(3600), bridge(client, upstream)) => {}
            }
        }))
}

async fn bridge(mut client: WebSocket, mut upstream: reqwest_websocket::WebSocket) {
    loop {
        tokio::select! {
            message = client.recv() => {
                let frame = match message {
                    Some(Ok(Message::Text(text))) => Upstream::Text(text.to_string()),
                    Some(Ok(Message::Binary(data))) => Upstream::Binary(data),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                };
                if upstream.send(frame).await.is_err() { break; }
            }
            message = upstream.next() => {
                let frame = match message {
                    Some(Ok(Upstream::Text(text))) if text.len() <= FRAME_LIMIT => Message::Text(text.into()),
                    Some(Ok(Upstream::Binary(data))) if data.len() <= FRAME_LIMIT => Message::Binary(data),
                    Some(Ok(Upstream::Ping(_) | Upstream::Pong(_))) => continue,
                    _ => break,
                };
                if client.send(frame).await.is_err() { break; }
            }
        }
    }
    let _ = client.send(Message::Close(None)).await;
    let _ = upstream
        .close(reqwest_websocket::CloseCode::Normal, None)
        .await;
}

#[cfg(test)]
mod tests;
