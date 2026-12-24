use super::{ADMIN, AdminState, EmbeddedAdmin, on_main, with_view};
use crate::{
    launcher::hosted_device::account_move as session,
    local_pool::{DesktopState, account_move as moves},
};
use serde::Deserialize;
use std::sync::atomic::Ordering;
use tauri::{Manager, WebviewWindow};
use url::Origin;
use uuid::Uuid;
use wry::WebViewExtWindows;
use zenith_relay_core::accounts::handoff::{self, Selection};
use zenith_relay_webview2::{post_web_message, read_host_cookie};
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub(super) enum Command {
    #[serde(rename = "account-move-status")]
    Status { id: Uuid },
    #[serde(rename = "account-move")]
    Pull { id: Uuid, selection: Vec<Selection> },
    #[serde(rename = "account-move-resume")]
    Resume { id: Uuid },
}

impl Command {
    pub(super) fn read(origin: &Origin, source: &str, json: &str) -> Option<Self> {
        if json.len() > 4096 || !super::super::sign_in::connections_document(origin, source) {
            return None;
        }
        let command: Self = serde_json::from_str(json).ok()?;
        match &command {
            Self::Pull { selection, .. }
                if !(1..=handoff::MAX_ACCOUNTS).contains(&selection.len()) =>
            {
                None
            }
            _ if command.id().is_nil() => None,
            _ => Some(command),
        }
    }

    fn id(&self) -> Uuid {
        match *self {
            Self::Status { id } | Self::Pull { id, .. } | Self::Resume { id } => id,
        }
    }
}

impl EmbeddedAdmin {
    pub(super) fn invalidate_move_session(&self) {
        self.move_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn move_peer(
        &self,
        receive: impl FnOnce(Result<session::Peer, &'static str>) + 'static,
    ) -> Result<(), &'static str> {
        if !self.native_account_move
            || !self.loaded
            || *self.current_origin.borrow() != self.origin
            || !matches!(self.state, Some(AdminState::Workspace { .. }))
        {
            return Err(handoff::UNAVAILABLE);
        }
        let origin = self.origin.ascii_serialization();
        let lease = session::ViewLease::capture(&self.move_epoch);
        let request_origin = origin.clone();
        read_host_cookie(
            &self.view.webview(),
            &request_origin,
            handoff::SESSION_COOKIE,
            move |cookie| {
                let peer = cookie
                    .map(Zeroizing::new)
                    .ok_or(handoff::UNAVAILABLE)
                    .and_then(|cookie| session::Peer::new(&origin, &cookie, lease));
                receive(peer);
            },
        )
        .map_err(|_| handoff::UNAVAILABLE)
    }

    fn can_move(&self, visible: bool) -> bool {
        self.native_account_move
            && self.loaded
            && (!visible || self.bounds.is_some())
            && matches!(
                self.state,
                Some(AdminState::Workspace {
                    section: Some(super::AdminSection::Connections),
                    ..
                })
            )
            && self
                .view
                .url()
                .is_ok_and(|url| super::super::sign_in::connections_document(&self.origin, &url))
    }
}

pub(in crate::launcher::hosted_device) async fn peer(
    parent: &WebviewWindow,
) -> Result<session::Peer, &'static str> {
    let (send, receive) = tokio::sync::oneshot::channel();
    on_main(parent, move |_| {
        ADMIN.with_borrow(|slot| {
            slot.as_ref()
                .ok_or(handoff::UNAVAILABLE)?
                .move_peer(move |peer| {
                    let _ = send.send(peer);
                })
        })
    })
    .await
    .map_err(|_| handoff::UNAVAILABLE)??;
    tokio::time::timeout(std::time::Duration::from_secs(3), receive)
        .await
        .map_err(|_| handoff::UNAVAILABLE)?
        .map_err(|_| handoff::UNAVAILABLE)?
}

pub(super) fn handle(parent: &WebviewWindow, id: Uuid, command: Command) {
    let request_id = command.id();
    let visible = !matches!(command, Command::Status { .. });
    let result = with_view(id, |active| {
        let Some(state) = parent
            .try_state::<DesktopState>()
            .map(|state| state.inner().clone())
        else {
            return Err(handoff::UNAVAILABLE);
        };
        // The TLS-authenticated server still verifies the live owner session.
        if !active.can_move(visible) {
            return Err(handoff::UNAVAILABLE);
        }
        let window = parent.clone();
        active.move_peer(move |peer| {
            let dispatch = window.clone();
            let _ = window.run_on_main_thread(move || {
                let eligible =
                    with_view(id, |active| Ok(active.can_move(visible))).unwrap_or(false);
                if !eligible {
                    return;
                }
                tauri::async_runtime::spawn(async move {
                    let result = match peer {
                        Ok(peer) => run(&state, &peer, command).await,
                        Err(error) => Err(error),
                    };
                    let _ = dispatch.run_on_main_thread(move || reply(id, request_id, result));
                });
            });
        })
    });
    if result.is_err() {
        reply(id, request_id, Err(handoff::UNAVAILABLE));
    }
}

async fn run(
    state: &DesktopState,
    peer: &session::Peer,
    command: Command,
) -> Result<bool, &'static str> {
    match command {
        Command::Status { .. } => {
            let target = peer.target().await?;
            match moves::pending(state)? {
                Some(saved) if saved == target => Ok(true),
                Some(_) => Err(handoff::UNAVAILABLE),
                None => Ok(false),
            }
        }
        Command::Pull { selection, .. } => moves::pull(state, peer, selection).await.map(|_| false),
        Command::Resume { .. } => moves::resume(state, peer, peer.target().await?)
            .await
            .map(|_| false),
    }
}

fn reply(view: Uuid, id: Uuid, result: Result<bool, &'static str>) {
    let _ = with_view(view, |active| {
        if active.can_move(false) {
            let (pending, error) = match result {
                Ok(pending) => (pending, None),
                Err(error) => (false, Some(error)),
            };
            let reply = serde_json::json!({ "kind": "account-move-result", "id": id, "pending": pending, "error": error });
            let _ = post_web_message(&active.view.webview(), &reply.to_string());
        }
        Ok(())
    });
}

pub(super) fn notify_ready(active: &EmbeddedAdmin) {
    if active.can_move(false) {
        let _ = post_web_message(&active.view.webview(), r#"{"kind":"account-move-ready"}"#);
    }
}

pub(in crate::launcher::hosted_device) fn notify(parent: &WebviewWindow) {
    let _ = parent.run_on_main_thread(|| {
        ADMIN.with_borrow(|slot| {
            if let Some(active) = slot.as_ref().filter(|active| active.can_move(false)) {
                let _ =
                    post_web_message(&active.view.webview(), r#"{"kind":"account-move-updated"}"#);
            }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_hosted_account_move_messages_with_their_original_kinds() {
        let url = url::Url::parse("https://localhost:14742/admin/connections").unwrap();
        let read = |message: serde_json::Value| {
            Command::read(&url.origin(), url.as_str(), &message.to_string())
        };
        let id = Uuid::new_v4();
        assert!(matches!(
            read(json!({"kind": "account-move-status", "id": id})),
            Some(Command::Status { id: actual }) if actual == id
        ));
        let account = Uuid::new_v4();
        let revision = Uuid::new_v4();
        assert!(matches!(
            read(json!({
                "kind": "account-move", "id": id,
                "selection": [{"id": account, "revision": revision}]
            })),
            Some(Command::Pull { id: actual, selection })
                if actual == id && selection == [Selection { id: account, revision }]
        ));
        assert!(matches!(
            read(json!({"kind": "account-move-resume", "id": id})),
            Some(Command::Resume { id: actual }) if actual == id
        ));
        assert!(read(json!({"kind": "account-move", "id": id, "selection": []})).is_none());
        assert!(read(json!({"kind": "resume", "id": id})).is_none());
    }
}
