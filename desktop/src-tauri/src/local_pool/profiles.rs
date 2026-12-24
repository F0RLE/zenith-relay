pub(crate) mod application_protocol;
pub(in crate::local_pool) mod catalog;
pub(crate) mod claude_desktop;
pub mod codex;
mod journal;
pub(crate) mod opencode;
pub(crate) mod repair;
mod secrets;
pub(crate) mod snapshots;

use super::{
    commands,
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalGatewayKeyRecord,
    state::DesktopState,
};
use std::{future::Future, sync::Arc};
use zenith_relay_core::{GatewayRuntime, protocol::ModelSummary};

pub(in crate::local_pool) use catalog::CodexCatalogRefreshStatus;

const MAX_SNAPSHOT_NAME_CHARS: usize = 80;

pub(super) fn recover_interrupted(paths: &crate::storage_paths::StoragePaths) -> LocalResult<()> {
    codex::recover_interrupted(
        &paths.profile_backup_root(),
        &paths.history_repair_backup_root(),
    )?;
    journal::FileBatch::recover(&paths.claude_desktop_backup_root())?;
    journal::FileBatch::recover(&paths.opencode_backup_root())
}

fn normalize_snapshot_name<'a>(name: &'a str, invalid_message: &str) -> LocalResult<&'a str> {
    let name = name.trim();
    if name.is_empty()
        || name
            .chars()
            .enumerate()
            .any(|(index, character)| index >= MAX_SNAPSHOT_NAME_CHARS || character.is_control())
    {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            invalid_message,
        ));
    }
    Ok(name)
}

pub(in crate::local_pool) fn pool_not_running() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::GatewayUnavailable,
        "The local pool is not running",
    )
}

pub(in crate::local_pool) fn pool_key_unavailable() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Conflict,
        "The local pool request key is unavailable",
    )
}

async fn streaming_pool_models(
    state: &DesktopState,
    runtime: Arc<GatewayRuntime>,
    key: &LocalGatewayKeyRecord,
    secret: &str,
) -> LocalResult<Vec<ModelSummary>> {
    if !key.enabled {
        return Err(pool_key_unavailable());
    }
    let mut models = commands::state::build_streaming_client_state(state)
        .await
        .map_err(|error| LocalPoolError::new(error.code, error.message))?
        .gateway
        .models;
    let key_id = key.id.clone();
    let secret = secret.to_owned();
    commands::run_blocking(move || {
        runtime
            .retain_streaming_profile_models(&key_id, &secret, &mut models)
            .then_some(models)
            .ok_or_else(pool_key_unavailable)
    })
    .await
}

pub(in crate::local_pool) struct ClientCatalogRefreshResults {
    pub claude_desktop: LocalResult<()>,
    pub opencode: LocalResult<()>,
    pub codex: LocalResult<CodexCatalogRefreshStatus>,
}

pub(in crate::local_pool) async fn refresh_active_client_catalogs(
    state: &DesktopState,
) -> ClientCatalogRefreshResults {
    refresh_client_catalogs(
        claude_desktop::refresh_catalog(state),
        opencode::refresh_active_opencode_catalog(state),
        catalog::refresh_active_codex_catalog(state),
    )
    .await
}

async fn refresh_client_catalogs(
    claude_desktop: impl Future<Output = LocalResult<()>>,
    opencode: impl Future<Output = LocalResult<()>>,
    codex: impl Future<Output = LocalResult<CodexCatalogRefreshStatus>>,
) -> ClientCatalogRefreshResults {
    let claude_desktop = claude_desktop.await;
    let opencode = opencode.await;
    let codex = codex.await;
    ClientCatalogRefreshResults {
        claude_desktop,
        opencode,
        codex,
    }
}

#[cfg(test)]
#[path = "profiles/tests/catalog_refresh.rs"]
mod catalog_refresh_tests;

#[cfg(test)]
#[path = "profiles/tests/streaming_pool.rs"]
mod streaming_pool_tests;

#[cfg(test)]
#[test]
fn snapshot_name_is_trimmed_and_limited_by_characters_not_bytes() {
    let name = "\u{1f600}".repeat(80);
    let untrimmed = format!(" {name} ");
    assert_eq!(
        normalize_snapshot_name(&untrimmed, "Invalid").unwrap(),
        name
    );
    for invalid in ["", " \t", "bad\nname", "bad\u{7f}name", &format!("{name}x")] {
        let error = normalize_snapshot_name(invalid, "Invalid").unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidState);
    }
}

pub(super) fn io_error_message(error: String) -> LocalPoolError {
    LocalPoolError::io(error)
}

/// Drop Win32 extended-path prefixes so Codex config and backups stay readable.
pub(super) fn portable_path_value(path_text: &str) -> String {
    if let Some(rest) = path_text.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else {
        path_text
            .strip_prefix("\\\\?\\")
            .unwrap_or(path_text)
            .to_owned()
    }
}
