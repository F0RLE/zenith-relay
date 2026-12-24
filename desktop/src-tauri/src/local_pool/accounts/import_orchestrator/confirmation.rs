use super::account_lookup::{AccountImportBatch, ImportAccountInventory};
use super::bundle_notes::{is_zenith_account, restore_bundle_notes};
use super::bundle_routes::BundleRoutePlan;
use super::{
    ACCOUNT_IMPORT_PROGRESS_EVENT, AccountImportOptions, AccountImportProgressEvent,
    ConfirmAccountImportInput, ImportItemError, ImportItemStatus, ImportRowContext,
    SourceImportBatch, import_account_item, import_session_error, import_source_item,
};
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::credentials::CredentialStore;
use crate::local_pool::accounts::import_session::ImportSessionStore;
use crate::local_pool::accounts::quota_refresh::{ConfirmAccountImportResponse, ImportItemResult};
use crate::local_pool::accounts::records::normalize_models;
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError};
use crate::local_pool::state::DesktopState;
use std::collections::{HashMap, HashSet};
use tauri::{AppHandle, Emitter};
use zenith_relay_core::accounts::{
    ImportAuthMode, ImportPreviewRow, ImportQuotaStatus, ParsedImportItem,
    normalize_selected_item_ids,
};
use zenith_relay_core::error_codes;
use zenith_relay_core::providers::chatgpt::parse_subscription_timestamp_text;

type CommandResult<T> = std::result::Result<T, CommandError>;

pub(in crate::local_pool::accounts) async fn confirm_local_account_import_inner(
    input: ConfirmAccountImportInput,
    state: &DesktopState,
    app: Option<&AppHandle>,
) -> CommandResult<ConfirmAccountImportResponse> {
    let selected_item_ids = normalize_selected_item_ids(input.selected_item_ids)
        .map_err(LocalPoolError::invalid_state)?;
    let session_hash = crate::diagnostics::hash_identifier(&input.session_id);
    let configured_models = normalize_models(input.models)?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let mut session = sessions
        .resume(&input.session_id)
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
    let restore_notes = session
        .preview
        .rows
        .iter()
        .any(|row| row.restore_notes == Some(true) && selected.contains(row.item_id.as_str()));
    let inspect_bundles = session.preview.rows.iter().any(|row| {
        row.bundle_route.is_some()
            && row.restore_notes != Some(true)
            && can_confirm_row(row)
            && selected.contains(row.item_id.as_str())
    });
    let include_identities = !session.prepared && session.has_selectable_accounts();
    let inventory = if include_identities || restore_notes || inspect_bundles {
        let bundle_items = session.selectable_items().filter_map(|(row, item)| {
            ((inspect_bundles && row.bundle_route.is_some())
                || (row.restore_notes == Some(true) && selected.contains(row.item_id.as_str())))
            .then_some(item)
        });
        match ImportAccountInventory::load(state, &credentials, include_identities, bundle_items) {
            Ok(inventory) => Some(inventory),
            Err(error) if include_identities || restore_notes => return Err(error.into()),
            Err(_) => None,
        }
    } else {
        None
    };
    if include_identities && let Some(inventory) = &inventory {
        inventory.mark_existing(&mut session);
    }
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
                    zenith_account: is_zenith_account(row),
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
    let routes = BundleRoutePlan::new(
        &session.preview.rows,
        session.created_at_ms,
        inventory.as_ref(),
        input.link_bundle_methods,
        &input.link_saved_item_ids,
    );
    let total = selected_item_ids.len();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    emit_account_import_progress(app, &input.session_id, 0, total, succeeded, failed, None);

    let mut batch = ConfirmImport {
        accounts: AccountImportBatch::new(state, &credentials),
        sources: SourceImportBatch::new(state),
        inventory: inventory.as_ref(),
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

    let unlinked_groups = routes.finish(&results, state, &credentials);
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
    row.selectable && (!is_zenith_account(row) || !row.existing || row.restore_notes == Some(true))
}

struct ConfirmImport<'a> {
    accounts: AccountImportBatch<'a>,
    sources: SourceImportBatch<'a>,
    inventory: Option<&'a ImportAccountInventory>,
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
    if context.restore_notes {
        let target = batch
            .inventory
            .map_or(Ok(None), |inventory| inventory.bundle_note_target(&item_id));
        let restored = match target {
            Ok(target) => {
                restore_bundle_notes(
                    batch.accounts.state,
                    batch.accounts.credentials,
                    &import_item,
                    target,
                )
                .await
            }
            Err(error) => Err(error),
        };
        return match restored {
            Ok(imported) => ImportItemResult::account_success(item_id, imported),
            Err(error) => ImportItemResult::failure(item_id, error),
        };
    }
    if context.auth_mode == ImportAuthMode::ApiKey {
        return match import_source_item(
            &mut batch.sources,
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
        &batch.accounts,
        import_item,
        context,
        AccountImportOptions {
            add_to_pool,
            discover_models: batch.discover_models,
            probe_quota: batch.probe_quota,
            configured_models: batch.configured_models,
        },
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
