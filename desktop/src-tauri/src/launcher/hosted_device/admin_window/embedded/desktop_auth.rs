//! A deliberately small web-message surface, not a Tauri command bridge.
use super::{AdminState, EmbeddedAdmin, with_view};
use crate::key_storage;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use tauri::WebviewWindow;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use url::{Origin, Url};
use uuid::Uuid;
use wry::WebViewExtWindows;
use zenith_relay_core::unix_time_ms;
use zenith_relay_hosted_device::authorization::{Challenge, InstallationKey, Operation};
use zenith_relay_webview2::post_web_message;
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Context {
    pending: Option<Uuid>,
    opening: Option<(Uuid, Uuid, Uuid, u64)>,
    opened: Option<(Uuid, Uuid, Uuid)>,
    callback: Option<(Uuid, Uuid, Uuid, String)>,
}

impl Context {
    pub(super) fn take_opening(&mut self, id: Uuid, legacy_local: bool) -> bool {
        self.opened = None;
        self.callback = None;
        let Some((expected, installation, grant, until)) = self.opening.take() else {
            // Older localhost installations can still present their own
            // sign-in, but never get a trusted callback signature for it.
            return legacy_local;
        };
        if expected != id || unix_time_ms() >= until {
            return false;
        }
        self.opened = Some((id, installation, grant));
        true
    }

    pub(super) fn callback(&mut self, id: Uuid, url: &str) {
        if let Some((_, installation, grant)) = self.opened.take().filter(|(key, ..)| *key == id) {
            let body = Zeroizing::new(serde_json::json!({ "url": url }).to_string());
            self.callback = Some((
                id,
                installation,
                grant,
                hex::encode(Sha256::digest(body.as_bytes())),
            ));
        }
    }

    fn consume_callback(&mut self, request: &Challenge) -> bool {
        self.callback
            .take()
            .is_some_and(|(id, installation, grant, digest)| {
                request.installation == installation
                    && request.grant == grant
                    && request.path == format!("admin/local-accounts/sign-in/{id}/callback")
                    && request.body_sha256 == digest
            })
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub(super) enum Command {
    #[serde(rename = "desktop-auth-key")]
    Key {
        id: Uuid,
        installation: Uuid,
        create: bool,
    },
    #[serde(rename = "desktop-auth-approve")]
    Approve { id: Uuid, challenge: Challenge },
}

fn document(origin: &Origin, source: &str) -> bool {
    Url::parse(source).is_ok_and(|url| {
        url.scheme() == "https"
            && &url.origin() == origin
            && !zenith_relay_core::url_has_userinfo(&url)
            && url.path().starts_with("/admin/")
            && url.path() != "/admin/login"
    })
}

impl Command {
    pub(super) fn read(origin: &Origin, source: &str, json: &str) -> Option<Self> {
        if json.len() > 2048 || !document(origin, source) {
            return None;
        }
        let command: Self = serde_json::from_str(json).ok()?;
        let id = match &command {
            Self::Key {
                id, installation, ..
            } => {
                if installation.is_nil() {
                    return None;
                }
                id
            }
            Self::Approve { id, challenge } => {
                challenge.action(&origin.ascii_serialization(), unix_time_ms())?;
                id
            }
        };
        (!id.is_nil()).then_some(command)
    }

    fn approved(self, active: &mut EmbeddedAdmin, origin: &str) -> Option<String> {
        match self {
            Self::Key {
                installation,
                create: true,
                ..
            } => Some(key(origin, installation, true)?.public()),
            Self::Key { .. } => None,
            Self::Approve { challenge, .. } => {
                let action = challenge.action(origin, unix_time_ms())?;
                if action == Operation::CompleteSignIn
                    || action == Operation::SignIn && !active.can_present_sign_in()
                {
                    return None;
                }
                let signature = key(origin, challenge.installation, false)?.approve(
                    &challenge,
                    origin,
                    unix_time_ms(),
                )?;
                if action == Operation::SignIn {
                    active.desktop_auth.opening = Some((
                        challenge.id,
                        challenge.installation,
                        challenge.grant,
                        challenge.expires_at_ms,
                    ));
                }
                Some(signature)
            }
        }
    }
}

fn key(origin: &str, installation: Uuid, create: bool) -> Option<InstallationKey> {
    let slot = InstallationKey::slot(origin, installation);
    let record = match key_storage::load_named_secret_read_only(&slot).ok()? {
        Some(value) => Zeroizing::new(value),
        None if create => {
            let value = InstallationKey::generate_record()?;
            key_storage::save_named_secret(&slot, &value).ok()?;
            value
        }
        None => return None,
    };
    InstallationKey::load(&record)
}

fn can_present(active: &EmbeddedAdmin) -> bool {
    active.loaded
        && active.bounds.is_some()
        && matches!(active.state, Some(AdminState::Workspace { .. }))
        && current_document(active)
}

fn current_document(active: &EmbeddedAdmin) -> bool {
    *active.current_origin.borrow() == active.origin
        && active
            .view
            .url()
            .is_ok_and(|url| document(&active.origin, &url))
}

fn notify(active: &EmbeddedAdmin, id: Uuid, value: Option<String>) {
    let reply = serde_json::json!({"kind":"desktop-auth-result","id":id,"value":value});
    let _ = post_web_message(&active.view.webview(), &reply.to_string());
}

fn label(operation: Operation) -> &'static str {
    match operation {
        Operation::SignIn => "Войти в аккаунт / Sign in to a provider",
        Operation::CompleteSignIn => "Завершить вход / Complete sign-in",
        Operation::LoginNotes => "Открыть или изменить секретные заметки / Access login notes",
        Operation::Import => "Импортировать подключения / Import connections",
        Operation::Export => "Экспортировать секреты / Export credentials",
        Operation::Source => "Сохранить ключ провайдера / Save provider credentials",
        Operation::Proxy => "Сохранить прокси / Save proxy credentials",
        Operation::Enable => "Отключить вход через браузер / Require trusted Desktop",
    }
}

pub(super) fn handle(parent: &WebviewWindow, view: Uuid, command: Command) {
    let Ok(Some((id, origin, epoch, action))) = with_view(view, |active| {
        let origin = active.origin.ascii_serialization();
        let (id, action) = match &command {
            Command::Key {
                id,
                installation,
                create: false,
            } => {
                if current_document(active) {
                    let public = key(&origin, *installation, false).map(|k| k.public());
                    notify(active, *id, public);
                }
                return Ok(None);
            }
            Command::Key { id, .. } => (*id, "Зарегистрировать приложение / Register this app"),
            Command::Approve { id, challenge } => {
                let Some(op) = challenge.action(&origin, unix_time_ms()) else {
                    return Ok(None);
                };
                if op == Operation::CompleteSignIn {
                    // No callback signature through the generic consent path.
                    let signature = if can_present(active)
                        && active.can_present_sign_in()
                        && active.desktop_auth.consume_callback(challenge)
                    {
                        key(&origin, challenge.installation, false)
                            .and_then(|k| k.approve(challenge, &origin, unix_time_ms()))
                    } else {
                        None
                    };
                    notify(active, *id, signature);
                    return Ok(None);
                }
                (*id, label(op))
            }
        };
        if !can_present(active) || active.desktop_auth.pending.is_some() {
            notify(active, id, None);
            return Ok(None);
        }
        active.desktop_auth.pending = Some(id);
        let epoch = active.move_epoch.load(Ordering::Acquire);
        Ok(Some((id, origin, epoch, action)))
    }) else {
        return;
    };
    let host = parent.clone();
    parent
        .dialog()
        .message(format!("{origin}\n\n{action}?"))
        .parent(parent)
        .title("Zenith Relay Desktop")
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |approved| {
            let _ = host.run_on_main_thread(move || {
                let _ = with_view(view, |active| {
                    if active.desktop_auth.pending != Some(id) {
                        return Ok(());
                    }
                    active.desktop_auth.pending = None;
                    if !can_present(active)
                        || active.origin.ascii_serialization() != origin
                        || active.move_epoch.load(Ordering::Acquire) != epoch
                    {
                        return Ok(());
                    }
                    let result = approved
                        .then(|| command.approved(active, &origin))
                        .flatten();
                    notify(active, id, result);
                    Ok(())
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_only_follows_the_original_attempt_and_intercepted_callback() {
        let id = Uuid::new_v4();
        let grant = Uuid::new_v4();
        let installation = Uuid::new_v4();
        let until = unix_time_ms() + 30_000;
        let mut ctx = Context {
            opening: Some((id, installation, grant, until)),
            ..Context::default()
        };
        assert!(!ctx.take_opening(Uuid::new_v4(), true));
        assert!(!ctx.take_opening(id, false));
        let url = "http://localhost/callback?code=fixture";
        let request = Challenge {
            id: Uuid::new_v4(),
            installation,
            grant,
            expires_at_ms: until,
            path: format!("admin/local-accounts/sign-in/{id}/callback"),
            origin: "https://relay.test".into(),
            method: "POST".into(),
            body_sha256: hex::encode(Sha256::digest(format!(r#"{{"url":"{url}"}}"#))),
        };
        assert!(ctx.take_opening(id, true));
        ctx.callback(id, url);
        assert!(!ctx.consume_callback(&request));
        ctx.opening = Some((id, installation, grant, until));
        assert!(ctx.take_opening(id, false));
        ctx.callback(id, url);
        assert!(ctx.consume_callback(&request));
        assert!(!ctx.consume_callback(&request));
    }
    #[test]
    fn trust_never_crosses_ports_or_accepts_arbitrary_commands() {
        let source = "https://relay.test:1443/admin/connections";
        let origin = Url::parse(source).unwrap().origin();
        let cmd = serde_json::json!({"kind":"desktop-auth-key","create":false,"id":Uuid::new_v4(),"installation":Uuid::new_v4()});
        assert!(Command::read(&origin, source, &cmd.to_string()).is_some());
        for other in [
            "https://relay.test/admin/connections",
            "https://relay.test:1443/admin/login",
            "https://else.test/admin/connections",
        ] {
            assert!(Command::read(&origin, other, &cmd.to_string()).is_none());
        }
        let mut foreign = cmd;
        foreign["url"] = "https://other.test".into();
        assert!(Command::read(&origin, source, &foreign.to_string()).is_none());
    }
}
