use super::{
    super::{
        account_authorization_popup, popup_allowed,
        sign_in::{SignInCommand, local_workspace},
    },
    TLS_UNTRUSTED, UNAVAILABLE, account_move, account_sign_in, desktop_auth, owner_state,
    receive_state, with_view,
};
use crate::local_pool::commands::oauth::private_sign_in_supported;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tauri::WebviewWindow;
use url::{Origin, Url};
use uuid::Uuid;
use wry::{
    NewWindowResponse, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};
use zenith_relay_webview2::{InitialNavigation, receive_web_messages, watch_initial_navigation};

#[derive(Clone)]
pub(super) struct Features {
    pub(super) account_move: bool,
    pub(super) account_sign_in: bool,
    pub(super) move_epoch: Arc<AtomicU64>,
}

impl Features {
    pub(super) fn new(url: &Url) -> Self {
        Self {
            account_move: zenith_relay_hosted_device::trusted_local_origin(url),
            account_sign_in: url.scheme() == "https" && private_sign_in_supported(),
            move_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(super) fn configure(&self, config: &mut serde_json::Value) {
        if self.account_sign_in {
            config["nativeAccountSignIn"] = 1.into();
            config["desktopAuthorization"] = 1.into();
        }
        if self.account_move {
            config["nativeAccountMove"] = 1.into();
        }
    }

    pub(super) fn started(&self, chrome: &WebviewWindow, id: Uuid) {
        self.move_epoch.fetch_add(1, Ordering::AcqRel);
        if self.account_sign_in {
            let _ = chrome.run_on_main_thread(move || {
                let _ = with_view(id, |active| {
                    active.account_sign_in = None;
                    active.desktop_auth = desktop_auth::Context::default();
                    Ok(())
                });
            });
        }
    }

    pub(super) fn build(
        &self,
        builder: WebViewBuilder<'_>,
        parent: &WebviewWindow,
        id: Uuid,
        url: &Url,
        current: Rc<RefCell<Origin>>,
        ready: impl FnOnce(Result<(), &'static str>) + 'static,
    ) -> Result<WebView, &'static str> {
        let popup_origin = url.origin();
        let view = builder
            .with_browser_accelerator_keys(false)
            .with_new_window_req_handler(move |raw, _| {
                let Ok(url) = Url::parse(&raw) else {
                    return NewWindowResponse::Deny;
                };
                if *current.borrow() != popup_origin || !popup_allowed(&popup_origin, &url) {
                    return NewWindowResponse::Deny;
                }
                if account_authorization_popup(&url) {
                    return NewWindowResponse::Deny;
                }
                NewWindowResponse::Allow
            })
            .build_as_child(parent)
            .map_err(|_| UNAVAILABLE)?;
        watch_initial_navigation(&view.webview(), url.to_string(), move |status| {
            ready(match status {
                InitialNavigation::Loaded => Ok(()),
                InitialNavigation::CertificateError => Err(TLS_UNTRUSTED),
                InitialNavigation::Failed => Err(UNAVAILABLE),
            });
        })
        .map_err(|_| UNAVAILABLE)?;
        let host = parent.clone();
        let origin = url.origin();
        let native_move = self.account_move;
        let native_sign_in = self.account_sign_in;
        receive_web_messages(&view.webview(), move |source, json| {
            if native_sign_in
                && let Some(command) = desktop_auth::Command::read(&origin, &source, &json)
            {
                let parent = host.clone();
                let _ = host.run_on_main_thread(move || desktop_auth::handle(&parent, id, command));
                return;
            }
            if native_move
                && let Some(command) = account_move::Command::read(&origin, &source, &json)
            {
                let parent = host.clone();
                let _ = host.run_on_main_thread(move || account_move::handle(&parent, id, command));
                return;
            }
            if native_sign_in
                && let Some(command) = if local_workspace(&origin) {
                    SignInCommand::read(&origin, &source, &json)
                } else {
                    SignInCommand::read_approved(&origin, &source, &json)
                }
            {
                let parent = host.clone();
                let _ =
                    host.run_on_main_thread(move || account_sign_in::handle(&parent, id, command));
                return;
            }
            if let Some(state) = owner_state(&origin, &source, &json) {
                receive_state(&host, id, state);
            }
        })
        .map_err(|_| UNAVAILABLE)?;
        Ok(view)
    }
}
