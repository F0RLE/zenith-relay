use crate::key_storage;
use serde::Serialize;
use std::sync::Mutex;
use tauri::WebviewWindow;
use uuid::Uuid;
use zenith_relay_hosted_device::{
    Destination, DeviceAccess, DeviceKey, DeviceOverview, DevicePage, DeviceUsage, PoolChange,
    PoolReview, UsageFilter, discover_admin, server_origin,
};
use zeroize::Zeroizing;
pub(crate) mod account_move;
pub(crate) mod admin_window;
pub(crate) mod copy;
pub(crate) mod local_ca;

const SLOT: &str = "hosted/desktop-pairing/v1";
const STORAGE: &str = "device_storage_unavailable";
const CHANGED: &str = "device_target_changed";
static CHANGE: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
pub(crate) struct Review {
    destination: Destination,
    invitation: String,
    approval_code: String,
}

fn review(k: &DeviceKey) -> Review {
    Review {
        destination: k.target().clone(),
        invitation: k.target().invitation(),
        approval_code: k.approval_code(),
    }
}

fn load() -> Result<Option<DeviceKey>, &'static str> {
    key_storage::load_named_secret_read_only(SLOT)
        .map_err(|_| STORAGE)?
        .map(|s| DeviceKey::restore(&Zeroizing::new(s)).ok_or(STORAGE))
        .transpose()
}

fn prepare(invitation: &str, address: Option<&str>) -> Result<Review, &'static str> {
    let dest = Destination::parse(invitation)?;
    if let Some(address) = address
        && server_origin(address)? != dest.origin()
    {
        return Err("device_invitation_mismatch");
    }
    let _lock = CHANGE.lock().map_err(|_| STORAGE)?;
    if let Some(k) = load()? {
        return if k.target() == &dest {
            Ok(review(&k))
        } else {
            Err(CHANGED)
        };
    }
    let k = DeviceKey::generate(dest)?;
    key_storage::save_named_secret(SLOT, &k.protected_record()).map_err(|_| STORAGE)?;
    Ok(review(&k))
}

fn expected(invitation: &str) -> Result<DeviceKey, &'static str> {
    load()?
        .filter(|k| k.target().invitation() == invitation)
        .ok_or(CHANGED)
}

fn forget(invitation: &str) -> Result<(), &'static str> {
    let _lock = CHANGE.lock().map_err(|_| STORAGE)?;
    expected(invitation)?;
    key_storage::delete_named_secret_result(SLOT).map_err(|_| STORAGE)
}

fn require_main(window: &WebviewWindow) -> Result<(), &'static str> {
    if !crate::tray::is_main_window_label(window.label()) {
        return Err("device_window_forbidden");
    }
    Ok(())
}

async fn local<T: Send + 'static>(
    window: &WebviewWindow,
    work: impl FnOnce() -> Result<T, &'static str> + Send + 'static,
) -> Result<T, &'static str> {
    require_main(window)?;
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| STORAGE)?
}

#[tauri::command]
pub(crate) async fn get_hosted_device(
    window: WebviewWindow,
) -> Result<Option<Review>, &'static str> {
    local(&window, || Ok(load()?.as_ref().map(review))).await
}

#[tauri::command]
pub(crate) async fn open_hosted_admin(
    window: WebviewWindow,
    address: String,
    id: Uuid,
    appearance: Option<admin_window::AdminAppearance>,
    prompt_passkey: Option<bool>,
) -> Result<admin_window::AdminView, &'static str> {
    require_main(&window)?;
    let url = discover_admin(&address).await?;
    admin_window::open(
        &window,
        id,
        url,
        appearance.unwrap_or_default(),
        prompt_passkey.unwrap_or(false),
    )
    .await
}

#[tauri::command]
pub(crate) async fn place_hosted_admin(
    window: WebviewWindow,
    id: Uuid,
    revision: u64,
    bounds: Option<admin_window::PaneBounds>,
) -> Result<(), &'static str> {
    require_main(&window)?;
    admin_window::place(&window, id, revision, bounds).await
}

#[tauri::command]
pub(crate) async fn set_hosted_admin_appearance(
    window: WebviewWindow,
    id: Uuid,
    revision: u64,
    appearance: admin_window::AdminAppearance,
) -> Result<(), &'static str> {
    require_main(&window)?;
    admin_window::set_appearance(&window, id, revision, appearance).await
}

#[tauri::command]
pub(crate) async fn navigate_hosted_admin(
    window: WebviewWindow,
    id: Uuid,
    section: admin_window::AdminSection,
) -> Result<(), &'static str> {
    require_main(&window)?;
    admin_window::navigate(&window, id, section).await
}

#[tauri::command]
pub(crate) async fn close_hosted_admin(
    window: WebviewWindow,
    id: Uuid,
) -> Result<(), &'static str> {
    require_main(&window)?;
    admin_window::close(&window, id).await
}

#[tauri::command]
pub(crate) async fn prepare_hosted_device(
    window: WebviewWindow,
    invitation: String,
    address: Option<String>,
) -> Result<Review, &'static str> {
    local(&window, move || prepare(&invitation, address.as_deref())).await
}

#[tauri::command]
pub(crate) async fn forget_hosted_device(
    window: WebviewWindow,
    state: tauri::State<'_, crate::local_pool::DesktopState>,
    invitation: String,
) -> Result<(), &'static str> {
    let _copy = copy::COPYING.lock().await;
    let state = state.inner().clone();
    local(&window, move || {
        if !crate::local_pool::hosted_copy::load(&state)?.is_empty() {
            return Err("copy_review_pending");
        }
        forget(&invitation)
    })
    .await
}

#[tauri::command]
pub(crate) async fn read_hosted_connections(
    window: WebviewWindow,
    invitation: String,
    after: Option<String>,
) -> Result<DevicePage, &'static str> {
    let cursor = after
        .as_deref()
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| "invalid_device_cursor")?;
    let key = read_key(&window, &invitation).await?;
    finish_read(
        &window,
        invitation,
        key.connections_with_pool(cursor).await?,
        key,
    )
    .await
}

#[tauri::command]
pub(crate) async fn prepare_hosted_pool_change(
    window: WebviewWindow,
    invitation: String,
    change: PoolChange,
) -> Result<PoolReview, &'static str> {
    let key = read_key(&window, &invitation).await?;
    finish_read(
        &window,
        invitation,
        key.prepare_pool_change(&change).await?,
        key,
    )
    .await
}

async fn read_key(window: &WebviewWindow, invitation: &str) -> Result<DeviceKey, &'static str> {
    let target = invitation.to_owned();
    local(window, move || expected(&target)).await
}

async fn finish_read<T>(
    window: &WebviewWindow,
    invitation: String,
    reply: T,
    key: DeviceKey,
) -> Result<T, &'static str> {
    let same = local(window, move || {
        Ok(expected(&invitation)?.verifier() == key.verifier())
    })
    .await?;
    if same { Ok(reply) } else { Err(CHANGED) }
}

#[tauri::command]
pub(crate) async fn read_hosted_access(
    window: WebviewWindow,
    invitation: String,
) -> Result<Option<DeviceAccess>, &'static str> {
    let key = read_key(&window, &invitation).await?;
    let reply = match key.access().await {
        Ok(v) => Some(v),
        Err("device_endpoint_unavailable") => None, // older server; verify via Connections
        Err(e) => return Err(e),
    };
    finish_read(&window, invitation, reply, key).await
}

#[tauri::command]
pub(crate) async fn read_hosted_overview(
    window: WebviewWindow,
    invitation: String,
    hours: i32,
) -> Result<DeviceOverview, &'static str> {
    let key = read_key(&window, &invitation).await?;
    finish_read(&window, invitation, key.overview(hours).await?, key).await
}

#[tauri::command]
pub(crate) async fn read_hosted_usage(
    window: WebviewWindow,
    invitation: String,
    filter: UsageFilter,
) -> Result<DeviceUsage, &'static str> {
    let key = read_key(&window, &invitation).await?;
    finish_read(&window, invitation, key.usage(&filter).await?, key).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[test]
    fn admin_address_allows_only_origins() {
        assert_eq!(
            server_origin("HTTPS://Relay.Example:443/"),
            Ok("https://relay.example".into())
        );
        for allowed in [
            "http://localhost:14742",
            "http://127.0.0.1:14742",
            "http://[::1]:14742",
        ] {
            assert_eq!(server_origin(allowed).as_deref(), Ok(allowed));
        }
        for invalid in [
            "relay.example",
            "http://relay.example",
            "http://localhost.relay.example",
            "https://user:secret@relay.example",
            "https://@relay.example",
            "https://relay.example/../",
            "https://relay.example?tab=api",
            "https://relay.example/#relay-device=test",
            "https://relay.example\\other",
            "file:///admin/connections",
        ] {
            assert_eq!(server_origin(invalid), Err("invalid_hosted_address"));
        }
    }

    async fn discover_fixture(
        status: &str,
        headers: &str,
        body: &str,
    ) -> (Result<url::Url, &'static str>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let reply = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        );
        let fixture = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /api/hosted/v1/public/config HTTP/1.1\r\n");
            loop {
                line.clear();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let name = line.split_once(':').unwrap().0.to_ascii_lowercase();
                assert!(!matches!(name.as_str(), "authorization" | "cookie"));
            }
            stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });
        let result = discover_admin(&address).await;
        fixture.await.unwrap();
        (result, address)
    }

    #[tokio::test]
    async fn admin_discovery_requires_hosted_json_without_credentials_or_redirects() {
        let config = r#"{"data":{"display_name":"Fixture","login_methods":[],"registration_open":false},
            "meta":{"api_version":"1","request_id":"00000000-0000-4000-8000-000000000001"}}"#;
        let json = "Content-Type: application/json\r\n";
        let (result, address) = discover_fixture("200 OK", json, config).await;
        assert_eq!(
            result.unwrap().as_str(),
            format!("{address}/admin/overview")
        );
        let (wrong_api, _) =
            discover_fixture("200 OK", json, &config.replace(r#""1""#, r#""2""#)).await;
        assert_eq!(wrong_api, Err("hosted_config_unrecognized"));
        let (html, _) =
            discover_fixture("200 OK", "Content-Type: text/html\r\n", "<p>Not Hosted</p>").await;
        assert_eq!(html, Err("hosted_config_unrecognized"));
        let (redirect, _) = discover_fixture("302 Found", "Location: /elsewhere\r\n", "").await;
        assert_eq!(redirect, Err("hosted_config_unrecognized"));
        let (unavailable, _) = discover_fixture("503 Service Unavailable", "", "").await;
        assert_eq!(unavailable, Err("device_server_unavailable"));
    }

    #[test]
    fn pairing_survives_reload_but_never_overwrites_another_target() {
        let url = |port| {
            format!(
                "http://localhost:{port}/admin/connections#relay-device=00000000-0000-4000-8000-000000000001.00000000-0000-4000-8000-000000000002"
            )
        };
        let a = url(1443);
        let b = url(1444);
        assert_eq!(
            prepare(&a, Some("http://localhost:1444")).err(),
            Some("device_invitation_mismatch")
        );
        assert!(load().unwrap().is_none());
        let first = prepare(&a, Some("http://localhost:1443/")).unwrap();
        assert_eq!(
            prepare(&a, None).unwrap().approval_code,
            first.approval_code
        );
        assert_eq!(prepare(&b, None).err(), Some(CHANGED));
        assert_eq!(forget(&b).err(), Some(CHANGED));
        let dto = serde_json::to_string(&first).unwrap();
        let stored = load().unwrap().unwrap().protected_record();
        assert!(!dto.contains(stored.split_once('\n').unwrap().1));
        assert_eq!(expected(&a).unwrap().approval_code(), first.approval_code);
        forget(&a).unwrap();
        assert!(load().unwrap().is_none());
    }
}
