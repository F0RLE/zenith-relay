use super::account_lookup::ImportAccountInventory;
use super::{
    ImportSessionResponse, PreparedImportItem, SourceImportBatch, account_import_proxy,
    build_import_credential_material, import_item_command_error, import_proxy,
    import_session_error, masked_account_identity, provider_identity_key, timestamp_from_ms,
};
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::credentials::CredentialStore;
use crate::local_pool::accounts::import_session::{ImportSession, ImportSessionStore};
use crate::local_pool::accounts::proxy::ensure_account_proxy;
use crate::local_pool::accounts::quota_refresh::QUOTA_COMMAND_TIMEOUT_OVERHEAD;
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError};
use crate::local_pool::runtime::current_time_ms;
use crate::local_pool::state::DesktopState;
use std::collections::HashSet;
use std::time::Duration;
use zenith_relay_core::accounts::{
    ImportAuthMode, ImportIssue, ImportIssueCode, ImportPreviewStatus, ImportQuotaStatus,
};
use zenith_relay_core::error_codes;
use zenith_relay_core::providers::chatgpt::{
    CodexQuotaClient, connector::import::should_probe_quota,
};

mod prepare;
use prepare::prepare_import_preview;

type CommandResult<T> = std::result::Result<T, CommandError>;

async fn prepare_import_session(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    sessions: &ImportSessionStore<NativeSecretBackend>,
    mut session: ImportSession,
    probe_quota: bool,
) -> CommandResult<ImportSession> {
    let content = prepare_import_preview(state, credentials, &mut session, probe_quota).await?;
    sessions
        .prepare(session, content.as_deref())
        .map_err(import_session_error)
}

pub(super) enum ImportPreviewSource {
    Text(String),
    Documents(Vec<String>),
}

pub(super) async fn preview_account_import(
    state: &DesktopState,
    source: ImportPreviewSource,
    probe_quota: bool,
) -> CommandResult<ImportSessionResponse> {
    let _mutation = state.setup_guard().await;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = match source {
        ImportPreviewSource::Text(content) => sessions.start(&content, None),
        ImportPreviewSource::Documents(documents) => sessions.start_documents(&documents),
    }
    .map_err(import_session_error)?;
    let session_id = session.session_id.clone();
    let probe_quota = should_probe_quota(probe_quota, session.preview.rows.len());
    let prepared =
        prepare_import_session(state, &credentials, &sessions, session, probe_quota).await;
    if prepared.is_err() {
        let _ = sessions.cancel(&session_id);
    }
    prepared.map(Into::into)
}

#[cfg(test)]
mod tests;
