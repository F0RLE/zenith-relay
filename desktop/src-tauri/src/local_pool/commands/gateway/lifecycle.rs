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

#[tauri::command]
pub async fn start_local_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let start_result = async {
        let _mutation = state.setup_guard().await;
        let runtime = runtime_from_store(&state).await?;
        let gateway = state.store()?.gateway().clone();
        state
            .gateway
            .start_with_scope(runtime, gateway.port, gateway.bind_scope)
            .await?;
        let enable_result = { state.store()?.set_gateway_enabled(true) };
        if let Err(error) = enable_result {
            state.gateway.stop().await;
            return Err(error.into());
        }
        super::super::queue_active_client_catalog_refresh(&state);
        Ok(())
    }
    .await;
    crate::tray::refresh_tray(&app).await;
    start_result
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
    let _mutation = state.setup_guard().await;
    let (enabled, port, scope) = {
        let store = state.store()?;
        (
            store.gateway().enabled,
            store.gateway().port,
            store.gateway().bind_scope,
        )
    };
    if enabled {
        state
            .gateway
            .start_with_scope(runtime_from_store(state).await?, port, scope)
            .await?;
        // Quota workers can finish between runtime construction and listener
        // creation. Reconcile the persisted account snapshots now that a live
        // scheduler exists so startup cannot strand fresh provider credits.
        super::super::sync_running_account_states(state).await?;
        if state.background_session_active() {
            super::super::queue_active_client_catalog_refresh(state);
        }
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
