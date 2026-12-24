use super::*;
use zenith_relay_core::providers::access::GrantInfo;

#[tauri::command]
pub async fn local_source_authorization(
    source_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<GrantInfo>> {
    let _mutation = state.setup_guard().await;
    let store = state.store()?;
    Ok(source_connection::grant::authorization(&store, &source_id)?)
}

#[tauri::command]
pub async fn check_local_source_connection(
    source_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<zenith_relay_core::SourceConnectionDiagnostics> {
    let (source, bindings) = {
        let _mutation = state.setup_guard().await;
        let record = state
            .store()?
            .source(source_id.trim())
            .cloned()
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        let source = source_connection::load_for_probe(&state, &record)?;
        (source, record.protocol_bindings)
    };
    Ok(
        zenith_relay_core::check_source_connection(&source, &bindings)
            .await
            .map_err(core_error)?,
    )
}

/// Return the fenced catalog delta; pool actions retain manual lists unless
/// the caller explicitly requests their replacement. Balance refresh is separate.
#[tauri::command]
pub async fn refresh_local_source_data(
    source_id: String,
    replace_manual: Option<bool>,
    state: State<'_, DesktopState>,
) -> CommandResult<crate::local_pool::refresh::sources::SourceCatalogRefresh> {
    crate::local_pool::refresh::sources::request_model_refresh(
        &state,
        &source_id,
        replace_manual.unwrap_or(false),
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn get_local_source_stats(
    source_id: String,
    force: Option<bool>,
    state: State<'_, DesktopState>,
) -> CommandResult<SourceProviderStats> {
    crate::local_pool::refresh::sources::request_stats(&state, &source_id, force.unwrap_or(false))
        .await
        .map_err(Into::into)
}
