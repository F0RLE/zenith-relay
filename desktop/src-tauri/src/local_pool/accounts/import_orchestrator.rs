use super::quota_refresh::ConfirmAccountImportResponse;
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::import_session::ImportSessionStore;
use crate::local_pool::error::CommandError;
use crate::local_pool::state::DesktopState;
use std::path::PathBuf;
use std::time::Instant;
use tauri::{AppHandle, State};
use zenith_relay_core::accounts::ImportAuthMode;

mod account_import;
mod account_lookup;
mod bundle_notes;
mod bundle_routes;
mod confirmation;
mod credential_material;
mod documents;
mod errors;
mod identity;
mod persistence;
mod prepared_items;
mod preview;
mod sources;

use account_import::{
    AccountImportOptions, account_import_proxy, import_account_item, import_proxy,
};
pub(super) use confirmation::confirm_local_account_import_inner;
#[cfg(test)]
pub(super) use credential_material::lookup_import_account_id;
pub(in crate::local_pool::accounts) use credential_material::{
    ImportedCredentialMaterial, build_import_credential_material,
};
#[cfg(test)]
pub(crate) use documents::read_import_documents;
pub(in crate::local_pool::accounts) use errors::{
    ImportItemError, ItemResult, credential_item_error, import_item_command_error,
    import_session_error, model_item_error, proxy_item_error,
};
#[cfg(test)]
pub(super) use identity::account_id_from_check_response;
#[cfg(test)]
pub(super) use identity::normalized_profile_account_id;
pub(super) use identity::{masked_account_identity, provider_identity_key, timestamp_from_ms};
pub(in crate::local_pool::accounts) use persistence::persist_imported_account;
use prepared_items::PreparedImportItem;
use preview::{ImportPreviewSource, preview_account_import};

pub(super) use sources::{SourceImportBatch, import_source_item};

type CommandResult<T> = std::result::Result<T, CommandError>;

fn record_import_command_result<T>(
    stage: &str,
    started: Instant,
    command_result: CommandResult<T>,
) -> CommandResult<T> {
    match command_result {
        Ok(success_value) => {
            crate::diagnostics::record_operation(
                "account-import",
                stage,
                &[("duration_ms", started.elapsed().as_millis().to_string())],
            );
            Ok(success_value)
        }
        Err(error) => {
            crate::diagnostics::record_error(
                "account-import",
                Some(&format!("{:?}", error.code)),
                &error.message,
                &[("duration_ms", started.elapsed().as_millis().to_string())],
            );
            Err(error)
        }
    }
}

mod types;
pub(super) use types::{
    ACCOUNT_IMPORT_PROGRESS_EVENT, AccountImportProgressEvent, DEFAULT_OPENAI_SOURCE_URL,
    ImportRowContext, MAX_ACCOUNT_PROFILE_RESPONSE_BYTES,
};
pub use types::{
    ConfirmAccountImportInput, ImportItemStatus, ImportSessionResponse, PreviewAccountImportInput,
};

#[tauri::command]
pub async fn preview_local_account_import_text(
    input: PreviewAccountImportInput,
    state: State<'_, DesktopState>,
) -> CommandResult<ImportSessionResponse> {
    let started = Instant::now();
    crate::diagnostics::breadcrumb("account-import", "preview_text", &[]);
    let import_result = Box::pin(preview_account_import(
        &state,
        ImportPreviewSource::Text(input.content),
        input.probe_quota,
    ))
    .await;
    record_import_command_result("preview_text_completed", started, import_result)
}

#[tauri::command]
pub async fn preview_local_account_import_files(
    paths: Option<Vec<PathBuf>>,
    file_password: Option<String>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<AccountFileReview>> {
    let started = Instant::now();
    crate::diagnostics::breadcrumb("account-import", "preview_files", &[]);
    let preview_result = async {
        let paths = match paths {
            Some(paths) => paths,
            None => {
                let selected = crate::local_pool::commands::run_blocking(move || {
                    documents::pick_account_import_paths(&app)
                })
                .await?;
                let Some(paths) = selected else {
                    return Ok(None);
                };
                paths
            }
        };
        if file_password.is_none()
            && let [path] = paths.as_slice()
            && documents::encrypted_path(path)
        {
            return Ok(Some(AccountFileReview::Password {
                password_file: path.clone(),
            }));
        }
        let documents = crate::local_pool::commands::run_blocking(move || {
            documents::read_with_password(paths, file_password)
        })
        .await?;
        Box::pin(preview_account_import(
            &state,
            ImportPreviewSource::Documents(documents),
            false,
        ))
        .await
        .map(|session| Some(AccountFileReview::Session(Box::new(session))))
    }
    .await;
    record_import_command_result("preview_files_completed", started, preview_result)
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum AccountFileReview {
    Password {
        #[serde(rename = "passwordFile")]
        password_file: PathBuf,
    },
    Session(Box<ImportSessionResponse>),
}

#[tauri::command]
pub async fn cancel_local_account_import(
    session_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    crate::diagnostics::breadcrumb(
        "account-import",
        "cancel",
        &[("session", crate::diagnostics::hash_identifier(&session_id))],
    );
    ImportSessionStore::new(state.transient_root(), NativeSecretBackend)
        .cancel(&session_id)
        .map_err(import_session_error)?;
    Ok(())
}

#[tauri::command]
#[inline(never)]
pub async fn confirm_local_account_import(
    input: ConfirmAccountImportInput,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<ConfirmAccountImportResponse> {
    // Keep the command future itself small.  On Windows the optimized Tauri
    // dispatcher polls command futures on a bounded stack; embedding the
    // complete import/serialization workflow here can overflow that stack
    // before the first breadcrumb is written.  Boxing the implementation
    // makes the expensive state machine heap-backed while preserving the
    // typed IPC contract.
    Box::pin(confirm_local_account_import_impl(input, app, state)).await
}

#[inline(never)]
async fn confirm_local_account_import_impl(
    input: ConfirmAccountImportInput,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<ConfirmAccountImportResponse> {
    let session_hash = crate::diagnostics::hash_identifier(&input.session_id);
    let selected_count = input.selected_item_ids.len();
    let add_to_pool = input.add_to_pool;
    crate::diagnostics::breadcrumb(
        "account-import",
        "confirm_payload_validated",
        &[
            ("session", session_hash.clone()),
            ("selected_count", selected_count.to_string()),
            ("add_to_pool", add_to_pool.to_string()),
        ],
    );
    let _mutation = state.setup_guard().await;
    let started = Instant::now();
    crate::diagnostics::breadcrumb(
        "account-import",
        "confirm_lock_acquired",
        &[("session", session_hash.clone())],
    );
    crate::diagnostics::breadcrumb(
        "account-import",
        "confirm_started",
        &[
            ("session", session_hash.clone()),
            ("selected_count", selected_count.to_string()),
            ("add_to_pool", add_to_pool.to_string()),
        ],
    );
    let import_response = match confirm_local_account_import_inner(input, &state, Some(&app)).await
    {
        Ok(import_response) => import_response,
        Err(error) => {
            crate::diagnostics::record_error(
                "account-import",
                Some(&format!("{:?}", error.code)),
                &error.message,
                &[
                    ("session", session_hash),
                    ("selected_count", selected_count.to_string()),
                    ("add_to_pool", add_to_pool.to_string()),
                    ("duration_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            return Err(error);
        }
    };
    let model_refresh_account_ids = if add_to_pool {
        import_response
            .results
            .iter()
            .filter_map(|import_item_result| {
                import_item_result
                    .account
                    .as_ref()
                    .filter(|account| account.account.in_pool)
                    .map(|account| account.account.id.clone())
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let succeeded = import_response
        .results
        .iter()
        .filter(|import_item_result| import_item_result.status == ImportItemStatus::Succeeded)
        .count();
    let failed = import_response.results.len().saturating_sub(succeeded);
    crate::diagnostics::record_operation(
        "account-import",
        "confirm_completed",
        &[
            ("session", session_hash),
            ("selected_count", selected_count.to_string()),
            ("succeeded", succeeded.to_string()),
            ("failed", failed.to_string()),
            ("add_to_pool", add_to_pool.to_string()),
            ("duration_ms", started.elapsed().as_millis().to_string()),
        ],
    );
    drop(_mutation);
    crate::local_pool::background::refresh_account_models_in_background(
        app,
        model_refresh_account_ids,
    );
    Ok(import_response)
}
