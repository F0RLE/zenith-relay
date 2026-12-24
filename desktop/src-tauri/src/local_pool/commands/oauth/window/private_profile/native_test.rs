//! Explicit local WebView2 acceptance; no provider or installed Relay is used.
use super::PrivateProfile;
use crate::local_pool::commands::oauth::window::{
    destroy_previous_sign_in_window, embedded, prepare_sign_in_window, sign_in_builder,
    sign_in_window_config,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow, webview::PageLoadEvent};
use tokio::sync::oneshot;
use url::Url;
use wry::dpi::{PhysicalPosition, PhysicalSize};

thread_local! {
    static CHILD: RefCell<Option<(wry::WebView, PrivateProfile)>> = const { RefCell::new(None) };
}

#[test]
#[ignore = "requires a local Windows desktop and WebView2 runtime"]
fn private_webviews_start_clean_while_another_private_window_stays_open() {
    // Leave room for WebView2's nested per-origin IndexedDB/LevelDB paths.
    let fixture = tempfile::Builder::new()
        .prefix("relay-wv-")
        .tempdir()
        .unwrap();
    let root = fixture.path().to_owned();
    let outcome = Arc::new(Mutex::new(None));
    let result = outcome.clone();
    let test_root = root.clone();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    context.config_mut().identifier = "com.zenith.relay.private-sign-in-test".into();
    let app = tauri::Builder::default()
        .any_thread()
        .build(context)
        .unwrap();
    app.run_return(move |app, event| {
        if let tauri::RunEvent::ExitRequested {
            api, code: None, ..
        } = &event
        {
            api.prevent_exit();
        }
        if matches!(event, tauri::RunEvent::Ready) {
            let app = app.clone();
            let result = result.clone();
            let root = test_root.clone();
            tauri::async_runtime::spawn(async move {
                let timeout = if check_native_menu() { 180 } else { 40 };
                let checked =
                    tokio::time::timeout(Duration::from_secs(timeout), check(&app, &root))
                        .await
                        .map_err(|_| "native private-window check timed out".to_owned())
                        .and_then(|value| value);
                *result.lock().unwrap() = Some(checked);
                app.exit(0);
            });
        }
    });
    let checked = outcome.lock().unwrap().take().expect("native check ran");
    checked.unwrap();
    let sessions = root.join("sign-in");
    assert!(std::fs::read_dir(sessions).unwrap().next().is_none());
    fixture.close().unwrap();
}

async fn check(app: &AppHandle, root: &Path) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| error.to_string())?;
    let url = Url::parse(&format!(
        "http://{}/?state=relay-history-canary&login_hint=relay-hint-canary",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let router = axum::Router::new().route("/sw.js", axum::routing::get(|| async {
        ([("content-type","application/javascript")], "self.addEventListener('install', () => self.skipWaiting());")
    })).fallback(|| async {
        axum::response::Html(
            concat!(
                "<!doctype html><meta charset=utf-8><title>Private window test</title>",
                "<script>Notification.requestPermission().then(v => window.permission = v)</script>",
                "<p>WebView2 sign-in field</p><input aria-label='Synthetic sign-in' value='synthetic sign-in'>",
            ),
        )
    });
    tokio::select! {
        result = exercise(app, root, url) => result,
        result = async { axum::serve(listener, router).await } => {
            Err(format!("synthetic HTTP server ended: {result:?}"))
        }
    }
}

async fn exercise(app: &AppHandle, root: &Path, url: Url) -> Result<(), String> {
    let preview_profile = PrivateProfile::create(root).map_err(|error| error.to_string())?;
    let preview = open(app, url.clone(), &preview_profile, Some("private-preview")).await?;
    preview_profile.attach(&preview);
    let first_profile =
        PrivateProfile::for_account(root, "fixture-siwc", false).map_err(|e| e.to_string())?;
    let saved = first_profile.path().to_owned();
    let first = open(app, url.clone(), &first_profile, None).await?;
    first_profile.attach(&first);
    check_denied_permission(&first).await?;
    if evaluate(
        &first,
        "!!(window.RTCPeerConnection || window.webkitRTCPeerConnection || window.WebTransport)",
    )
    .await?
        != false
    {
        return Err("unexpected peer or datagram transport in sign-in".into());
    }
    let written = evaluate(&first, "document.cookie='relay_isolation=first; Path=/; Max-Age=600'; localStorage.setItem('relay-isolation', 'first'); ({cookie:document.cookie,stored:localStorage.getItem('relay-isolation')})").await?;
    if written["stored"] != "first" || written["cookie"] != "relay_isolation=first" {
        return Err("synthetic browser state was not written".into());
    }
    check_stores(&first, true, true).await?;
    PrivateProfile::retain("fixture-siwc");
    destroy_previous_sign_in_window(app)
        .await
        .map_err(|error| format!("{error:?}"))?;
    drop(first);
    let second_profile =
        PrivateProfile::for_account(root, "fixture-excel", false).map_err(|e| e.to_string())?;
    let second = open(app, url.clone(), &second_profile, None).await?;
    second_profile.attach(&second);
    for window in [&preview, &second] {
        check_stores(window, false, false).await?;
        let observed = evaluate(
            window,
            "({cookie:document.cookie,stored:localStorage.getItem('relay-isolation')})",
        )
        .await?;
        if observed["cookie"] != "" || !observed["stored"].is_null() {
            return Err("browser state crossed a private-window boundary".into());
        }
    }
    // Reopening even the same method must not reuse credentials or storage.
    let restored_profile =
        PrivateProfile::for_account(root, "fixture-siwc", true).map_err(|e| e.to_string())?;
    let restored = open(app, url.clone(), &restored_profile, Some("saved-sign-in")).await?;
    restored_profile.attach(&restored);
    check_denied_permission(&restored).await?;
    check_stores(&restored, false, false).await?;
    if evaluate(
        &restored,
        "({cookie:document.cookie,stored:localStorage.getItem('relay-isolation')})",
    )
    .await?
        != serde_json::json!({"cookie": "", "stored": null})
    {
        return Err("saved connection retained private browser data".into());
    }
    restored.destroy().map_err(|e| e.to_string())?;
    second.destroy().map_err(|error| error.to_string())?;
    preview.destroy().map_err(|error| error.to_string())?;
    exercise_embedded(app, root, url).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while super::webview_uses_profile(&saved).unwrap_or(true) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| "saved fixture did not close")?;
    for name in ["History", "History-wal", "History-journal"] {
        let path = saved.join("EBWebView/Default").join(name);
        if path.try_exists().map_err(|e| e.to_string())? {
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            for marker in ["relay-history-canary", "relay-hint-canary"] {
                if bytes.windows(marker.len()).any(|w| w == marker.as_bytes()) {
                    return Err("sign-in parameters persisted in history".into());
                }
            }
        }
    }
    let archive = super::ArchivedSignInProfile::archive(root, "fixture-siwc")
        .map_err(|e| e.to_string())?
        .ok_or("saved fixture was removed on close")?;
    archive.commit().await.map_err(|e| e.to_string())?;
    // Keep the UI event loop alive while native windows and processes shut down.
    tokio::time::timeout(Duration::from_secs(12), async {
        while std::fs::read_dir(root.join("sign-in"))
            .unwrap()
            .next()
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| "native profiles were not cleaned after browser exit")?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    if std::fs::read_dir(root.join("sign-in"))
        .unwrap()
        .next()
        .is_some()
    {
        return Err("browser shutdown recreated a cleaned profile".into());
    }
    Ok(())
}

fn check_native_menu() -> bool {
    // Opt in to a real right-click and Select all on the synthetic field.
    std::env::var_os("RELAY_TEST_NATIVE_SIGN_IN_MENU").is_some_and(|value| !value.is_empty())
}

async fn exercise_embedded(app: &AppHandle, root: &Path, url: Url) -> Result<(), String> {
    let interactive_menu = check_native_menu();
    let parent_profile = PrivateProfile::create(root).map_err(|error| error.to_string())?;
    let parent = open(app, url.clone(), &parent_profile, Some("main")).await?;
    parent_profile.attach(&parent);
    evaluate(
        &parent,
        "localStorage.setItem('relay-isolation', 'main'); \
         const notes = document.querySelector('input'); notes.id = 'notes'; \
         notes.value = 'synthetic notes'; notes.setAttribute('aria-label', 'Relay notes'); \
         document.body.replaceChildren(notes); true",
    )
    .await?;
    let profile = PrivateProfile::create(root).map_err(|error| error.to_string())?;
    let native_parent = parent.clone();
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        let result: Result<(), String> = (|| {
            let view = embedded::build(&native_parent, profile.path(), url, None, |_| true)
                .map_err(|error| format!("{error:?}"))?;
            let bounds = wry::Rect {
                position: PhysicalPosition::new(120, 80).into(),
                size: PhysicalSize::new(360, 240).into(),
            };
            view.set_bounds(bounds).map_err(|error| error.to_string())?;
            let actual = view.bounds().map_err(|error| error.to_string())?;
            if actual.position != bounds.position || actual.size != bounds.size {
                return Err("embedded sign-in bounds did not match the parent client area".into());
            }
            view.set_visible(true).map_err(|error| error.to_string())?;
            CHILD.with(|slot| slot.replace(Some((view, profile))));
            Ok(())
        })();
        let _ = sender.send(result);
    })
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())??;
    let checked = async {
        let observed = loop {
            let observed = evaluate_child(app).await?;
            if observed["title"] == "Private window test" && !observed["permission"].is_null() {
                break observed;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        if observed["permission"] != "denied" {
            return Err("embedded sign-in did not deny notifications".into());
        }
        if observed["tauri"] != "undefined"
            || observed["ipc"] != "undefined"
            || observed["storage"] != serde_json::Value::Null
        {
            return Err(
                "embedded provider page inherits Relay commands or renderer storage".into(),
            );
        }
        if app.get_webview_window("main").is_none() {
            return Err("embedded sign-in replaced the main Tauri webview".into());
        }
        if interactive_menu {
            parent
                .set_title("Relay native sign-in menu test")
                .map_err(|error| error.to_string())?;
            parent.show().map_err(|error| error.to_string())?;
            parent.center().map_err(|error| error.to_string())?;
            parent.set_focus().map_err(|error| error.to_string())?;
            eprintln!("Right-click both fields and choose Select all in each");
            loop {
                let observed = evaluate_child(app).await?;
                let notes = evaluate(
                    &parent,
                    "(() => { const input = document.getElementById('notes'); \
                     return input.value.slice(input.selectionStart, input.selectionEnd); })()",
                )
                .await?;
                if observed["selection"] == "synthetic sign-in" && notes == "synthetic notes" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Ok(())
    };
    let checked = tokio::time::timeout(
        Duration::from_secs(if interactive_menu { 150 } else { 8 }),
        checked,
    )
    .await
    .unwrap_or_else(|_| Err("embedded sign-in pane verification timed out".into()));
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        let child = CHILD.with(|slot| slot.take());
        if let Some((view, _)) = child.as_ref() {
            let _ = view.set_visible(false);
        }
        drop(child);
        let _ = sender.send(());
    })
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?;
    parent.destroy().map_err(|error| error.to_string())?;
    checked
}

async fn evaluate_child(app: &AppHandle) -> Result<Value, String> {
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        CHILD.with_borrow(|slot| {
            if let Some((view, _)) = slot.as_ref() {
                let sender = Mutex::new(Some(sender));
                let _ = view.evaluate_script_with_callback(
                    r#"(() => {
                        const field = document.querySelector('input');
                        return {
                            title: document.title,
                            permission: window.permission,
                            tauri: typeof window.__TAURI_INTERNALS__,
                            ipc: typeof window.ipc,
                            storage: location.protocol === 'http:' ? localStorage.getItem('relay-isolation') : null,
                            selection: field?.value.slice(field.selectionStart, field.selectionEnd)
                        };
                    })()"#,
                    move |value| {
                        if let Some(sender) = sender.lock().unwrap().take() {
                            let _ = sender.send(value);
                        }
                    },
                );
            }
        });
    })
    .map_err(|error| error.to_string())?;
    let raw = receiver.await.map_err(|error| error.to_string())?;
    serde_json::from_str(&raw).map_err(|error| error.to_string())
}

async fn open(
    app: &AppHandle,
    url: Url,
    profile: &PrivateProfile,
    label: Option<&str>,
) -> Result<WebviewWindow, String> {
    let mut config = sign_in_window_config(&url);
    if let Some(label) = label {
        config.label = label.into();
    }
    let (sender, receiver) = oneshot::channel();
    let ready = Mutex::new(Some(sender));
    let window = sign_in_builder(app, &config)
        .map_err(|error| format!("{error:?}"))?
        .data_directory(profile.path().to_path_buf())
        .on_page_load(move |_, payload| {
            if matches!(payload.event(), PageLoadEvent::Finished)
                && payload.url().scheme() == "http"
                && let Some(sender) = ready.lock().unwrap().take()
            {
                let _ = sender.send(());
            }
        })
        .build()
        .map_err(|error| error.to_string())?;
    if label == Some("main") {
        let (menu_result, configured) = oneshot::channel();
        window
            .with_webview(move |webview| {
                let result =
                    zenith_relay_webview2::enable_controller_edit_menu(&webview.controller());
                let _ = menu_result.send(result.map_err(|error| error.to_string()));
            })
            .map_err(|error| error.to_string())?;
        configured.await.map_err(|error| error.to_string())??;
    } else {
        prepare_sign_in_window(&window)
            .await
            .map_err(|error| format!("{error:?}"))?;
    }
    window.navigate(url).map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?;
    Ok(window)
}

async fn check_denied_permission(window: &WebviewWindow) -> Result<(), String> {
    for _ in 0..100 {
        let seen = evaluate(window, "window.permission").await?;
        if seen == "denied" {
            return Ok(());
        }
        if !seen.is_null() {
            return Err(format!(
                "unexpected sign-in notification permission: {seen}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("sign-in notification permission timed out".into())
}

async fn check_stores(window: &WebviewWindow, write: bool, expected: bool) -> Result<(), String> {
    let script = r#"(() => {
        window.__stores = null;
        (async () => {
            if (WRITE) {
                await new Promise((resolve,reject) => {
                    const request = indexedDB.open('relay-isolation',1);
                    request.onsuccess = () => { request.result.close(); resolve(); };
                    request.onupgradeneeded = () => request.result.createObjectStore('fixture');
                    request.onerror = () => reject(new Error(`IndexedDB: ${request.error}`));
                });
                const cache = await caches.open('relay-isolation');
                await cache.put('/isolated',new Response('fixture'));
                await navigator.serviceWorker.register('/sw.js');
                await navigator.serviceWorker.ready;
            }
            return [(await indexedDB.databases()).some(db => db.name === 'relay-isolation'),
                !!await caches.match('/isolated'), !!await navigator.serviceWorker.getRegistration('/')];
        })().then(value => window.__stores=value, error => window.__stores=String(error));
        return true;
    })()"#.replace("WRITE", if write { "true" } else { "false" });
    evaluate(window, &script).await?;
    for _ in 0..100 {
        let seen = evaluate(window, "window.__stores").await?;
        if seen == serde_json::json!([expected, expected, expected]) {
            return Ok(());
        }
        if !seen.is_null() {
            return Err(format!("isolated WebView stores: {seen}"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("WebView storage verification timed out".into())
}

async fn evaluate(window: &WebviewWindow, script: &str) -> Result<Value, String> {
    let (sender, receiver) = oneshot::channel();
    let sender = Mutex::new(Some(sender));
    window
        .eval_with_callback(script, move |value| {
            if let Some(sender) = sender.lock().unwrap().take() {
                let _ = sender.send(value);
            }
        })
        .map_err(|error| error.to_string())?;
    let raw = receiver.await.map_err(|error| error.to_string())?;
    serde_json::from_str(&raw).map_err(|error| error.to_string())
}
