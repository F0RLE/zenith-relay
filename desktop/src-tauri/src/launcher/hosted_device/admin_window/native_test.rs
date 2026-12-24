use super::{super::sign_in::local_workspace, *};
use axum::{
    Router,
    response::{Html, Redirect},
    routing::get,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder};
use tokio::{net::TcpListener, sync::Notify};
use wry::WebViewExtWindows;

#[test]
fn hosted_profiles_use_the_origin_including_port() {
    let key = |value: &str| profile_id(&Url::parse(value).unwrap().origin());
    assert_eq!(
        key("https://localhost:14742/admin/pools"),
        key("https://localhost:14742/admin/login")
    );
    assert_ne!(
        key("https://localhost:14742/admin/pools"),
        key("https://localhost:14743/admin/pools")
    );
    assert_ne!(
        key("https://localhost:14742/admin/pools"),
        key("http://localhost:14742/admin/pools")
    );
}

#[test]
#[ignore = "requires a Windows desktop and WebView2 runtime"]
fn embedded_admin_keeps_its_session_without_desktop_ipc() {
    let root = crate::files::test_temp_root("hosted-admin-native");
    let test_root = root.clone();
    let outcome = Arc::new(Mutex::new(None));
    let result = Arc::clone(&outcome);
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    context.config_mut().identifier = "com.zenith.relay.hosted-admin-test".into();
    context.config_mut().app.app_directories_override = Some(
        tauri::utils::config::AppDirectoriesOverride::Root(root.clone()),
    );
    let app = tauri::Builder::default()
        .any_thread()
        .build(context)
        .unwrap();
    app.run_return(move |app, event| match event {
        tauri::RunEvent::Ready => {
            let app = app.clone();
            let result = Arc::clone(&result);
            let root = test_root.clone();
            tauri::async_runtime::spawn(async move {
                let checked = tokio::time::timeout(Duration::from_secs(45), check(&app, &root))
                    .await
                    .unwrap_or_else(|_| Err("WebView2 fixture timed out".to_owned()));
                *result.lock().unwrap() = Some(checked);
                app.exit(0);
            });
        }
        tauri::RunEvent::ExitRequested {
            api, code: None, ..
        } => api.prevent_exit(),
        _ => {}
    });
    outcome
        .lock()
        .unwrap()
        .take()
        .expect("fixture ran")
        .unwrap();
    let _ = std::fs::remove_dir_all(root);
}

async fn on_ui<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (send, recv) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = send.send(work());
    })
    .map_err(|e| e.to_string())?;
    recv.await.map_err(|e| e.to_string())
}

async fn check(app: &AppHandle, root: &Path) -> Result<(), String> {
    let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let second = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = |listener: &TcpListener| {
        Url::parse(&format!(
            "http://{}/admin/overview",
            listener.local_addr().unwrap()
        ))
        .unwrap()
    };
    let popup_loaded = Arc::new(Notify::new());
    let notified = Arc::clone(&popup_loaded);
    let router = Router::new()
        .route("/launch", get(|| async { Redirect::to("/admin/login") }))
        .route(
            "/admin/login",
            get(|| async {
                Html(
                    "<title>Owner sign-in fixture</title><script>
                    window.requests = 0;
                    window.addEventListener('relay-hosted-passkey', () => window.requests++);
                    chrome.webview.postMessage({kind:'guest'});
                </script>",
                )
            }),
        )
        .route(
            "/authorization",
            get(move || async move {
                notified.notify_one();
                Html("<title>Authorization fixture</title><script>window.close()</script>")
            }),
        )
        .fallback(|| async {
            Html("<title>Hosted fixture</title><h1>Connections</h1><script>
                chrome.webview.postMessage({kind:'workspace',section:'overview',sections:['overview','profile']});
                window.addEventListener('relay-hosted-navigate', event => {
                    event.preventDefault();
                    history.pushState(null, '', event.detail);
                    chrome.webview.postMessage({kind:'workspace',section:'profile',sections:['overview','profile']});
                });
            </script>")
        });
    let origin_a = url(&first);
    let origin_b = url(&second);
    let parent = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(origin_a.clone()))
        .decorations(false)
        .inner_size(960., 640.)
        .visible(false)
        .data_directory(root.join("desktop-profile"))
        .build()
        .map_err(|e| format!("could not create fixture parent: {e}"))?;
    tokio::select! {
        result = exercise(&parent, root, origin_a, origin_b, popup_loaded) => result?,
        result = axum::serve(first, router.clone()) => return Err(format!("Hosted fixture stopped: {result:?}")),
        result = axum::serve(second, router) => return Err(format!("Second Hosted fixture stopped: {result:?}")),
    }

    // Serve native_sign_in_fixture.html at /admin/overview on this trusted HTTPS localhost origin.
    if let Ok(origin) = std::env::var("RELAY_TEST_HOSTED_NATIVE_SIGN_IN_ORIGIN")
        && !origin.is_empty()
    {
        exercise_account_sign_in(&parent, root, &origin).await?;
    }

    // Optional: native discovery trusts this private CA, but WebView2 must not inherit it.
    if let (Ok(address), Ok(ca)) = (
        std::env::var("RELAY_TEST_HOSTED_UNTRUSTED_ORIGIN"),
        std::env::var("RELAY_TEST_HOSTED_CA"),
    ) {
        let pem = std::fs::read(ca).map_err(|e| e.to_string())?;
        zenith_relay_hosted_device::configure_loopback_ca(&address, &pem)?;
        let target = zenith_relay_hosted_device::discover_admin(&address).await?;
        assert_eq!(
            open_test(&parent, root, target, true)
                .await
                .err()
                .as_deref(),
            Some(TLS_UNTRUSTED)
        );
        assert!(!on_ui(app, is_open).await?);
    }
    on_ui(app, discard).await?;
    Ok(())
}

async fn exercise_account_sign_in(
    parent: &WebviewWindow,
    root: &Path,
    address: &str,
) -> Result<(), String> {
    use zenith_relay_core::{
        providers::chatgpt::connector::oauth::{CodexOAuthClient, OAuthClientKind},
        unix_time_ms,
    };

    // The HTTPS fixture serves only a synthetic owner document. Do not reach the provider.
    let args = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    assert!(args.contains("MAP auth.openai.com ~NOTFOUND") && args.contains("--no-proxy-server"));
    let url = Url::parse(address)
        .and_then(|origin| origin.join("/admin/overview"))
        .map_err(|err| err.to_string())?;
    assert!(local_workspace(&url.origin()));
    let admin = open_test(parent, root, url, false).await?;
    wait_for(parent, "document.title", "Hosted sign-in fixture".into()).await?;
    wait_for(
        parent,
        "window.__RELAY_HOSTED_DESKTOP__?.nativeAccountSignIn",
        1.into(),
    )
    .await?;
    assert_eq!(
        eval(
            parent,
            "window.__RELAY_HOSTED_DESKTOP__.desktopAuthorization"
        )
        .await?,
        1
    );
    fit_test_pane(parent, admin.id, 1).await?;
    navigate(parent, admin.id, AdminSection::Connections).await?;
    wait_for(parent, "location.pathname", "/admin/connections".into()).await?;
    for _ in 0..50 {
        if on_ui(parent.app_handle(), || {
            ADMIN.with_borrow(|slot| {
                slot.as_ref()
                    .is_some_and(EmbeddedAdmin::can_present_sign_in)
            })
        })
        .await?
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:synthetic-host".into(), None)
        .unwrap();
    let now = unix_time_ms();
    let start = client
        .begin(listener.local_addr().unwrap().port(), now)
        .unwrap();
    let authorization_url = start.authorization_url();
    let id = Uuid::new_v4();
    let open = serde_json::json!({
        "kind": "account-sign-in-open", "method": "siwc", "id": id,
        "url": authorization_url.as_str(), "expiresAt": now + 60_000,
        "bounds": { "x": 300, "y": 80, "width": 600, "height": 700 },
    });
    eval(parent, &format!("chrome.webview.postMessage({open}); true")).await?;
    wait_for(parent, "window.signInReply?.status ?? null", "ready".into()).await?;
    let (hwnd, shown) = provider_pane(parent).await?;
    assert!(shown);

    let hidden = serde_json::json!({ "kind": "account-sign-in-place", "id": id, "bounds": null });
    let visible =
        serde_json::json!({ "kind": "account-sign-in-place", "id": id, "bounds": open["bounds"] });
    for (message, shown) in [(hidden, false), (visible, true)] {
        eval(
            parent,
            &format!("chrome.webview.postMessage({message}); true"),
        )
        .await?;
        for _ in 0..50 {
            if provider_pane(parent).await? == (hwnd, shown) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(provider_pane(parent).await?, (hwnd, shown));
    }
    place(parent, admin.id, 2, None).await?;
    assert_eq!(provider_pane(parent).await?, (hwnd, false));
    fit_test_pane(parent, admin.id, 3).await?;
    assert_eq!(provider_pane(parent).await?, (hwnd, true));

    let query = |name: &str| {
        authorization_url
            .query_pairs()
            .find_map(|(key, value)| (key == name).then_some(value.into_owned()))
            .unwrap()
    };
    let mut callback = Url::parse(&query("redirect_uri")).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", "synthetic")
        .append_pair("state", &query("state"));
    let expected = callback.to_string();
    on_ui(parent.app_handle(), move || {
        with_view(admin.id, |active| {
            let (view, _) = active
                .native_sign_in_pane()
                .ok_or("missing provider pane")?
                .native_view();
            view.load_url(callback.as_str())
                .map_err(|_| "could not navigate fixture pane")
        })
    })
    .await??;
    wait_for(parent, "window.signInReply?.url ?? null", expected.into()).await?;
    assert!(provider_pane(parent).await.is_err());
    assert_eq!(
        eval(parent, "location.pathname").await?,
        "/admin/connections"
    );
    close(parent, admin.id).await.map_err(str::to_owned)
}

async fn provider_pane(parent: &WebviewWindow) -> Result<(isize, bool), String> {
    on_ui(parent.app_handle(), || {
        ADMIN.with_borrow(|slot| {
            let active = slot.as_ref().ok_or("missing admin view")?;
            let (view, bounds) = active
                .native_sign_in_pane()
                .ok_or("missing provider pane")?
                .native_view();
            if let Some(bounds) = bounds {
                assert_eq!(
                    view.bounds().map_err(|_| "could not read fixture bounds")?,
                    bounds
                );
            }
            Ok((view.hwnd().0 as isize, bounds.is_some()))
        })
    })
    .await?
    .map_err(str::to_owned)
}

async fn exercise(
    parent: &WebviewWindow,
    root: &Path,
    first: Url,
    second: Url,
    popup_loaded: Arc<Notify>,
) -> Result<(), String> {
    let original = open_test(parent, root, first.clone(), true).await?;
    wait_for(parent, "document.title", "Hosted fixture".into()).await?;
    assert_eq!(
        eval(parent, "typeof window.__TAURI_INTERNALS__").await?,
        "undefined"
    );
    assert_eq!(eval(parent, "typeof window.ipc").await?, "undefined");
    assert_eq!(
        eval(
            parent,
            "typeof window.__RELAY_HOSTED_DESKTOP__.desktopAuthorization"
        )
        .await?,
        "undefined"
    );
    assert_eq!(
        eval(
            parent,
            "Boolean(document.documentElement.dataset.relayHostedPasskey)"
        )
        .await?,
        false
    );
    assert_eq!(
        eval(parent, "window.__RELAY_HOSTED_DESKTOP__.theme").await?,
        "dark"
    );
    assert_eq!(
        eval(parent, "window.__RELAY_HOSTED_DESKTOP__.sidebarCollapsed").await?,
        false
    );
    assert_eq!(parent.app_handle().webview_windows().len(), 1);
    check_bounds(parent, 0., TITLE_BAR, 1., 1.).await?;
    fit_test_pane(parent, original.id, 1).await?;
    assert!(
        navigate(parent, original.id, AdminSection::Notifications)
            .await
            .is_err()
    );
    navigate(parent, original.id, AdminSection::Profile).await?;
    wait_for(parent, "location.pathname", "/admin/profile".into()).await?;
    parent
        .set_size(tauri::LogicalSize::new(1100., 720.))
        .map_err(|e| e.to_string())?;
    check_bounds(parent, 232., TITLE_BAR, 650., 500.).await?;
    place(parent, original.id, 2, None).await?;
    // A delayed resize must not reveal a pane after the connection screen or Help hid it.
    fit_test_pane(parent, original.id, 1).await?;
    assert!(
        !on_ui(parent.app_handle(), || ADMIN.with_borrow(|slot| slot
            .as_ref()
            .unwrap()
            .bounds
            .is_some()))
        .await?
    );
    fit_test_pane(parent, original.id, 3).await?;
    assert_eq!(
        eval(
            parent,
            "document.cookie='relay_fixture=owner; Path=/; Max-Age=600'; document.cookie"
        )
        .await?,
        "relay_fixture=owner"
    );
    eval(
        parent,
        "window.addEventListener('relay-hosted-appearance', () => window.appearanceChanged = true)",
    )
    .await?;
    set_appearance(
        parent,
        original.id,
        2,
        AdminAppearance {
            theme: Some(super::super::Theme::Light),
            locale: Some("en".into()),
            sidebar_collapsed: Some(true),
        },
    )
    .await
    .map_err(str::to_owned)?;
    set_appearance(parent, original.id, 1, AdminAppearance::default())
        .await
        .map_err(str::to_owned)?;
    wait_for(
        parent,
        "window.appearanceChanged && window.__RELAY_HOSTED_DESKTOP__.theme + ':' + window.__RELAY_HOSTED_DESKTOP__.locale",
        "light:en".into(),
    )
    .await?;
    assert_eq!(
        eval(parent, "window.__RELAY_HOSTED_DESKTOP__.sidebarCollapsed").await?,
        true
    );
    eval(parent, "location.search = '?appearance-fixture=1'").await?;
    wait_for(parent, "location.search", "?appearance-fixture=1".into()).await?;
    wait_for(
        parent,
        "window.__RELAY_HOSTED_DESKTOP__.theme + ':' + window.__RELAY_HOSTED_DESKTOP__.locale",
        "light:en".into(),
    )
    .await?;
    assert_eq!(
        eval(parent, "window.__RELAY_HOSTED_DESKTOP__.sidebarCollapsed").await?,
        true
    );
    assert_eq!(
        eval(parent, "document.cookie").await?,
        "relay_fixture=owner"
    );

    close(parent, original.id).await?;
    assert!(!on_ui(parent.app_handle(), is_open).await?);
    let reopened = open_test(parent, root, first, false).await?;
    assert_ne!(original.id, reopened.id);
    close(parent, original.id).await?;
    assert!(on_ui(parent.app_handle(), is_open).await?);
    wait_for(parent, "document.cookie", "relay_fixture=owner".into()).await?;
    assert_eq!(
        eval(parent, "window.__RELAY_HOSTED_DESKTOP__.theme").await?,
        "dark"
    );
    assert_eq!(
        eval(
            parent,
            "(() => { const tab = window.open('about:blank', '_blank'); if (!tab) return false;
            tab.opener = null; setTimeout(() => tab.location.replace(location.origin + '/authorization'), 25);
            return true; })()"
        )
        .await?,
        true
    );
    tokio::time::timeout(Duration::from_secs(8), popup_loaded.notified())
        .await
        .map_err(|_| "provider sign-in popup did not load")?;
    close(parent, reopened.id).await?;
    let login = second.join("/launch").unwrap();
    let other = open_test(parent, root, login.clone(), true).await?;
    wait_for(parent, "document.title", "Owner sign-in fixture".into()).await?;
    wait_for(parent, "window.requests", 1.into()).await?;
    wait_for(
        parent,
        "document.documentElement.dataset.relayHostedPasskey",
        "true".into(),
    )
    .await?;
    assert_eq!(eval(parent, "document.cookie").await?, "");
    close(parent, other.id).await?;
    let restored = open_test(parent, root, login.clone(), false).await?;
    assert_eq!(eval(parent, "window.requests").await?, 0);
    assert_eq!(
        eval(
            parent,
            "Boolean(document.documentElement.dataset.relayHostedPasskey)"
        )
        .await?,
        false
    );
    close(parent, restored.id).await?;
    let retried = open_test(parent, root, login, true).await?;
    wait_for(parent, "window.requests", 1.into()).await?;
    check_bounds(parent, 0., TITLE_BAR, 1., 1.).await?;
    close(parent, retried.id).await?;
    Ok(())
}

async fn fit_test_pane(parent: &WebviewWindow, id: Uuid, revision: u64) -> Result<(), String> {
    place(
        parent,
        id,
        revision,
        Some(PaneBounds {
            x: 232.,
            y: TITLE_BAR,
            width: 650.,
            height: 500.,
        }),
    )
    .await
    .map_err(str::to_owned)
}

async fn check_bounds(
    parent: &WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), String> {
    let window = parent.as_ref().window();
    on_ui(parent.app_handle(), move || {
        resize(&window);
        let scale = window.scale_factor().map_err(|e| e.to_string())?;
        let actual = ADMIN
            .with_borrow(|slot| slot.as_ref().expect("admin view is open").view.bounds())
            .map_err(|e| e.to_string())?;
        assert_eq!(
            actual.position.to_physical::<i32>(scale),
            LogicalPosition::new(x, y).to_physical::<i32>(scale)
        );
        assert_eq!(
            actual.size.to_physical::<u32>(scale),
            LogicalSize::new(w, h).to_physical::<u32>(scale)
        );
        Ok(())
    })
    .await?
}

async fn open_test(
    parent: &WebviewWindow,
    root: &Path,
    url: Url,
    prompt_passkey: bool,
) -> Result<AdminView, String> {
    open_in_root(
        parent,
        root.to_owned(),
        Uuid::new_v4(),
        url,
        AdminAppearance {
            theme: Some(super::super::Theme::Dark),
            locale: Some("ru".into()),
            sidebar_collapsed: Some(false),
        },
        prompt_passkey,
    )
    .await
    .map_err(str::to_owned)
}

async fn wait_for(
    parent: &WebviewWindow,
    script: &'static str,
    expected: serde_json::Value,
) -> Result<(), String> {
    for _ in 0..175 {
        if eval(parent, script).await? == expected {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("Hosted view did not reach {script}"))
}

async fn eval(parent: &WebviewWindow, script: &str) -> Result<serde_json::Value, String> {
    let script = script.to_owned();
    let (send, recv) = tokio::sync::oneshot::channel();
    let send = Mutex::new(Some(send));
    on_ui(parent.app_handle(), move || {
        ADMIN.with_borrow(|slot| {
            slot.as_ref()
                .ok_or("missing admin view")?
                .view
                .evaluate_script_with_callback(&script, move |value| {
                    if let Some(send) = send.lock().unwrap().take() {
                        let _ = send.send(value);
                    }
                })
                .map_err(|_| "could not read fixture view")
        })
    })
    .await??;
    serde_json::from_str(&recv.await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
