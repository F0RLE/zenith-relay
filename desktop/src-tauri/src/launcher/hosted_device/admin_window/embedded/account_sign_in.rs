use super::{
    super::sign_in::{
        Authorization, SignInCommand, SignInSlot, local_workspace, provider_document,
    },
    AdminSection, AdminState, EmbeddedAdmin, UNAVAILABLE, with_view,
};
use crate::local_pool::commands::oauth::{PrivateSignInPane, public_sign_in_page};
use std::cell::Cell;
use tauri::WebviewWindow;
use url::Url;
use uuid::Uuid;
use wry::{
    Rect, WebViewExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
};
use zenith_relay_core::unix_time_ms;
use zenith_relay_webview2::post_web_message;

thread_local! {
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

pub(super) struct AccountSignIn {
    id: Uuid,
    opening: Uuid,
    bounds: Option<SignInSlot>,
    pane: Option<PrivateSignInPane>,
}

impl EmbeddedAdmin {
    #[cfg(test)]
    pub(super) fn native_sign_in_pane(&self) -> Option<&PrivateSignInPane> {
        self.account_sign_in.as_ref()?.pane.as_ref()
    }

    pub(super) fn can_present_sign_in(&self) -> bool {
        self.native_account_sign_in
            && self.loaded
            && matches!(
                self.state,
                Some(AdminState::Workspace {
                    section: Some(AdminSection::Connections),
                    ..
                })
            )
            && self
                .view
                .url()
                .is_ok_and(|url| provider_document(&self.origin, &url))
    }

    pub(super) fn place_sign_in(&mut self) {
        let Some(attempt) = &mut self.account_sign_in else {
            return;
        };
        let Some(pane) = &mut attempt.pane else {
            return;
        };
        let bounds = self
            .bounds
            .and(attempt.bounds)
            .and_then(|slot| clip(self.view.bounds().ok()?, slot));
        if pane.show(bounds).is_err() {
            let id = attempt.id;
            self.account_sign_in = None;
            self.reply_sign_in(id, "failed", None);
        }
    }

    fn reply_sign_in(&self, id: Uuid, status: &str, url: Option<&str>) {
        if self.can_present_sign_in() {
            let message = serde_json::json!({ "kind": "account-sign-in", "id": id, "status": status, "url": url });
            let _ = post_web_message(&self.view.webview(), &message.to_string());
        }
    }
}

// Both positions are physical pixels. Clip to the Hosted pane, not the window:
// a server document must not place a child over the Desktop sidebar or title.
fn clip(host: Rect, slot: SignInSlot) -> Option<Rect> {
    let parent = host.position.to_physical::<i32>(1.0);
    let size = host.size.to_physical::<u32>(1.0);
    let width = slot.width.min(size.width.checked_sub(slot.x)?);
    let height = slot.height.min(size.height.checked_sub(slot.y)?);
    if width == 0 || height == 0 {
        return None;
    }
    Some(Rect {
        position: PhysicalPosition::new(
            parent.x.checked_add(i32::try_from(slot.x).ok()?)?,
            parent.y.checked_add(i32::try_from(slot.y).ok()?)?,
        )
        .into(),
        size: PhysicalSize::new(width, height).into(),
    })
}

pub(super) fn handle(parent: &WebviewWindow, view: Uuid, command: SignInCommand) {
    match command {
        SignInCommand::Open {
            id,
            url,
            method,
            expires_at,
            bounds,
        } => {
            let authorization = Authorization::parse(method, &url, expires_at, unix_time_ms());
            if let Some(authorization) = authorization {
                schedule_open(parent, view, id, authorization, bounds);
            } else {
                let _ = with_view(view, |active| {
                    active.reply_sign_in(id, "failed", None);
                    Ok(())
                });
            }
        }
        SignInCommand::Place { id, bounds } => {
            let _ = with_view(view, |active| {
                if active.can_present_sign_in()
                    && let Some(attempt) = &mut active.account_sign_in
                    && attempt.id == id
                {
                    attempt.bounds = bounds;
                    active.place_sign_in();
                }
                Ok(())
            });
        }
        SignInCommand::Focus { id } => {
            let _ = with_view(view, |active| {
                if active.can_present_sign_in()
                    && let Some(attempt) = &active.account_sign_in
                    && attempt.id == id
                    && let Some(pane) = &attempt.pane
                {
                    pane.focus();
                }
                Ok(())
            });
        }
        SignInCommand::Close { id } => {
            let _ = with_view(view, |active| {
                if active
                    .account_sign_in
                    .as_ref()
                    .is_some_and(|attempt| attempt.id == id)
                {
                    active.account_sign_in = None;
                }
                Ok(())
            });
        }
    }
}

fn after_webview_event(parent: &WebviewWindow, task: impl FnOnce() + Send + 'static) {
    // Tauri runs inline when the caller is already on the UI thread.
    // WebView2 creation and disposal must not run inside its own event callback.
    let host = parent.clone();
    tauri::async_runtime::spawn(async move {
        let _ = host.run_on_main_thread(task);
    });
}

fn schedule_open(
    parent: &WebviewWindow,
    view: Uuid,
    id: Uuid,
    authorization: Authorization,
    bounds: SignInSlot,
) {
    let opening = Uuid::new_v4();
    if with_view(view, |active| {
        if !active.can_present_sign_in()
            || OPENING.get()
            || active.bounds.is_none()
            || active.account_sign_in.is_some()
            || !active
                .desktop_auth
                .take_opening(id, local_workspace(&active.origin))
        {
            if active
                .account_sign_in
                .as_ref()
                .is_none_or(|attempt| attempt.id != id)
            {
                active.reply_sign_in(id, "failed", None);
            }
            return Err(UNAVAILABLE);
        }
        active.account_sign_in = Some(AccountSignIn {
            id,
            opening,
            bounds: Some(bounds),
            pane: None,
        });
        Ok(())
    })
    .is_err()
    {
        return;
    }
    OPENING.set(true);
    let host = parent.clone();
    after_webview_event(parent, move || {
        open(&host, view, id, opening, authorization);
        OPENING.set(false);
    });
}

fn open(parent: &WebviewWindow, view: Uuid, id: Uuid, opening: Uuid, authorization: Authorization) {
    if with_view(view, |active| {
        if !same_opening(active, opening) {
            return Err(UNAVAILABLE);
        }
        if !active.can_present_sign_in() {
            active.account_sign_in = None;
            return Err(UNAVAILABLE);
        }
        Ok(())
    })
    .is_err()
    {
        return;
    }

    // Creating a WebView can pump the Windows message loop. Do not hold ADMIN
    // borrowed; dismissal, a route change or disposal can retire the slot.
    let host = parent.clone();
    let built = PrivateSignInPane::open(parent, authorization.url.clone(), None, move |raw| {
        let Ok(url) = Url::parse(&raw) else {
            return false;
        };
        if authorization.is_redirect(&url) {
            if authorization.matching_callback(&url, unix_time_ms()) {
                after_webview_event(&host, move || {
                    let _ = with_view(view, |active| {
                        if active.can_present_sign_in() && same_opening(active, opening) {
                            active.account_sign_in = None;
                            active.desktop_auth.callback(id, url.as_str());
                            active.reply_sign_in(id, "callback", Some(url.as_str()));
                        }
                        Ok(())
                    });
                });
            }
            // Never load even a valid return URL in the provider pane.
            return false;
        }
        public_sign_in_page(&url)
    });

    let _ = with_view(view, |active| {
        if !same_opening(active, opening) {
            return Ok(());
        }
        if !active.can_present_sign_in() {
            active.account_sign_in = None;
        } else if let Ok(pane) = built {
            if let Some(attempt) = &mut active.account_sign_in {
                attempt.pane = Some(pane);
            }
            active.place_sign_in();
            if same_opening(active, opening) {
                active.reply_sign_in(id, "ready", None);
            }
        } else {
            active.account_sign_in = None;
            active.reply_sign_in(id, "failed", None);
        }
        Ok(())
    });
}

fn same_opening(active: &EmbeddedAdmin, opening: Uuid) -> bool {
    active
        .account_sign_in
        .as_ref()
        .is_some_and(|attempt| attempt.opening == opening)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_authentication_cannot_cover_the_desktop_shell() {
        let host = Rect {
            position: PhysicalPosition::new(290, 43).into(),
            size: PhysicalSize::new(850, 700).into(),
        };
        let slot = SignInSlot {
            x: 300,
            y: 200,
            width: 1000,
            height: 1000,
        };
        let placed = clip(host, slot).unwrap();
        assert_eq!(placed.position, PhysicalPosition::new(590, 243).into());
        assert_eq!(placed.size, PhysicalSize::new(550_u32, 500_u32).into());
        assert!(
            clip(
                host,
                SignInSlot {
                    x: u32::MAX,
                    ..slot
                }
            )
            .is_none()
        );
        assert!(clip(host, SignInSlot { height: 0, ..slot }).is_none());
    }
}
