use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use tauri::{
    AppHandle, Emitter, Manager, State, WebviewWindow, WebviewWindowBuilder,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use crate::local_pool::{DesktopState, commands::gateway::lifecycle as gateway};
use crate::platform::localization::text as ui_text;

pub(crate) const MAIN_WINDOW_LABEL: &str = "main";

const TRAY_ID: &str = "zenith-relay";

pub struct AppState {
    allow_exit: Mutex<bool>,
    startup_window_request: Mutex<Option<bool>>,
    opening_main_window: AtomicBool,
}

struct TrayUi {
    show: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    toggle: MenuItem<tauri::Wry>,
    tray: TrayIcon<tauri::Wry>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            allow_exit: Mutex::new(false),
            startup_window_request: Mutex::new(Some(false)),
            opening_main_window: AtomicBool::new(false),
        }
    }

    pub fn request_exit(&self) {
        if let Ok(mut allow_exit) = self.allow_exit.lock() {
            *allow_exit = true;
        }
    }

    pub fn should_prevent_exit(&self) -> bool {
        self.allow_exit
            .lock()
            .map(|allow_exit| !*allow_exit)
            .unwrap_or(true)
    }

    // Single-instance IPC can arrive before setup finishes. A second launch
    // must not create an empty browser profile ahead of storage migration.
    pub(crate) fn defer_window_during_startup(&self) -> bool {
        let mut pending = zenith_relay_core::poison::mutex(&self.startup_window_request);
        if let Some(requested) = pending.as_mut() {
            *requested = true;
            return true;
        }
        false
    }

    pub(crate) fn finish_startup(&self) -> bool {
        zenith_relay_core::poison::mutex(&self.startup_window_request)
            .take()
            .unwrap_or(false)
    }

    fn try_start_main_window_open(&self) -> bool {
        self.opening_main_window
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn finish_main_window_open(&self) {
        self.opening_main_window.store(false, Ordering::Release);
    }
}

pub fn build_tray(app: &AppHandle, _state: &State<'_, AppState>) -> tauri::Result<()> {
    let show = MenuItem::with_id(
        app,
        "show",
        ui_text(|copy| &copy.open, "Open Zenith Relay"),
        true,
        None::<&str>,
    )?;
    let toggle = MenuItem::with_id(app, "toggle", toggle_text(false), true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        ui_text(|copy| &copy.quit, "Quit"),
        true,
        None::<&str>,
    )?;
    let menu = Menu::with_items(app, &[&show, &toggle, &separator, &quit])?;

    let icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(tooltip_text(false))
        .icon(icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main_window(app),
            "toggle" => {
                let tray = app.state::<TrayUi>();
                let _ = tray.toggle.set_enabled(false);
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    toggle_pool(app).await;
                });
            }
            "quit" => {
                app.state::<AppState>().request_exit();
                #[cfg(windows)]
                crate::launcher::client_start::on_quit();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                match (button, button_state) {
                    (MouseButton::Left, MouseButtonState::Up) => {
                        show_main_window(tray.app_handle());
                    }
                    (MouseButton::Right, MouseButtonState::Down) => {
                        let app = tray.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            refresh_tray(&app).await;
                        });
                    }
                    _ => {}
                }
            }
        })
        .build(app)?;

    app.manage(TrayUi {
        show,
        quit,
        toggle,
        tray,
    });

    Ok(())
}

pub async fn refresh_tray(app: &AppHandle) {
    if let Some(tray) = app.try_state::<TrayUi>() {
        let _ = tray
            .show
            .set_text(ui_text(|copy| &copy.open, "Open Zenith Relay"));
        let _ = tray.quit.set_text(ui_text(|copy| &copy.quit, "Quit"));
    }
    let runtime = app.state::<DesktopState>().gateway.runtime().await;
    let running = runtime.is_some();
    let ui = app.state::<TrayUi>();
    let _ = ui.toggle.set_text(toggle_text(running));
    let _ = ui.toggle.set_enabled(true);
    let _ = ui.tray.set_tooltip(Some(tooltip_text(running)));
}

async fn toggle_pool(app: AppHandle) {
    let running = app
        .state::<DesktopState>()
        .gateway
        .runtime()
        .await
        .is_some();
    let toggle_result = if running {
        gateway::stop_local_gateway(app.clone(), app.state()).await
    } else {
        gateway::start_local_gateway(app.clone(), app.state()).await
    };
    let _ = app.emit("zenith-state-changed", ());
    if toggle_result.is_err() {
        show_main_window(&app);
    }
}

fn toggle_text(running: bool) -> String {
    if running {
        ui_text(|copy| &copy.stop_pool, "Stop pool")
    } else {
        ui_text(|copy| &copy.start_pool, "Start pool")
    }
}

fn tooltip_text(running: bool) -> String {
    format!(
        "Zenith Relay · {}",
        if running {
            ui_text(|copy| &copy.pool_running, "pool running")
        } else {
            ui_text(|copy| &copy.pool_stopped, "pool stopped")
        }
    )
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        if let Some(desktop_state) = app.try_state::<DesktopState>() {
            desktop_state.set_background_session_active(true);
        }
        reveal_main_window(&window);
        return;
    }

    let Some(app_state) = app.try_state::<AppState>() else {
        return;
    };
    if !app_state.try_start_main_window_open() {
        return;
    }

    // WebView2 window creation from a synchronous tray or single-instance
    // handler can deadlock on Windows. Run the creation after that handler
    // returns and coalesce repeated clicks while it is in flight.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            reveal_main_window(&window);
        } else {
            // The frontend reveals a new window after applying its saved theme.
            let _ = create_main_window(&app);
        }
        if let Some(app_state) = app.try_state::<AppState>() {
            app_state.finish_main_window_open();
        }
    });
}

fn reveal_main_window(window: &WebviewWindow<tauri::Wry>) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// Creates the primary webview with the persistent data directory used by the
/// initial application window. The native app, tray, and local gateway remain
/// alive when this window is later destroyed.
pub fn create_main_window(app: &AppHandle) -> tauri::Result<WebviewWindow<tauri::Wry>> {
    let window_config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW_LABEL)
        .ok_or_else(|| std::io::Error::other("main window configuration is missing"))?;
    let builder = WebviewWindowBuilder::from_config(app, window_config)?.visible(false);
    #[cfg(not(target_os = "macos"))]
    let builder = builder
        .data_directory(crate::platform::webview_data_dir(app).map_err(std::io::Error::other)?);
    // WKWebView's default website data store is not selected by data_directory.
    // A development window must not borrow release cookies or display snapshots.
    #[cfg(all(target_os = "macos", debug_assertions))]
    let builder = builder.incognito(true);
    let builder = builder.on_page_load(|_, payload| {
        if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
            #[cfg(windows)]
            crate::local_pool::commands::oauth::close_embedded_sign_in();
            crate::launcher::hosted_device::admin_window::discard();
        }
    });
    #[cfg(target_os = "macos")]
    let builder = builder
        .decorations(true)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true);
    let window = builder.build()?;
    #[cfg(windows)]
    window.with_webview(|webview| {
        if zenith_relay_webview2::enable_controller_edit_menu(&webview.controller()).is_err() {
            crate::diagnostics::breadcrumb("desktop", "native_edit_menu_unavailable", &[]);
        }
    })?;
    if let Some(desktop_state) = app.try_state::<DesktopState>() {
        desktop_state.set_background_session_active(true);
    }
    Ok(window)
}

/// Releases the primary WebView when Relay moves to the tray, unless an
/// open sign-in still needs the renderer.
pub fn close_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    if crate::launcher::hosted_device::admin_window::is_open() {
        let _ = window.hide();
        return;
    }
    if crate::local_pool::commands::oauth::has_sign_in_window() {
        let _ = window.hide();
        return;
    }
    if window.destroy().is_err() {
        let _ = window.hide();
    }
}

pub(crate) fn is_main_window_label(label: &str) -> bool {
    label == MAIN_WINDOW_LABEL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_toggle_label_tracks_pool_state() {
        assert_eq!(toggle_text(true), "Stop pool");
        assert_eq!(toggle_text(false), "Start pool");
    }

    #[test]
    fn second_launch_waits_for_storage_and_wakes_a_tray_only_start_once() {
        let state = AppState::new();
        assert!(state.defer_window_during_startup());
        assert!(state.defer_window_during_startup());
        assert!(state.finish_startup());
        assert!(!state.defer_window_during_startup());
        assert!(!state.finish_startup());
        assert!(!AppState::new().finish_startup());
    }

    #[test]
    fn main_window_opening_is_single_flight() {
        let state = AppState::new();

        assert!(state.try_start_main_window_open());
        assert!(!state.try_start_main_window_open());
        state.finish_main_window_open();
        assert!(state.try_start_main_window_open());
    }

    #[test]
    fn main_window_lifecycle_does_not_match_auxiliary_windows() {
        assert!(is_main_window_label(MAIN_WINDOW_LABEL));
        assert!(!is_main_window_label("oauth"));
    }

    #[test]
    fn runtime_stays_alive_until_the_user_explicitly_quits() {
        let state = AppState::new();

        assert!(state.should_prevent_exit());
        state.request_exit();
        assert!(!state.should_prevent_exit());
    }
}
