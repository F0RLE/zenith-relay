use reqwest::{
    StatusCode,
    header::{self, HeaderValue},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{State, WebviewWindow};
use url::Url;
use uuid::Uuid;
use zenith_relay_core::accounts::handoff::{self, Action, Reply};
use zeroize::Zeroizing;

use crate::local_pool::{DesktopState, account_move};

#[derive(Clone)]
pub(crate) struct Peer {
    endpoint: Url,
    cookie: HeaderValue,
    lease: ViewLease,
}

#[derive(Clone)]
pub(super) struct ViewLease {
    epoch: Arc<AtomicU64>,
    expected: u64,
}

impl ViewLease {
    #[cfg(windows)]
    pub(super) fn capture(epoch: &Arc<AtomicU64>) -> Self {
        Self {
            expected: epoch.load(Ordering::Acquire),
            epoch: Arc::clone(epoch),
        }
    }

    fn current(&self) -> bool {
        self.epoch.load(Ordering::Acquire) == self.expected
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Target {
    pub origin: String,
    pub workspace: Uuid,
}

#[derive(Serialize)]
pub(crate) struct MoveStatus {
    target: Option<Target>,
    pending: Option<Target>,
}

impl Peer {
    #[cfg(windows)]
    pub(super) fn new(origin: &str, value: &str, lease: ViewLease) -> Result<Self, &'static str> {
        if !lease.current()
            || value.len() != 64
            || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(handoff::UNAVAILABLE);
        }
        let origin = super::server_origin(origin).map_err(|_| handoff::UNAVAILABLE)?;
        let endpoint =
            Url::parse(&format!("{origin}{}", handoff::PATH)).map_err(|_| handoff::UNAVAILABLE)?;
        if !zenith_relay_hosted_device::trusted_local_origin(&endpoint) {
            return Err(handoff::UNAVAILABLE);
        }
        let cookie = Zeroizing::new(format!("{}={value}", handoff::SESSION_COOKIE));
        let mut cookie = HeaderValue::from_str(&cookie).map_err(|_| handoff::UNAVAILABLE)?;
        cookie.set_sensitive(true);
        Ok(Self {
            endpoint,
            cookie,
            lease,
        })
    }

    pub(crate) async fn target(&self) -> Result<Target, &'static str> {
        let workspace: Uuid = self.request(None).await?;
        if workspace.is_nil() {
            return Err(handoff::UNAVAILABLE);
        }
        Ok(Target {
            origin: self.endpoint.origin().ascii_serialization(),
            workspace,
        })
    }

    pub(crate) async fn apply(
        &self,
        target: &Target,
        operation: Uuid,
        action: Action,
    ) -> Result<Reply, &'static str> {
        if target.origin != self.endpoint.origin().ascii_serialization() {
            return Err(handoff::UNAVAILABLE);
        }
        self.request(Some(handoff::Request {
            workspace: target.workspace,
            operation,
            action,
        }))
        .await
    }

    async fn request<T: DeserializeOwned>(
        &self,
        input: Option<handoff::Request>,
    ) -> Result<T, &'static str> {
        if !self.lease.current() {
            return Err(handoff::UNAVAILABLE);
        }
        let client = zenith_relay_hosted_device::trusted_local_client(
            &self.endpoint,
            Duration::from_secs(12),
        )
        .map_err(|_| handoff::UNAVAILABLE)?;
        let request = if let Some(input) = input {
            let bytes =
                zeroize::Zeroizing::new(serde_json::to_vec(&input).map_err(|_| handoff::INVALID)?);
            if bytes.len() > handoff::MAX_BYTES {
                return Err(handoff::INVALID);
            }
            client
                .post(self.endpoint.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .body(reqwest::Body::from(bytes.to_vec()))
        } else {
            client.get(self.endpoint.clone())
        };
        let mut response = request
            .header(handoff::NATIVE_HEADER, "1")
            .header(header::COOKIE, self.cookie.clone())
            .send()
            .await
            .map_err(|_| handoff::UNAVAILABLE)?;
        let status = response.status();
        if !matches!(
            status,
            StatusCode::OK | StatusCode::CONFLICT | StatusCode::SERVICE_UNAVAILABLE
        ) || response
            .content_length()
            .is_some_and(|n| n > handoff::MAX_BYTES as u64)
            || response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                != Some("application/json")
        {
            return Err(handoff::UNAVAILABLE);
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(|_| handoff::UNAVAILABLE)? {
            if chunk.len() > handoff::MAX_BYTES - body.len() {
                return Err(handoff::UNAVAILABLE);
            }
            body.extend_from_slice(&chunk);
        }
        if status != StatusCode::OK {
            #[derive(Deserialize)]
            struct Failure {
                error: Code,
            }
            #[derive(Deserialize)]
            struct Code {
                code: String,
            }
            let result = serde_json::from_slice::<Failure>(&body).ok();
            return Err(match result.as_ref().map(|info| info.error.code.as_str()) {
                Some(handoff::BUSY | "local_account_busy") => handoff::BUSY,
                Some(handoff::CONFLICT) => handoff::CONFLICT,
                Some(handoff::INVALID) => handoff::INVALID,
                _ => handoff::UNAVAILABLE,
            });
        }
        #[derive(Deserialize)]
        struct Envelope<T> {
            data: T,
            meta: Meta,
        }
        #[derive(Deserialize)]
        struct Meta {
            api_version: String,
            request_id: Uuid,
        }
        let reply: Envelope<T> = serde_json::from_slice(&body).map_err(|_| handoff::UNAVAILABLE)?;
        if reply.meta.api_version != "1" || reply.meta.request_id.is_nil() {
            return Err(handoff::UNAVAILABLE);
        }
        Ok(reply.data)
    }
}

#[tauri::command]
pub(crate) async fn local_account_move_status(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
) -> Result<MoveStatus, &'static str> {
    super::require_main(&window)?;
    let pending = account_move::pending(&state)?;
    let target = match super::admin_window::move_peer(&window).await {
        Ok(peer) => peer.target().await.ok(),
        Err(_) => None,
    };
    Ok(MoveStatus { target, pending })
}

#[tauri::command]
pub(crate) async fn move_local_accounts(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    target: Target,
    ids: Vec<String>,
) -> Result<(), &'static str> {
    super::require_main(&window)?;
    let peer = super::admin_window::move_peer(&window).await?;
    if peer.target().await? != target {
        return Err(handoff::UNAVAILABLE);
    }
    let result = if ids.is_empty() {
        account_move::resume(&state, &peer, target).await
    } else {
        account_move::push(&state, &peer, target, &ids).await
    };
    super::admin_window::notify_account_move(&window);
    result
}
