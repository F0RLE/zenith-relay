use std::cell::RefCell;

use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;
use wry::{
    NewWindowResponse, PermissionResponse, ProxyConfig, ProxyEndpoint, Rect, WebContext, WebView,
    WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
};

use super::{
    SignInNavigation, create_private_profile, private_profile::PrivateProfile, session_is_current,
    window_open_error,
};
use crate::local_pool::{accounts::oauth::OAuthClientKind, error::LocalPoolError};

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInBounds {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl SignInBounds {
    fn within(self, parent: PhysicalSize<u32>) -> Option<Rect> {
        let width = self.width.min(parent.width.checked_sub(self.x)?);
        let height = self.height.min(parent.height.checked_sub(self.y)?);
        if width == 0 || height == 0 {
            return None;
        }
        Some(Rect {
            position: PhysicalPosition::new(
                i32::try_from(self.x).ok()?,
                i32::try_from(self.y).ok()?,
            )
            .into(),
            size: PhysicalSize::new(width, height).into(),
        })
    }
}

struct NativeView {
    generation: u64,
    pane: PrivateSignInPane,
    revision: u64,
}

pub(crate) struct PrivateSignInPane {
    // Drop the controller before starting directory cleanup.
    view: WebView,
    _profile: PrivateProfile,
    bounds: Option<Rect>,
}

impl PrivateSignInPane {
    pub(crate) fn open(
        parent: &WebviewWindow,
        url: Url,
        proxy: Option<Url>,
        navigate: impl Fn(String) -> bool + 'static,
    ) -> Result<Self, LocalPoolError> {
        Self::open_account(parent, None, url, proxy, navigate)
    }

    pub(crate) fn open_account(
        parent: &WebviewWindow,
        account: Option<(&str, bool)>,
        url: Url,
        proxy: Option<Url>,
        navigate: impl Fn(String) -> bool + 'static,
    ) -> Result<Self, LocalPoolError> {
        let profile = create_private_profile(parent.app_handle(), account)?;
        let view = build(parent, profile.path(), url, proxy, navigate)?;
        Ok(Self {
            view,
            _profile: profile,
            bounds: None,
        })
    }

    pub(crate) fn show(&mut self, bounds: Option<Rect>) -> Result<(), LocalPoolError> {
        if self.bounds == bounds {
            return Ok(());
        }
        if let Some(bounds) = bounds
            && self.view.set_bounds(bounds).is_err()
        {
            // A failed resize must not leave the provider over the Relay controls.
            self.show(None)?;
            return Err(window_open_error());
        }
        if self.bounds.is_some() != bounds.is_some() {
            self.view
                .set_visible(bounds.is_some())
                .map_err(|_| window_open_error())?;
        }
        self.bounds = bounds;
        Ok(())
    }

    pub(crate) fn focus(&self) {
        if self.bounds.is_some() {
            let _ = self.view.focus();
        }
    }

    #[cfg(test)]
    pub(crate) fn native_view(&self) -> (&WebView, Option<Rect>) {
        (&self.view, self.bounds)
    }
}

thread_local! {
    static SIGN_IN_VIEW: RefCell<Option<NativeView>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub(super) struct SignInView {
    app: AppHandle,
    generation: u64,
}

impl SignInView {
    pub(super) async fn open(
        app: &AppHandle,
        generation: u64,
        authorization_url: Url,
        navigation: SignInNavigation,
        proxy: Option<Url>,
        account_id: String,
        saved_account: bool,
    ) -> Result<Self, LocalPoolError> {
        let handle = Self {
            app: app.clone(),
            generation,
        };
        let app = app.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        handle
            .app
            .run_on_main_thread(move || {
                let result = (|| {
                    let parent = main_window(&app).ok_or_else(window_open_error)?;
                    if !session_is_current(generation) {
                        return Err(window_open_error());
                    }
                    let pane = PrivateSignInPane::open_account(
                        &parent,
                        Some((account_id.as_str(), saved_account)),
                        authorization_url,
                        proxy,
                        move |raw| {
                            if !session_is_current(generation) {
                                return false;
                            }
                            let Ok(url) = Url::parse(&raw) else {
                                return false;
                            };
                            navigation.allows(&url)
                        },
                    )?;
                    if !session_is_current(generation) {
                        return Err(window_open_error());
                    }
                    let previous = SIGN_IN_VIEW.with(|slot| {
                        slot.replace(Some(NativeView {
                            generation,
                            pane,
                            revision: 0,
                        }))
                    });
                    drop(previous);
                    Ok(())
                })();
                let _ = sender.send(result);
            })
            .map_err(|_| window_open_error())?;
        receiver.await.map_err(|_| window_open_error())??;
        Ok(handle)
    }

    pub(super) fn close(&self) {
        let generation = self.generation;
        let _ = self.app.run_on_main_thread(move || {
            let previous = SIGN_IN_VIEW.with_borrow_mut(|slot| {
                if slot
                    .as_ref()
                    .is_some_and(|view| view.generation == generation)
                {
                    slot.take()
                } else {
                    None
                }
            });
            drop(previous);
        });
    }

    pub(super) async fn place(
        &self,
        revision: u64,
        bounds: Option<SignInBounds>,
    ) -> Result<bool, LocalPoolError> {
        let app = self.app.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if !self.dispatch(move |native| {
            let result = (|| {
                if revision <= native.revision {
                    return Ok(true);
                }
                native.revision = revision;
                if let Some(bounds) = bounds {
                    let parent = main_window(&app).ok_or_else(window_open_error)?;
                    let parent_size = parent.inner_size().map_err(|_| window_open_error())?;
                    let clipped = bounds.within(parent_size);
                    native.pane.show(clipped)?;
                    return Ok(clipped.is_some());
                }
                native.pane.show(None)?;
                Ok(true)
            })();
            let _ = sender.send(result);
        }) {
            return Err(window_open_error());
        }
        receiver.await.unwrap_or(Ok(false))
    }

    pub(super) fn focus(&self) {
        self.dispatch(|native| native.pane.focus());
    }

    pub(super) async fn url(&self) -> Option<Url> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.dispatch(move |native| {
            let _ = sender.send(
                native
                    .pane
                    .view
                    .url()
                    .ok()
                    .and_then(|url| Url::parse(&url).ok()),
            );
        });
        receiver.await.ok()?
    }

    pub(super) fn evaluate(
        &self,
        script: String,
        callback: impl Fn(String) + Send + 'static,
    ) -> bool {
        self.dispatch(move |native| {
            let _ = native
                .pane
                .view
                .evaluate_script_with_callback(&script, callback);
        })
    }

    fn dispatch(&self, update: impl FnOnce(&mut NativeView) + Send + 'static) -> bool {
        let generation = self.generation;
        self.app
            .run_on_main_thread(move || {
                if !session_is_current(generation) {
                    return;
                }
                SIGN_IN_VIEW.with_borrow_mut(|slot| {
                    if let Some(view) = slot.as_mut().filter(|view| view.generation == generation) {
                        update(view);
                    }
                });
            })
            .is_ok()
    }
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
}

pub(super) fn build(
    parent: &WebviewWindow,
    profile: &std::path::Path,
    url: Url,
    proxy: Option<Url>,
    navigate: impl Fn(String) -> bool + 'static,
) -> Result<WebView, LocalPoolError> {
    let mut context = WebContext::new(Some(profile.to_path_buf()));
    let mut builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_incognito(true)
        .with_initialization_script_for_main_only(super::SIGN_IN_NETWORK_POLICY, false)
        .with_general_autofill_enabled(false)
        .with_visible(false)
        .with_focused(false)
        .with_devtools(false)
        .with_default_context_menus(false)
        .with_navigation_handler(navigate)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_permission_handler(|kind| {
            super::record_denied_permission(kind);
            PermissionResponse::Deny
        });
    if let Some(proxy) = proxy {
        let host = proxy.host_str().ok_or_else(window_open_error)?;
        let port = proxy
            .port_or_known_default()
            .ok_or_else(window_open_error)?;
        builder = builder.with_proxy_config(ProxyConfig::Http(ProxyEndpoint {
            host: host.into(),
            port: port.to_string(),
        }));
    }
    let view = builder
        .build_as_child(parent)
        .map_err(|_| window_open_error())?;
    zenith_relay_webview2::configure_sign_in(&view.webview()).map_err(|_| window_open_error())?;
    view.load_url(url.as_str())
        .map_err(|_| window_open_error())?;
    Ok(view)
}

pub(super) fn allowed_page(kind: OAuthClientKind, redirect: &Url, url: &Url) -> bool {
    if zenith_relay_core::url_has_userinfo(url) {
        return false;
    }
    if kind == OAuthClientKind::Codex
        && url.origin() == redirect.origin()
        && url.path() == redirect.path()
    {
        return true;
    }
    public_sign_in_page(url)
}

pub(crate) fn public_sign_in_page(url: &Url) -> bool {
    !zenith_relay_core::url_has_userinfo(url)
        && (url.as_str() == "about:blank"
            || (url.scheme() == "https"
                && url.port_or_known_default() == Some(443)
                && url.domain().is_some_and(|domain| {
                    let domain = domain.trim_end_matches('.');
                    domain.contains('.') && !domain.ends_with(".localhost")
                })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_pane_is_clipped_to_the_current_client_area() {
        let small = SignInBounds {
            x: 500,
            y: 150,
            width: 600,
            height: 650,
        };
        let clipped = small.within(PhysicalSize::new(800, 550)).unwrap();
        assert_eq!(clipped.position, PhysicalPosition::new(500, 150).into());
        assert_eq!(clipped.size, PhysicalSize::new(300, 400).into());
        assert!(small.within(PhysicalSize::new(500, 150)).is_none());
        assert!(small.within(PhysicalSize::new(499, 600)).is_none());
    }

    #[test]
    fn only_codex_can_navigate_to_its_exact_http_callback() {
        let redirect = Url::parse("http://localhost:1455/auth/callback").unwrap();
        for (raw, expected) in [
            ("about:blank", true),
            ("https://auth.openai.com/log-in", true),
            ("https://accounts.google.com/", true),
            ("http://localhost:1455/auth/callback?code=synthetic", true),
            ("http://127.0.0.1:1420/", false),
            ("http://localhost:1455/other", false),
            ("https://tauri.localhost/", false),
            ("tauri://localhost/", false),
            ("file:///C:/local", false),
            ("https://username@example.test/", false),
        ] {
            assert_eq!(
                allowed_page(OAuthClientKind::Codex, &redirect, &Url::parse(raw).unwrap()),
                expected,
                "{raw}"
            );
        }
        assert!(!allowed_page(OAuthClientKind::Siwc, &redirect, &redirect));
        assert!(!allowed_page(
            OAuthClientKind::ExcelBps,
            &redirect,
            &redirect
        ));
    }
}
