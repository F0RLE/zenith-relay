use super::{
    AdminAppearance, AdminSection, AdminState, AdminView, PaneBounds, UNAVAILABLE,
    navigation_allowed, owner_state,
};
use crate::{platform, storage_paths::StoragePaths};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tauri::{Emitter, Manager, WebviewWindow, Window};
use url::{Origin, Url};
use uuid::Uuid;
use wry::{
    Rect, WebContext, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

#[cfg(windows)]
mod account_move;
#[cfg(windows)]
mod account_sign_in;
#[cfg(windows)]
mod desktop_auth;
#[cfg(any(not(windows), test))]
mod webkit;
#[cfg(windows)]
mod webview2;
#[cfg(windows)]
pub(super) use account_move::{notify as notify_account_move, peer as move_peer};

const TITLE_BAR: f64 = 34.0;
const ORIGIN_EVENT: &str = "relay-hosted-admin-origin";
const STATE_EVENT: &str = "relay-hosted-admin-state";
#[cfg(windows)]
const TLS_UNTRUSTED: &str = "hosted_admin_tls_untrusted";
const APPEARANCE_KEY: &str = "relay-hosted-desktop-appearance";

struct EmbeddedAdmin {
    id: Uuid,
    origin: Origin,
    current_origin: Rc<RefCell<Origin>>,
    loaded: bool,
    prompt_passkey: bool,
    state: Option<AdminState>,
    bounds: Option<PaneBounds>,
    placement_revision: u64,
    appearance_revision: u64,
    #[cfg(windows)]
    native_account_sign_in: bool,
    #[cfg(windows)]
    native_account_move: bool,
    #[cfg(windows)]
    move_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    #[cfg(windows)]
    account_sign_in: Option<account_sign_in::AccountSignIn>,
    #[cfg(windows)]
    desktop_auth: desktop_auth::Context,
    view: WebView,
}

thread_local! {
    static ADMIN: RefCell<Option<EmbeddedAdmin>> = const { RefCell::new(None) };
    static BUILDING: Cell<bool> = const { Cell::new(false) };
}

pub(in super::super) async fn open(
    parent: &WebviewWindow,
    id: Uuid,
    url: Url,
    appearance: AdminAppearance,
    prompt_passkey: bool,
) -> Result<AdminView, &'static str> {
    let root = platform::relay_dir(parent.app_handle()).map_err(|_| UNAVAILABLE)?;
    open_in_root(parent, root, id, url, appearance, prompt_passkey).await
}

async fn open_in_root(
    parent: &WebviewWindow,
    root: PathBuf,
    id: Uuid,
    url: Url,
    appearance: AdminAppearance,
    prompt_passkey: bool,
) -> Result<AdminView, &'static str> {
    let (loaded, ready) = tokio::sync::oneshot::channel();
    let active = on_main(parent, move |window| {
        if is_open() || crate::local_pool::commands::oauth::has_sign_in_window() {
            return Err(UNAVAILABLE);
        }
        BUILDING.set(true);
        let result = open_at(
            window,
            &root,
            id,
            url,
            appearance,
            prompt_passkey,
            move |outcome| {
                let _ = loaded.send(outcome);
            },
        );
        BUILDING.set(false);
        result
    })
    .await??;
    let result = tokio::time::timeout(Duration::from_secs(20), ready).await;
    on_main(parent, move |window| {
        let result = match result {
            Ok(Ok(Ok(()))) => reveal(window, id),
            Ok(Ok(Err(error))) => Err(error),
            _ => Err(UNAVAILABLE),
        };
        if result.is_err() {
            discard_id(Some(id));
        }
        result
    })
    .await??;
    Ok(active)
}

async fn on_main<T: Send + 'static>(
    parent: &WebviewWindow,
    work: impl FnOnce(&WebviewWindow) -> T + Send + 'static,
) -> Result<T, &'static str> {
    let (send, recv) = tokio::sync::oneshot::channel();
    let window = parent.clone();
    parent
        .run_on_main_thread(move || {
            if !send.is_closed() {
                let _ = send.send(work(&window));
            }
        })
        .map_err(|_| UNAVAILABLE)?;
    recv.await.map_err(|_| UNAVAILABLE)
}

pub(in super::super) async fn close(parent: &WebviewWindow, id: Uuid) -> Result<(), &'static str> {
    on_main(parent, move |window| {
        if discard_id(Some(id)) {
            let _ = window.set_focus();
        }
    })
    .await
}

pub(crate) fn is_open() -> bool {
    BUILDING.get() || ADMIN.with_borrow(|slot| slot.is_some())
}

pub(crate) fn discard() {
    discard_id(None);
}

fn discard_id(id: Option<Uuid>) -> bool {
    let view = ADMIN.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|active| id.is_none_or(|id| active.id == id))
        {
            slot.take()
        } else {
            None
        }
    });
    #[cfg(windows)]
    if let Some(active) = &view {
        active.invalidate_move_session();
    }
    view.is_some()
}

fn with_view<T>(
    id: Uuid,
    work: impl FnOnce(&mut EmbeddedAdmin) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    ADMIN.with_borrow_mut(|slot| {
        work(
            slot.as_mut()
                .filter(|active| active.id == id)
                .ok_or(UNAVAILABLE)?,
        )
    })
}

fn reveal(window: &WebviewWindow, id: Uuid) -> Result<(), &'static str> {
    with_view(id, |active| {
        active.view.set_visible(true).map_err(|_| UNAVAILABLE)?;
        active.loaded = true;
        publish_state(window, active);
        Ok(())
    })
}

fn receive_state(host: &WebviewWindow, id: Uuid, state: AdminState) {
    let parent = host.clone();
    let _ = host.run_on_main_thread(move || {
        let _ = with_view(id, |active| {
            #[cfg(not(windows))]
            let state = webkit::presentation(state, active.prompt_passkey, active.state.as_ref());
            active.state = Some(state);
            publish_state(&parent, active);
            Ok(())
        });
    });
}

fn publish_state(window: &WebviewWindow, active: &mut EmbeddedAdmin) {
    let Some(state) = &active.state else {
        return;
    };
    if !active.loaded {
        return;
    }
    #[cfg(windows)]
    {
        if !active.can_present_sign_in() {
            active.account_sign_in = None;
        }
        if !matches!(state, AdminState::Workspace { .. }) {
            active.desktop_auth = desktop_auth::Context::default();
            active.invalidate_move_session();
        }
    }
    let should_prompt =
        matches!(state, AdminState::Guest {}) && std::mem::take(&mut active.prompt_passkey);
    let state = if should_prompt {
        if request_passkey(active).is_ok() {
            AdminState::Prompting {}
        } else {
            AdminState::Unavailable {}
        }
    } else {
        active.prompt_passkey = false;
        state.clone()
    };
    if !matches!(
        state,
        AdminState::Workspace { .. }
            | AdminState::SignIn {}
            | AdminState::Code {}
            | AdminState::Prompting {}
    ) {
        // Never leave a guest page visible in the area that held protected content.
        let _ = active.view.set_visible(false);
        active.bounds = None;
    }
    let _ = window.emit_to(window.label(), STATE_EVENT, (active.id, state));
    #[cfg(windows)]
    account_move::notify_ready(active);
}

fn request_passkey(active: &EmbeddedAdmin) -> Result<(), &'static str> {
    let origin =
        serde_json::to_string(&active.origin.ascii_serialization()).map_err(|_| UNAVAILABLE)?;
    active.view.focus().map_err(|_| UNAVAILABLE)?;
    active
        .view
        .evaluate_script(&format!(
            "if (location.origin === {origin} && location.pathname === '/admin/login') {{
            document.documentElement.dataset.relayHostedPasskey = 'true';
            window.dispatchEvent(new Event('relay-hosted-passkey'));
        }}"
        ))
        .map_err(|_| UNAVAILABLE)
}

// A visible, focusable Hosted document is needed for WebAuthn. Until a
// server session or a second-factor form is ready, keep the Desktop UI visible.
fn probe_bounds() -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, TITLE_BAR).into(),
        size: LogicalSize::new(1.0, 1.0).into(),
    }
}

fn fit(bounds: PaneBounds, width: f64, height: f64) -> Option<Rect> {
    if ![bounds.x, bounds.y, bounds.width, bounds.height]
        .iter()
        .all(|n| n.is_finite())
        || width < 1.0
        || height <= TITLE_BAR
    {
        return None;
    }
    let x = bounds.x.clamp(0.0, width - 1.0);
    let y = bounds.y.clamp(TITLE_BAR, height - 1.0);
    let w = (bounds.x + bounds.width).clamp(0.0, width) - x;
    let h = (bounds.y + bounds.height).clamp(0.0, height) - y;
    (w >= 1.0 && h >= 1.0).then(|| Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w, h).into(),
    })
}

#[cfg(target_os = "linux")]
use webkit::set_bounds;

#[cfg(not(target_os = "linux"))]
fn set_bounds(view: &WebView, rect: Rect) -> Result<(), &'static str> {
    view.set_bounds(rect).map_err(|_| UNAVAILABLE)
}

pub(in super::super) async fn place(
    parent: &WebviewWindow,
    id: Uuid,
    revision: u64,
    bounds: Option<PaneBounds>,
) -> Result<(), &'static str> {
    on_main(parent, move |window| {
        with_view(id, |active| {
            if revision <= active.placement_revision {
                return Ok(());
            }
            active.placement_revision = revision;
            if let Some(bounds) = bounds {
                let code = matches!(active.state, Some(AdminState::Code {}));
                if !code
                    && !matches!(
                        active.state,
                        Some(AdminState::Workspace { .. } | AdminState::SignIn {})
                    )
                {
                    return Err(UNAVAILABLE);
                }
                let size = window
                    .inner_size()
                    .map_err(|_| UNAVAILABLE)?
                    .to_logical::<f64>(window.scale_factor().map_err(|_| UNAVAILABLE)?);
                let Some(rect) = fit(bounds, size.width, size.height) else {
                    return Err(UNAVAILABLE);
                };
                set_bounds(&active.view, rect)?;
                if active.bounds.is_none() {
                    active.view.set_visible(true).map_err(|_| UNAVAILABLE)?;
                    if code {
                        let _ = active.view.focus();
                    }
                }
                active.bounds = Some(bounds);
            } else if active.bounds.take().is_some() {
                #[cfg(windows)]
                active.place_sign_in();
                active.view.set_visible(false).map_err(|_| UNAVAILABLE)?;
                let _ = window.set_focus();
                return Ok(());
            }
            #[cfg(windows)]
            active.place_sign_in();
            Ok(())
        })
    })
    .await?
}

pub(in super::super) async fn navigate(
    parent: &WebviewWindow,
    id: Uuid,
    section: AdminSection,
) -> Result<(), &'static str> {
    on_main(parent, move |_| with_view(id, |active| {
        if !matches!(&active.state, Some(AdminState::Workspace { sections, .. }) if sections.contains(&section)) {
            return Err(UNAVAILABLE);
        }
        #[cfg(windows)]
        if section != AdminSection::Connections {
            active.account_sign_in = None;
        }
        let value = serde_json::to_value(section).map_err(|_| UNAVAILABLE)?;
        let path = format!("/admin/{}", value.as_str().ok_or(UNAVAILABLE)?);
        if *active.current_origin.borrow() != active.origin {
            let url = format!("{}{path}", active.origin.ascii_serialization());
            return active.view.load_url(&url).map_err(|_| UNAVAILABLE);
        }
        let path = serde_json::to_string(&path).map_err(|_| UNAVAILABLE)?;
        let origin = serde_json::to_string(&active.origin.ascii_serialization()).map_err(|_| UNAVAILABLE)?;
        active.view.evaluate_script(&format!(
            "if (location.origin === {origin} && window.dispatchEvent(new CustomEvent(
                'relay-hosted-navigate', {{ detail: {path}, cancelable: true }}
            ))) location.assign({path});"
        )).map_err(|_| UNAVAILABLE)
    })).await?
}

pub(in super::super) async fn set_appearance(
    parent: &WebviewWindow,
    id: Uuid,
    revision: u64,
    appearance: AdminAppearance,
) -> Result<(), &'static str> {
    on_main(parent, move |_| {
        with_view(id, |active| {
            if revision <= active.appearance_revision || *active.current_origin.borrow() != active.origin {
                return Ok(());
            }
            let origin =
                serde_json::to_string(&active.origin.ascii_serialization()).map_err(|_| UNAVAILABLE)?;
            let appearance =
                serde_json::to_string(&validated_appearance(appearance)).map_err(|_| UNAVAILABLE)?;
            active
                .view
                .evaluate_script(&format!(
                    "if (location.origin === {origin} && window.__RELAY_HOSTED_DESKTOP__?.integrated) {{
                        const appearance = {appearance};
                        window.__RELAY_HOSTED_DESKTOP__ = Object.freeze({{ ...window.__RELAY_HOSTED_DESKTOP__, ...appearance }});
                        try {{ sessionStorage.setItem('{APPEARANCE_KEY}', JSON.stringify(appearance)); }} catch {{}}
                        window.dispatchEvent(new Event('relay-hosted-appearance'));
                    }}"
                ))
                .map_err(|_| UNAVAILABLE)?;
            active.appearance_revision = revision;
            Ok(())
        })
    })
    .await?
}

fn validated_appearance(mut appearance: AdminAppearance) -> AdminAppearance {
    appearance.locale = appearance.locale.filter(|locale| {
        locale.len() <= 32
            && locale
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    });
    appearance
}

pub(crate) fn resize(window: &Window) {
    let (Ok(size), Ok(scale)) = (window.inner_size(), window.scale_factor()) else {
        return;
    };
    let size = size.to_logical::<f64>(scale);
    ADMIN.with_borrow_mut(|slot| {
        if let Some(active) = slot
            && let Some(bounds) = active.bounds
            && let Some(rect) = fit(bounds, size.width, size.height)
        {
            let _ = set_bounds(&active.view, rect);
            #[cfg(windows)]
            active.place_sign_in();
        }
    });
}

fn profile_id(origin: &Origin) -> String {
    let hash = Sha256::digest(origin.ascii_serialization().as_bytes());
    hex::encode(&hash[..16])
}

fn open_at(
    parent: &WebviewWindow,
    root: &Path,
    id: Uuid,
    url: Url,
    appearance: AdminAppearance,
    prompt_passkey: bool,
    ready: impl FnOnce(Result<(), &'static str>) + 'static,
) -> Result<AdminView, &'static str> {
    let origin = url.origin();
    let key = profile_id(&origin);
    #[cfg(windows)]
    let features = webview2::Features::new(&url);
    let active = AdminView {
        id,
        origin: origin.ascii_serialization(),
        #[cfg(windows)]
        account_move: features.account_move.then_some(true),
        #[cfg(not(windows))]
        account_move: None,
    };
    let directory = StoragePaths::from_root(root)
        .hosted_webviews_root()
        .join(key);
    platform::ensure_local_data_directory(&directory).map_err(|_| UNAVAILABLE)?;
    let injected = validated_appearance(appearance);
    let mut config = serde_json::to_value(&injected).map_err(|_| UNAVAILABLE)?;
    config["integrated"] = true.into();
    #[cfg(windows)]
    let bridge = {
        features.configure(&mut config);
        ""
    };
    #[cfg(not(windows))]
    let channel = Uuid::new_v4();
    #[cfg(not(windows))]
    let bridge = webkit::bridge(channel);
    let origin_json = serde_json::to_string(&active.origin).map_err(|_| UNAVAILABLE)?;
    let init = format!(
        "if (window === window.top && location.origin === {origin_json}) {{
            const config = {config};
            {bridge}
            try {{
                const current = JSON.parse(sessionStorage.getItem('{APPEARANCE_KEY}'));
                if (current?.theme === 'light' || current?.theme === 'dark') config.theme = current.theme;
                if (typeof current?.locale === 'string') config.locale = current.locale;
                if (typeof current?.sidebarCollapsed === 'boolean') config.sidebarCollapsed = current.sidebarCollapsed;
            }} catch {{}}
            window.__RELAY_HOSTED_DESKTOP__ = Object.freeze(config);
        }}"
    );
    let theme_color = match injected.theme {
        Some(super::Theme::Dark) => (20, 20, 20, 255),
        _ => (244, 243, 238, 255),
    };

    #[cfg(target_os = "macos")]
    let store = webkit::store_id(&directory);
    let mut context = WebContext::new(Some(directory));
    let current = Rc::new(RefCell::new(origin.clone()));
    let page_origin = Rc::clone(&current);
    let navigate_origin = origin.clone();
    let chrome = parent.clone();
    #[cfg(windows)]
    let navigation = features.clone();
    // This raw child has no Tauri protocols, commands or access to the parent DOM.
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_bounds(probe_bounds())
        .with_background_color(theme_color)
        .with_visible(false)
        .with_focused(false)
        .with_devtools(false)
        .with_general_autofill_enabled(false)
        .with_initialization_script(init)
        .with_navigation_handler(move |raw| {
            Url::parse(&raw).is_ok_and(|url| navigation_allowed(&navigate_origin, &url))
        })
        .with_on_page_load_handler(move |_event, raw| {
            #[cfg(windows)]
            if matches!(_event, wry::PageLoadEvent::Started) {
                navigation.started(&chrome, id);
            }
            if let Ok(url) = Url::parse(&raw)
                && let origin @ Origin::Tuple(..) = url.origin()
            {
                if page_origin.replace(origin.clone()) == origin {
                    return;
                }
                let _ = chrome.emit_to(
                    chrome.label(),
                    ORIGIN_EVENT,
                    AdminView {
                        id,
                        origin: origin.ascii_serialization(),
                        account_move: None,
                    },
                );
            }
        });
    #[cfg(windows)]
    let view = features.build(builder, parent, id, &url, current.clone(), ready)?;
    #[cfg(not(windows))]
    let builder = webkit::configure(builder, parent, id, origin.clone(), channel, ready);
    #[cfg(target_os = "macos")]
    let view = webkit::attach(builder, parent, store)?;
    #[cfg(target_os = "linux")]
    let view = webkit::attach(builder, parent)?;
    view.load_url(url.as_str()).map_err(|_| UNAVAILABLE)?;
    ADMIN.with_borrow_mut(|slot| {
        *slot = Some(EmbeddedAdmin {
            id,
            origin,
            current_origin: current,
            loaded: false,
            prompt_passkey,
            state: None,
            bounds: None,
            placement_revision: 0,
            appearance_revision: 0,
            #[cfg(windows)]
            native_account_sign_in: features.account_sign_in,
            #[cfg(windows)]
            native_account_move: features.account_move,
            #[cfg(windows)]
            move_epoch: features.move_epoch,
            #[cfg(windows)]
            account_sign_in: None,
            #[cfg(windows)]
            desktop_auth: desktop_auth::Context::default(),
            view,
        });
    });
    Ok(active)
}

#[cfg(all(windows, test))]
#[path = "native_test.rs"]
mod native_test;
