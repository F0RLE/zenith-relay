use super::super::bundle_notes::{BundleNoteTargets, missing_bundle_notes};
use super::*;

mod account;
use account::{AccountPreviewInput, AccountPreviewStep, prepare_account_preview_item};

pub(in crate::local_pool::accounts::import_orchestrator) async fn prepare_import_preview(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    session: ImportSession,
    probe_quota: bool,
) -> CommandResult<(Option<String>, ImportPreview)> {
    if session.items.len()
        != session
            .preview
            .rows
            .iter()
            .filter(|row| row.selectable)
            .count()
    {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "import preview does not match its credential items",
        )
        .into());
    }
    let mut preview = session.preview;
    let item_count = session.items.len();
    let mut prepared_items = Vec::with_capacity(item_count);
    let mut prepared_identity_keys = HashSet::with_capacity(item_count);
    let mut credentials_changed = false;
    let now_ms = current_time_ms();
    let settings = state.store()?.gateway().clone();
    let note_targets = preview
        .rows
        .iter()
        .any(|row| row.source_name == "zenith" && row.auth_mode != ImportAuthMode::ApiKey)
        .then(|| BundleNoteTargets::load(state, credentials))
        .transpose()
        .map_err(import_item_command_error)?;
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
        .into_iter()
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
        let mut original_json = parsed_item_json(&import_item, row.auth_mode);
        let zenith_account = row.source_name == "zenith" && row.auth_mode != ImportAuthMode::ApiKey;
        let saved = note_targets
            .as_ref()
            .filter(|_| zenith_account)
            .map(|targets| targets.find(&import_item))
            .transpose()
            .map_err(import_item_command_error)?
            .flatten();
        if let Some((_, notes_id)) = saved {
            row.mark_existing();
            row.restore_notes = missing_bundle_notes(credentials, notes_id, &import_item)
                .map_err(import_item_command_error)?
                .then_some(true);
            row.default_selected = row.restore_notes == Some(true);
        }
        if let Some(url) = import_item.bundle_proxy_url() {
            // Neither a file-supplied proxy nor a fallback route is approved at preview time.
            original_json.insert("proxyIndex".into(), 0.into());
            if let Some(hint) = import_item.bundle_proxy_hint.as_ref() {
                original_json.insert("proxyHint".into(), serde_json::json!(hint));
            }
            prepared_items.push(serde_json::json!({
                "format": "zenith", "version": 2, "proxies": [url], "accounts": [original_json]
            }));
            continue;
        }
        if saved.is_some() {
            prepared_items.push(serde_json::Value::Object(original_json));
            continue;
        }
        if row.auth_mode == ImportAuthMode::ApiKey {
            if let (Some(base_url), Some(api_key)) = (
                import_item.base_url.as_deref(),
                import_item.secrets().api_key(),
            ) && find_existing_source(state, base_url, api_key)
                .map_err(import_item_command_error)?
                .is_some()
            {
                row.mark_existing();
            }
            prepared_items.push(serde_json::Value::Object(original_json));
            crate::diagnostics::breadcrumb(
                "account-import",
                "prepare_item_completed",
                &[
                    ("session", session_hash.clone()),
                    ("item", item_hash),
                    ("index", index.to_string()),
                ],
            );
            continue;
        }

        match prepare_account_preview_item(AccountPreviewInput {
            state,
            credentials,
            settings: &settings,
            probe_quota,
            now_ms,
            session_hash: &session_hash,
            item_hash: &item_hash,
            index,
            row,
            import_item,
            original_json,
            prepared_identity_keys: &mut prepared_identity_keys,
        })
        .await?
        {
            AccountPreviewStep::Skipped {
                credentials_changed: changed,
            } => credentials_changed |= changed,
            AccountPreviewStep::Prepared {
                prepared_json,
                credentials_changed: changed,
            } => {
                credentials_changed |= changed;
                prepared_items.push(prepared_json);
            }
        }
    }
    // Preparation can reject an otherwise parseable item after contacting the
    // provider. In that case the prepared snapshot must retain only the
    // credentials that still have a selectable row; reusing the original
    // document would make the snapshot's item count disagree with the preview.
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
    Ok((content, preview))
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
