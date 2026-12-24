use super::super::bundle_notes::{is_zenith_account, missing_bundle_notes};
use super::*;

mod account;
use account::{AccountPreviewInput, prepare_account_preview_item};

pub(in crate::local_pool::accounts::import_orchestrator) async fn prepare_import_preview(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    session: &mut ImportSession,
    probe_quota: bool,
) -> CommandResult<Option<String>> {
    if !session.matches_selectable_items() {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "import preview does not match its credential items",
        )
        .into());
    }
    let inventory = ImportAccountInventory::load(
        state,
        credentials,
        session.has_selectable_accounts(),
        session
            .selectable_items()
            .filter_map(|(row, item)| is_zenith_account(row).then_some(item)),
    )?;
    inventory.mark_existing(session);
    let preview = &mut session.preview;
    let item_count = session.items.len();
    let mut prepared_items = Vec::with_capacity(item_count);
    let mut prepared_identity_keys = HashSet::with_capacity(item_count);
    let mut sources = SourceImportBatch::new(state);
    let mut credentials_changed = false;
    let now_ms = current_time_ms();
    let session_hash = crate::diagnostics::hash_identifier(&session.session_id);
    crate::diagnostics::breadcrumb(
        "account-import",
        "prepare_preview_started",
        &[
            ("session", session_hash.clone()),
            ("candidates", item_count.to_string()),
            ("probe_quota", probe_quota.to_string()),
        ],
    );
    for (index, (import_item, row)) in session
        .items
        .iter()
        .zip(preview.rows.iter_mut().filter(|row| row.selectable))
        .enumerate()
    {
        let item_hash = crate::diagnostics::hash_identifier(&import_item.item_id);
        crate::diagnostics::breadcrumb(
            "account-import",
            "prepare_item_started",
            &[
                ("session", session_hash.clone()),
                ("item", item_hash.clone()),
                ("index", index.to_string()),
                ("total", item_count.to_string()),
                ("auth_mode", row.auth_mode.as_str().to_string()),
            ],
        );
        let saved = inventory
            .bundle_note_target(&import_item.item_id)
            .map_err(import_item_command_error)?;
        if let Some((_, notes_id)) = saved {
            row.mark_existing();
            row.restore_notes = missing_bundle_notes(credentials, notes_id, import_item)
                .map_err(import_item_command_error)?
                .then_some(true);
            row.default_selected = row.restore_notes == Some(true);
        }
        let resolved = if import_item.bundle_proxy_url().is_some() || saved.is_some() {
            // A file-supplied proxy needs confirmation before account probes.
            None
        } else if row.auth_mode == ImportAuthMode::ApiKey {
            if sources
                .is_existing(import_item)
                .map_err(import_item_command_error)?
            {
                row.mark_existing();
            }
            crate::diagnostics::breadcrumb(
                "account-import",
                "prepare_item_completed",
                &[
                    ("session", session_hash.clone()),
                    ("item", item_hash),
                    ("index", index.to_string()),
                ],
            );
            None
        } else {
            let Some(material) = prepare_account_preview_item(AccountPreviewInput {
                state,
                credentials,
                inventory: &inventory,
                probe_quota,
                now_ms,
                session_hash: &session_hash,
                item_hash: &item_hash,
                index,
                row,
                import_item,
                prepared_identity_keys: &mut prepared_identity_keys,
            })
            .await?
            else {
                continue;
            };
            credentials_changed |= import_item.secrets().access_token().is_none()
                && import_item.secrets().refresh_token().is_some();
            Some(Box::new(material))
        };
        prepared_items.push(PreparedImportItem {
            original: import_item,
            auth_mode: row.auth_mode,
            resolved,
        });
    }
    // Only exchanged or filtered credentials need a new protected document.
    let content = (credentials_changed || prepared_items.len() != item_count)
        .then(|| serde_json::to_string(&prepared_items))
        .transpose()
        .map_err(|_| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                "failed to encode prepared import credentials",
            )
        })?;
    crate::diagnostics::record_operation(
        "account-import",
        "prepare_preview_completed",
        &[
            ("session", session_hash),
            (
                "selectable",
                preview
                    .rows
                    .iter()
                    .filter(|row| row.selectable)
                    .count()
                    .to_string(),
            ),
        ],
    );
    Ok(content)
}

fn mark_preview_quota_failed(
    row: &mut zenith_relay_core::accounts::ImportPreviewRow,
    message: &str,
) {
    row.quota_status = ImportQuotaStatus::Failed;
    row.status = ImportPreviewStatus::QuotaFailed;
    row.error = Some(ImportIssue {
        code: ImportIssueCode::QuotaProbeFailed,
        message: message.into(),
    });
}

struct PreviewItemFailure<'a> {
    code: ImportIssueCode,
    diagnostic_code: &'a str,
    message: &'a str,
    session_hash: &'a str,
    item_hash: &'a str,
    index: usize,
}

fn reject_preview_item(
    row: &mut zenith_relay_core::accounts::ImportPreviewRow,
    failure: PreviewItemFailure<'_>,
) {
    row.status = ImportPreviewStatus::Invalid;
    row.selectable = false;
    row.default_selected = false;
    row.error = Some(ImportIssue {
        code: failure.code,
        message: failure.message.to_string(),
    });
    crate::diagnostics::record_error(
        "account-import",
        Some(failure.diagnostic_code),
        failure.message,
        &[
            ("session", failure.session_hash.to_string()),
            ("item", failure.item_hash.to_string()),
            ("index", failure.index.to_string()),
        ],
    );
}
