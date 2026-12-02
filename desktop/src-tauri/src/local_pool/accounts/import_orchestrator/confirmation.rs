use super::bundle_notes::{BundleNoteTargets, restore_bundle_notes};
use super::bundle_routes::BundleRoutePlan;
use super::{
    ACCOUNT_IMPORT_PROGRESS_EVENT, AccountImportOptions, AccountImportProgressEvent,
    ConfirmAccountImportInput, ImportItemError, ImportItemStatus, ImportRowContext,
    existing_identity_keys, import_account_item, import_session_error, import_source_item,
    normalize_models, normalize_selected_item_ids,
};
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::credentials::CredentialStore;
use crate::local_pool::accounts::import_session::ImportSessionStore;
use crate::local_pool::accounts::quota_refresh::{ConfirmAccountImportResponse, ImportItemResult};
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError};
use crate::local_pool::state::DesktopState;
use std::collections::{HashMap, HashSet};
use tauri::{AppHandle, Emitter};
use zenith_relay_core::accounts::{
    ImportAuthMode, ImportPreviewRow, ImportQuotaStatus, ParsedImportItem,
};
use zenith_relay_core::error_codes;
use zenith_relay_core::providers::chatgpt::parse_subscription_timestamp_text;

type CommandResult<T> = std::result::Result<T, CommandError>;

pub(in crate::local_pool::accounts) async fn confirm_local_account_import_inner(
    input: ConfirmAccountImportInput,
    state: &DesktopState,
    app: Option<&AppHandle>,
) -> CommandResult<ConfirmAccountImportResponse> {
    let selected_item_ids = normalize_selected_item_ids(input.selected_item_ids)?;
    let session_hash = crate::diagnostics::hash_identifier(&input.session_id);
    let configured_models = normalize_models(input.models.clone())?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let existing = existing_identity_keys(state, &credentials)?;
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions
        .resume(&input.session_id, &existing)
        .map_err(import_session_error)?;
    crate::diagnostics::breadcrumb(
        "account-import",
        "session_resolved",
        &[
            ("session", session_hash.clone()),
            ("selected_count", selected_item_ids.len().to_string()),
        ],
    );
    let selected = selected_item_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let notes_only = session
        .preview
        .rows
        .iter()
        .filter(|row| row.restore_notes == Some(true))
        .map(|row| row.item_id.as_str())
        .collect::<HashSet<_>>();
    let new_attempts = session
        .preview
        .rows
        .iter()
        .filter(|row| can_confirm_row(row) && row.restore_notes != Some(true))
        .map(|row| row.item_id.as_str())
        .filter(|id| selected.contains(id))
        .collect::<HashSet<_>>();
    if input.use_bundle_proxies.is_none()
        && session.items.iter().any(|item| {
            new_attempts.contains(item.item_id.as_str()) && item.bundle_proxy_url().is_some()
        })
    {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "choose whether to use the proxies in this account bundle",
        )
        .into());
    }
    let refresh_exchange_required = !session.prepared
        && session.items.iter().any(|import_item| {
            new_attempts.contains(import_item.item_id.as_str())
                && import_item.secrets().access_token().is_none()
                && import_item.secrets().refresh_token().is_some()
        });
    let probe_quota = input.probe_quota
        && !session.preview.rows.iter().any(|row| {
            selected.contains(row.item_id.as_str())
                && row.auth_mode != ImportAuthMode::ApiKey
                && row.quota_status == ImportQuotaStatus::Skipped
        });
    if refresh_exchange_required {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "prepare refresh-only credentials before confirming selected accounts",
        )
        .into());
    }
    let row_context = session
        .preview
        .rows
        .iter()
        .map(|row| {
            (
                row.item_id.clone(),
                ImportRowContext {
                    label: row.label.clone(),
                    auth_mode: row.auth_mode,
                    selectable: can_confirm_row(row),
                    zenith_account: row.source_name == "zenith"
                        && row.auth_mode != ImportAuthMode::ApiKey,
                    restore_notes: row.restore_notes == Some(true),
                    plan: row.plan.clone(),
                    subscription_active_until_ms: row
                        .subscription_expires_at
                        .as_deref()
                        .and_then(parse_subscription_timestamp_text),
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let mut import_items_by_id = session
        .items
        .into_iter()
        .map(|mut item| {
            if input.use_bundle_proxies != Some(true) {
                item.discard_bundle_proxy();
            }
            (item.item_id.clone(), item)
        })
        .collect::<HashMap<_, _>>();
    let mut results = Vec::with_capacity(selected_item_ids.len());
    let routes = BundleRoutePlan::new(&session.preview.rows);
    let restore_notes = notes_only.iter().any(|id| selected.contains(id));
    let has_bundle_methods = new_attempts.iter().any(|id| routes.contains(id));
    let note_targets = if restore_notes {
        Some(
            BundleNoteTargets::load(state, &credentials)
                .map_err(super::import_item_command_error)?,
        )
    } else if has_bundle_methods {
        BundleNoteTargets::load(state, &credentials).ok()
    } else {
        None
    };
    // Include methods saved in an earlier attempt in the completion summary.
    let previously_saved = note_targets
        .as_ref()
        .filter(|_| has_bundle_methods)
        .into_iter()
        .flat_map(|targets| {
            import_items_by_id
                .iter()
                .filter(|&(id, item)| {
                    routes.contains(id) && targets.find(item).is_ok_and(|matched| matched.is_some())
                })
                .map(|(id, _)| id.clone())
        })
        .collect();
    let total = selected_item_ids.len();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    emit_account_import_progress(app, &input.session_id, 0, total, succeeded, failed, None);

    let mut batch = ConfirmImport {
        state,
        credentials: &credentials,
        note_targets: note_targets.as_ref(),
        pending_items: &mut import_items_by_id,
        discover_models: input.discover_models,
        probe_quota,
        configured_models: &configured_models,
    };
    for (completed, item_id) in selected_item_ids.into_iter().enumerate() {
        let item_hash = crate::diagnostics::hash_identifier(&item_id);
        crate::diagnostics::breadcrumb(
            "account-import",
            "item_started",
            &[
                ("session", session_hash.clone()),
                ("item", item_hash.clone()),
                ("index", completed.to_string()),
                ("total", total.to_string()),
            ],
        );
        let label = row_context
            .get(&item_id)
            .map(|context| context.label.clone())
            .unwrap_or_else(|| item_id.clone());
        emit_account_import_progress(
            app,
            &input.session_id,
            completed,
            total,
            succeeded,
            failed,
            Some(label),
        );
        let row_context = row_context.get(&item_id);
        let add_to_pool = input.add_to_pool && routes.allows_pool(&item_id);
        let import_result =
            import_confirmed_item(&mut batch, item_id, row_context, add_to_pool).await;
        match import_result.status {
            ImportItemStatus::Succeeded => succeeded += 1,
            ImportItemStatus::Failed => {
                failed += 1;
                if let Some(error) = import_result.error.as_ref() {
                    crate::diagnostics::record_error(
                        "account-import",
                        Some(&error.code),
                        &error.message,
                        &[
                            ("session", session_hash.clone()),
                            ("item", item_hash.clone()),
                            ("index", completed.to_string()),
                        ],
                    );
                }
            }
        }
        results.push(import_result);
        crate::diagnostics::breadcrumb(
            "account-import",
            "item_finished",
            &[
                ("session", session_hash.clone()),
                ("item", item_hash),
                ("completed", (completed + 1).to_string()),
                ("failed", failed.to_string()),
            ],
        );
        emit_account_import_progress(
            app,
            &input.session_id,
            completed + 1,
            total,
            succeeded,
            failed,
            None,
        );
    }

    let unlinked_groups = routes.unlinked_groups(&results, &previously_saved);
    if failed == 0 {
        sessions
            .complete(&input.session_id)
            .map_err(import_session_error)?;
        crate::diagnostics::breadcrumb(
            "account-import",
            "session_completed",
            &[("session", session_hash.clone())],
        );
    }
    Ok(ConfirmAccountImportResponse {
        session_id: input.session_id,
        results,
        unlinked_groups,
    })
}

fn can_confirm_row(row: &ImportPreviewRow) -> bool {
    row.selectable
        && (row.source_name != "zenith"
            || row.auth_mode == ImportAuthMode::ApiKey
            || !row.existing
            || row.restore_notes == Some(true))
}

struct ConfirmImport<'a> {
    state: &'a DesktopState,
    credentials: &'a CredentialStore<NativeSecretBackend>,
    note_targets: Option<&'a BundleNoteTargets>,
    pending_items: &'a mut HashMap<String, ParsedImportItem>,
    discover_models: bool,
    probe_quota: bool,
    configured_models: &'a [String],
}

async fn import_confirmed_item(
    batch: &mut ConfirmImport<'_>,
    item_id: String,
    context: Option<&ImportRowContext>,
    add_to_pool: bool,
) -> ImportItemResult {
    let Some(context) = context else {
        return ImportItemResult::failure(
            item_id,
            ImportItemError::new(error_codes::ITEM_NOT_FOUND, "import item was not found"),
        );
    };
    if !context.selectable {
        return ImportItemResult::failure(
            item_id,
            ImportItemError::new(
                error_codes::ITEM_NOT_SELECTABLE,
                "import item cannot be selected",
            ),
        );
    }
    let Some(import_item) = batch.pending_items.remove(&item_id) else {
        return ImportItemResult::failure(
            item_id,
            ImportItemError::new(
                error_codes::ITEM_NOT_SELECTABLE,
                "import item has no usable credentials",
            ),
        );
    };
    if let Some(targets) = batch.note_targets.filter(|_| context.restore_notes) {
        return match restore_bundle_notes(batch.state, batch.credentials, &import_item, targets)
            .await
        {
            Ok(imported) => ImportItemResult::account_success(item_id, imported),
            Err(error) => ImportItemResult::failure(item_id, error),
        };
    }
    if context.auth_mode == ImportAuthMode::ApiKey {
        return match import_source_item(
            batch.state,
            import_item,
            add_to_pool,
            batch.discover_models,
            batch.configured_models,
        )
        .await
        {
            Ok(source) => ImportItemResult::source_success(item_id, source),
            Err(error) => ImportItemResult::failure(item_id, error),
        };
    }
    match import_account_item(
        batch.state,
        batch.credentials,
        import_item,
        context,
        AccountImportOptions {
            add_to_pool,
            discover_models: batch.discover_models,
            probe_quota: batch.probe_quota,
            configured_models: batch.configured_models,
        },
        batch.state.account_check_url(),
    )
    .await
    {
        Ok(imported) => ImportItemResult::account_success(item_id, imported),
        Err(error) => ImportItemResult::failure(item_id, error),
    }
}

fn emit_account_import_progress(
    app: Option<&AppHandle>,
    session_id: &str,
    completed: usize,
    total: usize,
    succeeded: usize,
    failed: usize,
    current_label: Option<String>,
) {
    if let Some(app) = app {
        let _ = app.emit(
            ACCOUNT_IMPORT_PROGRESS_EVENT,
            AccountImportProgressEvent {
                session_id: session_id.to_string(),
                completed,
                total,
                succeeded,
                failed,
                current_label,
            },
        );
    }
}
