use super::*;

mod support;
use support::activate_account_profile;

#[tauri::command]
pub async fn stop_managed_codex_profile(
    state: State<'_, DesktopState>,
) -> Result<bool, CommandError> {
    let _mutation = state.setup_guard().await;
    stop_codex_and_sync_account(&state).await
}

#[tauri::command]
pub async fn launch_managed_codex_profile(
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    // Catalog overrides are loaded by Codex on startup. Finish deferred
    // updates before launching; do not rescan or rewrite conversation history.
    process::launch_after_catalog_refresh(
        !is_codex_running().map_err(LocalPoolError::io)?
            && state.catalog_refresh_warning().is_some(),
        catalog::refresh_active_codex_catalog(&state),
        |catalog_refresh_result| {
            super::super::record_catalog_refresh_result(&state, catalog_refresh_result)
        },
        || launch_codex_with_profile(&state),
    )
    .await
}

#[tauri::command]
pub async fn launch_codex_account(
    account_id: String,
    state: State<'_, DesktopState>,
) -> Result<ProfileActivation, CommandError> {
    let _mutation = state.setup_guard().await;
    activate_account_profile(&account_id, &state).await
}

#[tauri::command]
pub async fn launch_codex_source(
    source_id: String,
    state: State<'_, DesktopState>,
) -> Result<ProfileActivation, CommandError> {
    let _mutation = state.setup_guard().await;
    let source_record = state
        .store()?
        .source(&source_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
    if source_record.expiring_grant() {
        return Err(LocalPoolError::invalid_state("use the pool for device grants").into());
    }
    let catalog_input =
        DirectCodexCatalog::from_source(&source_record, &state.model_metadata_catalog())?;
    let api_key = load_direct_source_api_key(
        &source_record.base_url,
        &source_record.secret_ref,
        secret_store::load,
        load_api_key_for_launch,
        secret_store::save,
    )?;
    let profile_dir = default_codex_home();
    let catalog = catalog_input.prepare(&state, &profile_dir, CodexCatalogPurpose::Attach)?;
    let stopped = stop_codex_and_sync_account(&state).await?;
    let attach_result = attach_codex_gateway_with_history(
        &state,
        &profile_dir,
        &source_record.id,
        &source_record.base_url,
        &api_key,
        codex::GatewayAttachOptions {
            catalog,
            bound_oauth: None,
            current_login: None,
            supports_websockets: true,
        },
    )
    .map(|binding| ProfileActivation { binding });
    let activation_result = restart_codex_after_failed_change(stopped, attach_result, || {
        launch_codex_with_profile(&state)
    });
    if activation_result.is_ok() {
        state.record_catalog_refresh_result(None);
    }
    activation_result
}

#[tauri::command]
pub async fn list_codex_profile_snapshots(
    state: State<'_, DesktopState>,
) -> Result<snapshots::ProfileSnapshotList, CommandError> {
    let backup_root = state.profile_backup_root();
    super::super::run_blocking(move || snapshots::list(&backup_root))
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn create_codex_profile_snapshot(
    name: String,
    state: State<'_, DesktopState>,
) -> Result<snapshots::ProfileSnapshotSummary, CommandError> {
    let _mutation = state.setup_guard().await;
    codex::validate_snapshot_capture_mode(&default_codex_home())?;
    let stopped = stop_codex_and_sync_account(&state).await?;
    let snapshot_create_result =
        snapshots::create(&default_codex_home(), &state.profile_backup_root(), &name)
            .map_err(Into::into);
    restart_codex_after_restore(stopped, snapshot_create_result, || {
        launch_codex_with_profile(&state)
    })
}

#[tauri::command]
pub async fn restore_full_codex_profile_snapshot(
    snapshot_id: String,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let stopped = stop_codex_and_sync_account(&state).await?;
    let snapshot_restore_result = snapshots::restore_full(
        &default_codex_home(),
        &state.profile_backup_root(),
        &snapshot_id,
        (&state.transient_root(), &state.history_repair_backup_root()),
    )
    .map_err(Into::into);
    restart_codex_after_restore(stopped, snapshot_restore_result, || {
        launch_codex_with_profile(&state)
    })
}

#[tauri::command]
pub async fn delete_codex_profile_snapshot(
    snapshot_id: String,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    snapshots::delete(&state.profile_backup_root(), &snapshot_id).map_err(Into::into)
}

pub(crate) async fn restore_managed_profiles_before_reset(
    state: &DesktopState,
) -> Result<(), CommandError> {
    let profile_dir = default_codex_home();
    let backup_root = state.profile_backup_root();
    let bindings = codex::profile_bindings(&profile_dir, &backup_root)?;
    if bindings.is_empty() {
        return Ok(());
    }

    let stopped = stop_codex_for_profile_change()?;
    let restore_all_result: Result<(), CommandError> = async {
        let mut account_ids = bindings
            .iter()
            .filter(|binding| binding.credential_kind == codex::ProfileCredentialKind::OAuthAccount)
            .map(|binding| binding.credential_id.clone())
            .collect::<Vec<_>>();
        account_ids.sort();
        account_ids.dedup();
        for account_id in account_ids {
            if state.store()?.account(&account_id).is_some() {
                sync_managed_account_profile(state, &account_id).await?;
            }
        }

        let bindings = codex::profile_bindings(&profile_dir, &backup_root)?;
        if bindings.iter().any(|binding| !binding.active) {
            return Err(LocalPoolError::new(
                ErrorCode::ProfileRestoreBlocked,
                "ChatGPT profile changed after the automatic backup; local data was not reset",
            )
            .into());
        }
        for binding in bindings {
            let profile = Path::new(&binding.profile_dir);
            codex::restore(profile_switch(
                state,
                profile,
                &backup_root,
                TargetProvider::Openai,
            ))?;
        }
        Ok(())
    }
    .await;
    restart_codex_after_restore(stopped, restore_all_result, || {
        launch_codex_with_profile(state)
    })
}
