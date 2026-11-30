use super::assemble::runtime_from_store;
use super::{current_time_ms, runtime_account_enabled, runtime_account_operational_state};
use crate::local_pool::{
    accounts::records::stored_pool_credentials_allow_use,
    error::{ErrorCode, ErrorDiagnostics, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord},
    profiles,
    state::DesktopState,
    store::secret_store,
};
use tauri::{AppHandle, Manager};
use zenith_relay_core::{GatewayRuntime, protocol::AccountOperationalState};

pub(in crate::local_pool) fn refresh_active_codex_catalog_in_background(app: AppHandle) {
    queue_active_client_catalog_refresh(&app.state::<DesktopState>());
}

/// Client catalogs are projections, not part of the durable gateway mutation.
/// Do not keep a save/delete command (or its setup lock) waiting on client
/// process detection, catalog HTTP reads, or profile file updates.
pub(in crate::local_pool) fn queue_active_client_catalog_refresh(state: &DesktopState) {
    // Only the attached desktop session owns client-profile projections.
    // Standalone states (including synthetic runtime tests) must not touch
    // the current user's application profiles.
    if !state.oauth_events.is_attached() {
        return;
    }
    if !state.client_catalog_refresh.request() {
        return;
    }
    let state = state.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            state.client_catalog_refresh.begin_pass();
            let fence = state.begin_client_catalog_refresh();
            let catalog_refresh_result = profiles::refresh_active_client_catalogs(&state).await;
            if let Some(fence) = fence {
                state.record_client_catalog_refresh_results(&fence, &catalog_refresh_result);
            }
            state.oauth_events.emit_state_changed();
            if !state.client_catalog_refresh.finish_pass() {
                break;
            }
        }
    });
}

/// Reconciles account policy and quota snapshots that may have changed while
/// the startup runtime was being constructed. Automatic quota refreshes run
/// independently of Gateway startup, so a refresh can finish before the
/// listener exists and otherwise have no live scheduler to update.
pub(in crate::local_pool) async fn sync_running_account_states(state: &DesktopState) -> Result<()> {
    let Some(runtime) = state.gateway.runtime().await else {
        return Ok(());
    };
    let accounts = {
        let store = state.store()?;
        super::sync_account_scheduling_resources(state, &runtime, &store)?;
        store
            .accounts()
            .iter()
            .filter(|account| {
                store
                    .gateway()
                    .account_route_is_selected(&account.account.id)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let observed_at_ms = current_time_ms();
    for account in accounts {
        sync_runtime_account_state(&runtime, &account, observed_at_ms);
    }
    Ok(())
}

pub(in crate::local_pool) async fn sync_refreshed_account_or_rollback(
    state: &DesktopState,
    previous_account: LocalAccountRecord,
    attempted_account: LocalAccountRecord,
    models_changed: bool,
) -> Result<()> {
    let account_id = attempted_account.account.id.clone();
    let Some(runtime) = state.gateway.runtime().await else {
        return Ok(());
    };
    let account = {
        let store = state.store()?;
        super::sync_account_scheduling_resources(state, &runtime, &store)?;
        if !store.gateway().account_route_is_selected(&account_id) {
            return Ok(());
        }
        store
            .account(&account_id)
            .cloned()
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?
    };
    let observed_at_ms = current_time_ms();
    let operational = runtime_account_operational_state(&account.account, observed_at_ms);
    let previous_health =
        runtime_account_operational_state(&previous_account.account, observed_at_ms).health;
    if (!models_changed || runtime.update_account_models(&account_id, account.effective_models()))
        && publish_runtime_account_state(
            &runtime,
            &account,
            operational,
            observed_at_ms,
            previous_health == operational.health,
        )
    {
        return Ok(());
    }
    restart_or_rollback(state, move || {
        state
            .store()?
            .restore_account_if_current(Some(&previous_account), &attempted_account)
            .map(|_| ())
    })
    .await
}

pub(in crate::local_pool) fn sync_runtime_account_state(
    runtime: &GatewayRuntime,
    account: &LocalAccountRecord,
    observed_at_ms: u64,
) -> bool {
    publish_runtime_account_state(
        runtime,
        account,
        runtime_account_operational_state(&account.account, observed_at_ms),
        observed_at_ms,
        false,
    )
}

fn publish_runtime_account_state(
    runtime: &GatewayRuntime,
    account: &LocalAccountRecord,
    operational: AccountOperationalState,
    observed_at_ms: u64,
    preserve_live_block: bool,
) -> bool {
    if !operational.health.is_eligible() || !account.account.enabled || account.recovery.is_some() {
        runtime.invalidate_account_quota_reference_source(&account.account.id);
    }
    if !runtime.update_account_subscription_plan(
        &account.account.id,
        account.account.subscription.plan_type.as_deref(),
    ) {
        return false;
    }
    let enabled =
        runtime_account_enabled(account, operational) && stored_pool_credentials_allow_use(account);
    let sync_availability = if preserve_live_block {
        GatewayRuntime::sync_account_refresh_availability_with_quota
    } else {
        GatewayRuntime::sync_account_availability_with_quota
    };
    sync_availability(
        runtime,
        &account.account.id,
        enabled,
        operational.health,
        &account.account.quota,
        observed_at_ms,
    )
}

pub(in crate::local_pool) async fn sync_gateway_or_rollback(
    state: &DesktopState,
    old_gateway: GatewaySettings,
) -> Result<()> {
    restart_or_rollback(state, || state.store()?.replace_gateway(old_gateway)).await
}

pub(in crate::local_pool) async fn restart_after_secret_change(
    state: &DesktopState,
    secret_ref: &str,
    old_secret: &str,
) -> Result<()> {
    restart_or_rollback(state, || secret_store::save(secret_ref, old_secret)).await
}

pub(in crate::local_pool) async fn restart_or_rollback(
    state: &DesktopState,
    rollback: impl FnOnce() -> Result<()> + Send,
) -> Result<()> {
    crate::diagnostics::breadcrumb("gateway-runtime", "restart_started", &[]);
    let Some(address) = state.gateway.address().await else {
        crate::diagnostics::breadcrumb("gateway-runtime", "restart_skipped", &[]);
        return Ok(());
    };
    let error = match install_saved_gateway(state, None).await {
        Ok(activation) => {
            queue_active_client_catalog_refresh(state);
            crate::diagnostics::record_operation(
                "gateway-runtime",
                match activation {
                    GatewayActivation::Replaced => "runtime_replaced",
                    GatewayActivation::Started => "restart_completed",
                },
                &[],
            );
            return Ok(());
        }
        Err(error) => error,
    };
    if let Err(restore) = rollback() {
        return Err(fail_closed(
            state,
            format!("{error}; failed to restore previous gateway state: {restore}"),
        )
        .await);
    }
    // Earlier hot edits may already have changed the old runtime. Publish
    // restored permissions before their dispatch fences are released.
    if let Err(restore) = install_saved_gateway(state, Some(address.port())).await {
        return Err(fail_closed(
            state,
            format!("{error}; failed to restore local gateway: {restore}"),
        )
        .await);
    }
    Err(error)
}

enum GatewayActivation {
    Replaced,
    Started,
}

async fn install_saved_gateway(
    state: &DesktopState,
    port_override: Option<u16>,
) -> Result<GatewayActivation> {
    let (port, scope) = {
        let store = state.store()?;
        let settings = store.gateway();
        (port_override.unwrap_or(settings.port), settings.bind_scope)
    };
    let runtime = runtime_from_store(state).await.inspect_err(|error| {
        crate::diagnostics::record_error(
            "gateway-runtime",
            Some("runtime_rebuild_failed"),
            &error.message,
            &[],
        );
    })?;
    if state
        .gateway
        .replace_runtime_with_scope(runtime.clone(), port, scope)
        .await
    {
        return Ok(GatewayActivation::Replaced);
    }
    if let Some(address) = state.gateway.address().await {
        crate::diagnostics::breadcrumb(
            "gateway-runtime",
            "gateway_stop_started",
            &[("port", address.port().to_string())],
        );
    }
    state.gateway.retire_and_stop().await;
    let details = [("port", port.to_string())];
    crate::diagnostics::breadcrumb("gateway-runtime", "gateway_start_started", &details);
    state
        .gateway
        .start_with_scope(runtime, port, scope)
        .await
        .inspect_err(|error| {
            crate::diagnostics::record_error(
                "gateway-runtime",
                Some("gateway_restart_failed"),
                &error.message,
                &details,
            );
        })?;
    crate::diagnostics::breadcrumb("gateway-runtime", "gateway_started", &details);
    Ok(GatewayActivation::Started)
}

pub(in crate::local_pool) async fn fail_closed(
    state: &DesktopState,
    message: String,
) -> LocalPoolError {
    crate::diagnostics::record_error("gateway-runtime", Some("fail_closed"), &message, &[]);
    state.gateway.retire_and_stop().await;
    match state
        .store()
        .and_then(|mut store| store.set_gateway_enabled(false))
    {
        Ok(()) => LocalPoolError::new(ErrorCode::RecoveryRequired, message),
        Err(error) => LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("{message}; failed to disable gateway state: {error}"),
        ),
    }
}

pub(in crate::local_pool) fn core_error(error: zenith_relay_core::Error) -> LocalPoolError {
    let message = error.to_string();
    let code = match &error {
        zenith_relay_core::Error::ManagementHttpUnavailable
        | zenith_relay_core::Error::Upstream(_)
        | zenith_relay_core::Error::UpstreamBodyTooLarge
        | zenith_relay_core::Error::UpstreamStatus(_)
        | zenith_relay_core::Error::InvalidUpstreamResponse(_) => ErrorCode::SourceTestFailed,
        zenith_relay_core::Error::Validation(_) | zenith_relay_core::Error::UnsupportedWireApi => {
            ErrorCode::InvalidState
        }
    };
    let mut local_error = LocalPoolError::new(code, message);
    if let zenith_relay_core::Error::UpstreamStatus(status) = error {
        local_error = local_error.with_diagnostic(ErrorDiagnostics {
            status: Some(status),
            retryable: Some(status == 408 || status == 429 || status >= 500),
            ..Default::default()
        });
    }
    local_error
}
