use super::super::{
    fence_runtime_candidates, restart_after_secret_change, runtime_from_store,
    sync_gateway_or_rollback,
};
use crate::local_pool::{
    error::{CommandError, ErrorCode, LocalPoolError},
    state::DesktopState,
    store::{
        gateway_keys::{LoadedGatewayKey, ManagedGatewayKey, new_local_gateway_api_key},
        secret_store,
    },
};
use tauri::{AppHandle, State};
use zenith_relay_core::protocol::GatewayIssue;

#[tauri::command]
pub async fn start_local_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let start_result = start_gateway(&state, StartMode::Manual).await;
    crate::tray::refresh_tray(&app).await;
    start_result.map_err(Into::into)
}

#[tauri::command]
pub async fn stop_local_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let stop_result = async {
        let _mutation = state.setup_guard().await;
        state.store()?.set_gateway_enabled(false)?;
        state.gateway.stop().await;
        Ok(())
    }
    .await;
    crate::tray::refresh_tray(&app).await;
    stop_result
}

#[tauri::command]
pub async fn restart_local_gateway(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    if state.gateway.address().await.is_none() {
        return Err(gateway_not_running().into());
    }
    let gateway = state.store()?.gateway().clone();
    sync_gateway_or_rollback(&state, gateway).await?;
    Ok(())
}

#[tauri::command]
pub async fn update_local_gateway_port(
    port: u16,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let old_gateway = state.store()?.gateway().clone();
    if old_gateway.port == port {
        return Ok(());
    }
    let mut gateway = old_gateway.clone();
    gateway.port = port;
    state.store()?.replace_gateway(gateway)?;
    sync_gateway_or_rollback(&state, old_gateway).await?;
    Ok(())
}

#[tauri::command]
pub async fn reveal_local_gateway_api_key(
    network: Option<bool>,
    state: State<'_, DesktopState>,
) -> Result<String, CommandError> {
    let _mutation = state.setup_guard().await;
    Ok(requested_gateway_key(network).ensure(&state)?.secret)
}

#[tauri::command]
pub async fn rotate_local_gateway_api_key(
    network: Option<bool>,
    state: State<'_, DesktopState>,
) -> Result<String, CommandError> {
    let _mutation = state.setup_guard().await;
    rotate_gateway_api_key(&state, requested_gateway_key(network))
        .await
        .map_err(Into::into)
}

fn requested_gateway_key(network: Option<bool>) -> ManagedGatewayKey {
    if network.unwrap_or(false) {
        ManagedGatewayKey::Lan
    } else {
        ManagedGatewayKey::Pool
    }
}

async fn rotate_gateway_api_key(
    state: &DesktopState,
    kind: ManagedGatewayKey,
) -> crate::local_pool::error::Result<String> {
    let LoadedGatewayKey {
        record,
        secret: old_secret,
    } = kind.ensure(state)?;
    let new_secret = new_local_gateway_api_key();
    // The principal changes before the replacement listener starts. Do not
    // let requests authenticated with the old secret dispatch in that gap.
    let (account_ids, source_ids) = {
        let store = state.store()?;
        (
            store
                .accounts()
                .iter()
                .map(|account| account.account.id.clone())
                .collect::<Vec<_>>(),
            store
                .sources()
                .iter()
                .map(|source| source.id.clone())
                .collect::<Vec<_>>(),
        )
    };
    let runtime = state.gateway.runtime().await;
    let _dispatch_fences = fence_runtime_candidates(runtime.as_deref(), &account_ids, &source_ids);
    secret_store::save(&record.secret_ref, &new_secret)?;
    restart_after_secret_change(state, &record.secret_ref, &old_secret).await?;
    Ok(new_secret)
}

pub async fn start_if_enabled(state: &DesktopState) -> Result<(), LocalPoolError> {
    start_gateway(state, StartMode::Automatic).await
}

enum StartMode {
    Automatic,
    Manual,
}

async fn start_gateway(state: &DesktopState, mode: StartMode) -> Result<(), LocalPoolError> {
    let _mutation = state.setup_guard().await;
    let settings = state.store().map(|store| store.gateway().clone());
    let gateway = match settings {
        Ok(gateway) => gateway,
        Err(error) => {
            state.gateway.begin_start().await;
            state
                .gateway
                .finish_start(Some(GatewayIssue::Settings))
                .await;
            return Err(error);
        }
    };
    if matches!(mode, StartMode::Automatic) && !gateway.enabled {
        state.gateway.finish_start(None).await;
        return Ok(());
    }
    state.gateway.begin_start().await;
    let runtime = match runtime_from_store(state).await {
        Ok(runtime) => runtime,
        Err(error) => {
            let reason = match error.code {
                ErrorCode::SecretStoreUnavailable => GatewayIssue::Credentials,
                _ => GatewayIssue::Prepare,
            };
            state.gateway.finish_start(Some(reason)).await;
            return Err(error);
        }
    };
    state
        .gateway
        .start_with_scope(runtime, gateway.port, gateway.bind_scope)
        .await?;
    if matches!(mode, StartMode::Manual) {
        let saved = state
            .store()
            .and_then(|mut store| store.set_gateway_enabled(true));
        if let Err(error) = saved {
            state.gateway.stop_after_settings_failure().await;
            return Err(error);
        }
    }
    // Quota workers can finish between construction and bind. A failure here
    // leaves the listener live, unlike a preparation or bind failure.
    let sync = super::super::sync_running_account_states(state).await;
    state
        .gateway
        .finish_start(sync.is_err().then_some(GatewayIssue::AccountSync))
        .await;
    sync?;
    if matches!(mode, StartMode::Manual) || state.background_session_active() {
        super::super::queue_active_client_catalog_refresh(state);
    }
    Ok(())
}

pub(super) fn gateway_not_running() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::GatewayUnavailable,
        "local gateway is not running",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenith_relay_core::protocol::GatewayLifecycle;

    #[tokio::test]
    async fn occupied_port_reports_failure_and_manual_retry_recovers_without_changing_port() {
        use crate::local_pool::commands::state::build_local_runtime_state;

        let root = crate::files::test_temp_root("startup-port");
        let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = occupied.local_addr().unwrap().port();
        {
            let state = DesktopState::open(root.clone()).unwrap();
            let mut store = state.store().unwrap();
            let mut settings = store.gateway().clone();
            settings.port = port;
            settings.enabled = true;
            store.replace_gateway(settings).unwrap();
        }
        let state = DesktopState::open(root.clone()).unwrap();
        let before = build_local_runtime_state(&state).await.unwrap();
        assert_eq!(before.gateway.lifecycle, Some(GatewayLifecycle::Starting));
        assert!(!before.gateway.running);
        let error = start_if_enabled(&state).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::GatewayUnavailable);
        let failed = build_local_runtime_state(&state).await.unwrap();
        assert!(!failed.gateway.running);
        assert_eq!(
            serde_json::to_value(failed.gateway.lifecycle).unwrap(),
            serde_json::json!({"state":"failed","reason":"portInUse"})
        );
        assert!(state.store().unwrap().gateway().enabled);
        drop(occupied);
        start_gateway(&state, StartMode::Manual).await.unwrap();
        let live = build_local_runtime_state(&state).await.unwrap();
        assert!(live.gateway.running);
        assert_eq!(live.gateway.lifecycle, Some(GatewayLifecycle::Running));
        assert_eq!(state.gateway.address().await.unwrap().port(), port);
        assert!(
            !live
                .warnings
                .iter()
                .any(|w| w == "gateway_configured_but_not_running")
        );
        state.gateway.stop().await;
        for key in state.store().unwrap().keys() {
            secret_store::delete(&key.secret_ref).unwrap();
        }
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn startup_waits_for_settings_transaction_before_reading_enabled_state() {
        let root = crate::files::test_temp_root("startup-lock");
        let state = DesktopState::open(root.clone()).unwrap();
        state.store().unwrap().set_gateway_enabled(false).unwrap();
        let mutation = state.setup_guard().await;
        let mut startup = Box::pin(start_if_enabled(&state));
        let completed_while_locked =
            tokio::time::timeout(std::time::Duration::from_millis(30), &mut startup)
                .await
                .is_ok();
        drop(mutation);
        if !completed_while_locked {
            startup.as_mut().await.unwrap();
        }
        drop(startup);
        assert!(state.gateway.address().await.is_none());
        assert_eq!(
            state.gateway.snapshot().await.lifecycle,
            GatewayLifecycle::Stopped
        );
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            !completed_while_locked,
            "startup bypassed the settings transaction"
        );
    }

    #[tokio::test]
    async fn rotating_the_local_gateway_key_revokes_the_old_secret_on_the_same_listener() {
        use crate::launcher::settings::Application;
        use reqwest::StatusCode;

        let root = crate::files::test_temp_root("key-rotation");
        let state = DesktopState::open(root.clone()).unwrap();
        let runtime = runtime_from_store(&state).await.unwrap();
        let address = state.gateway.start(runtime, 0).await.unwrap();
        let mut settings = state.store().unwrap().gateway().clone();
        settings.port = address.port();
        state.store().unwrap().replace_gateway(settings).unwrap();
        let key = ManagedGatewayKey::Pool.ensure(&state).unwrap();
        let app = ManagedGatewayKey::Application(Application::Chatgpt)
            .ensure(&state)
            .unwrap();
        let client = reqwest::Client::new();
        let url = format!("http://{address}/v1/models");
        let request = |secret: &str| client.get(&url).bearer_auth(secret);
        let before = request(&key.secret).send().await.unwrap();
        assert_eq!(before.status(), StatusCode::OK);
        before.bytes().await.unwrap();

        let new_secret = rotate_gateway_api_key(&state, ManagedGatewayKey::Pool)
            .await
            .unwrap();

        assert_eq!(state.gateway.address().await, Some(address));
        assert_ne!(new_secret, key.secret);
        assert_eq!(
            secret_store::load(&key.record.secret_ref)
                .unwrap()
                .as_deref(),
            Some(new_secret.as_str())
        );
        for (secret, status) in [
            (&key.secret, StatusCode::UNAUTHORIZED),
            (&new_secret, StatusCode::OK),
            (&app.secret, StatusCode::OK),
        ] {
            let response = request(secret).send().await.unwrap();
            assert_eq!(response.status(), status);
            response.bytes().await.unwrap();
        }

        drop(client);
        state.gateway.stop().await;
        for key in state.store().unwrap().keys() {
            secret_store::delete(&key.secret_ref).unwrap();
        }
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rotating_network_key_preserves_local_application_key() {
        let root = crate::files::test_temp_root("network-key");
        let state = DesktopState::open(root.clone()).unwrap();
        let pool = ManagedGatewayKey::Pool.ensure(&state).unwrap();
        let network = ManagedGatewayKey::Lan.ensure(&state).unwrap();
        let new_secret = rotate_gateway_api_key(&state, ManagedGatewayKey::Lan)
            .await
            .unwrap();
        assert_ne!(network.secret, new_secret);
        assert_eq!(
            secret_store::load(&network.record.secret_ref).unwrap(),
            Some(new_secret)
        );
        assert_eq!(
            secret_store::load(&pool.record.secret_ref).unwrap(),
            Some(pool.secret)
        );
        secret_store::delete(&pool.record.secret_ref).unwrap();
        secret_store::delete(&network.record.secret_ref).unwrap();
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}
