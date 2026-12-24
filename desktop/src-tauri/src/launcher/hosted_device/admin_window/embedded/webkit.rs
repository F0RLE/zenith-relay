use super::{AdminState, owner_state};
#[cfg(not(windows))]
use super::{UNAVAILABLE, WebView, WebViewBuilder, WebviewWindow, receive_state};
use url::Origin;
use uuid::Uuid;

// WebKitGTK reports the top-level URL even for subframe messages. Only the
// selected origin's main document gets this per-view channel in its bootstrap.
pub(super) fn bridge(channel: Uuid) -> String {
    format!(
        "config.signInPage = true;
         config.publishOwnerState = state => window.ipc.postMessage('{channel}:' + JSON.stringify(state));"
    )
}

fn read(origin: &Origin, channel: Uuid, source: &str, message: &str) -> Option<AdminState> {
    let (prefix, json) = message.split_once(':')?;
    if prefix.len() != 36 || Uuid::parse_str(prefix).ok()? != channel {
        return None;
    }
    owner_state(origin, source, json)
}

// Only an explicit sign-in opens the full form. Restore and logout return
// to the connection screen, not a sign-in prompt.
pub(super) fn presentation(
    state: AdminState,
    interactive: bool,
    previous: Option<&AdminState>,
) -> AdminState {
    if matches!(state, AdminState::Guest {})
        && (interactive || matches!(previous, Some(AdminState::SignIn {})))
    {
        AdminState::SignIn {}
    } else {
        state
    }
}

#[cfg(not(windows))]
pub(super) fn configure<'a>(
    builder: WebViewBuilder<'a>,
    parent: &WebviewWindow,
    id: Uuid,
    origin: Origin,
    channel: Uuid,
    ready: impl FnOnce(Result<(), &'static str>) + 'static,
) -> WebViewBuilder<'a> {
    let host = parent.clone();
    let ready = std::cell::RefCell::new(Some(ready));
    builder
        // The login page checks its session only in a visible document.
        // Keep it at probe size until it reports its first validated state.
        .with_visible(true)
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_ipc_handler(move |request| {
            // Presentation only. No Tauri dispatch, provider commands or cookie access.
            let source = request.uri().to_string();
            if let Some(state) = read(&origin, channel, &source, request.body()) {
                receive_state(&host, id, state);
                if let Some(complete) = ready.take() {
                    complete(Ok(()));
                }
            }
        })
}

#[cfg(target_os = "macos")]
pub(super) fn store_id(directory: &std::path::Path) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(directory.as_os_str().as_encoded_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes
}

#[cfg(target_os = "macos")]
pub(super) fn attach(
    builder: WebViewBuilder<'_>,
    parent: &WebviewWindow,
    store: [u8; 16],
) -> Result<WebView, &'static str> {
    use wry::WebViewBuilderExtDarwin;
    // Older WebKit ignores the store ID and would share the default profile.
    let builder = if objc2::available!(macos = 14.0) {
        builder.with_data_store_identifier(store)
    } else {
        builder.with_incognito(true)
    };
    builder.build_as_child(parent).map_err(|_| UNAVAILABLE)
}

#[cfg(target_os = "linux")]
pub(super) fn attach(
    builder: WebViewBuilder<'_>,
    parent: &WebviewWindow,
) -> Result<WebView, &'static str> {
    use gtk::prelude::*;
    use wry::{WebViewBuilderExtUnix, WebViewExtUnix};

    // Wry's native child handle is X11-only. Use a GTK overlay on both X11
    // and Wayland and let the main content continue to size the window.
    let content = parent.default_vbox().map_err(|_| UNAVAILABLE)?;
    let container = content.parent().ok_or(UNAVAILABLE)?;
    let overlay = if let Ok(overlay) = container.clone().downcast::<gtk::Overlay>() {
        overlay
    } else {
        let window = parent.gtk_window().map_err(|_| UNAVAILABLE)?;
        if container != *window.upcast_ref::<gtk::Widget>() {
            return Err(UNAVAILABLE);
        }
        let overlay = gtk::Overlay::new();
        window.remove(&content);
        overlay.add(&content);
        window.add(&overlay);
        overlay.show();
        overlay
    };
    // build_gtk uses Container::add, not Overlay::add_overlay. Move only the
    // new widget, before the first navigation. Wry removes it on drop.
    let staging = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let view = builder.build_gtk(&staging).map_err(|_| UNAVAILABLE)?;
    let widget = view.webview();
    staging.remove(&widget);
    widget.set_halign(gtk::Align::Start);
    widget.set_valign(gtk::Align::Start);
    set_bounds(&view, super::probe_bounds())?;
    overlay.add_overlay(&widget);
    Ok(view)
}

#[cfg(target_os = "linux")]
pub(super) fn set_bounds(view: &WebView, rect: super::Rect) -> Result<(), &'static str> {
    use gtk::prelude::*;
    use wry::WebViewExtUnix;
    let widget = view.webview();
    let scale = f64::from(widget.scale_factor());
    let pos = rect.position.to_logical::<i32>(scale);
    let size = rect.size.to_logical::<i32>(scale);
    widget.set_margin_start(pos.x);
    widget.set_margin_top(pos.y);
    widget.set_size_request(size.width, size.height);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webkit_messages_are_bound_to_the_view_and_owner_document() {
        let channel = Uuid::new_v4();
        let source = "https://relay.example/admin/login";
        let origin = url::Url::parse(source).unwrap().origin();
        let message = format!(r#"{channel}:{{"kind":"guest"}}"#);
        assert!(bridge(channel).contains(&channel.to_string()));
        assert_eq!(
            read(&origin, channel, source, &message),
            Some(AdminState::Guest {})
        );
        assert!(read(&origin, Uuid::new_v4(), source, &message).is_none());
        for other in [
            "https://external.example/admin/login",
            "https://relay.example/admin/profile",
        ] {
            assert!(read(&origin, channel, other, &message).is_none());
        }
        let command = format!(r#"{channel}:{{"kind":"account-move"}}"#);
        assert!(read(&origin, channel, source, &command).is_none());
    }

    #[test]
    fn only_interactive_guests_see_the_sign_in_page() {
        let guest = AdminState::Guest {};
        let page = AdminState::SignIn {};
        assert_eq!(presentation(guest.clone(), true, None), page);
        assert_eq!(presentation(guest.clone(), false, Some(&page)), page);
        assert_eq!(presentation(guest.clone(), false, None), guest);
        let workspace = AdminState::Workspace {
            section: None,
            sections: vec![],
        };
        assert_eq!(presentation(guest.clone(), false, Some(&workspace)), guest);
    }
}
