use super::MAX_EXPORT_TEXT;
use crate::files::atomic_write;
use crate::local_pool::{
    commands::pick_export_path,
    error::{CommandError, ErrorCode, LocalPoolError},
};
use serde::Serialize;
use std::path::PathBuf;
use tauri::AppHandle;
use zenith_relay_core::accounts::AccountExportDocument;

pub(super) fn write_export(
    prefix: &str,
    export_document: &impl Serialize,
    app: &AppHandle,
) -> Result<Option<String>, CommandError> {
    let Some(path) = pick_json_export_path(prefix, app)? else {
        return Ok(None);
    };
    let content = serde_json::to_string_pretty(export_document).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            format!("failed to serialize export: {error}"),
        )
    })?;
    atomic_write(&path, &format!("{content}\n")).map_err(super::io_error)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

pub(super) fn pick_json_export_path(
    prefix: &str,
    app: &AppHandle,
) -> Result<Option<PathBuf>, LocalPoolError> {
    let filename = format!(
        "{prefix}-{}.json",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    );
    pick_export_path(app, filename, "JSON", "json")
}

pub(crate) fn write_account_export(
    document: &AccountExportDocument,
    password: Option<age::secrecy::SecretString>,
    app: &AppHandle,
) -> Result<Option<String>, CommandError> {
    document.validate().map_err(LocalPoolError::invalid_state)?;
    let filename = format!(
        "{}-{}-{}.json",
        if document.account_count == 1 {
            "account"
        } else {
            "accounts"
        },
        document.format.slug(),
        chrono::Utc::now().format("%Y%m%d-%H%M%S-%f")
    );
    let (filename, label, extension) = if password.is_some() {
        (format!("{filename}.age"), "age", "age")
    } else {
        (filename, "JSON", "json")
    };
    let Some(path) = pick_export_path(app, filename, label, extension)? else {
        return Ok(None);
    };
    if let Some(password) = password {
        let bytes = crate::local_pool::accounts::protected_transfer::encrypt(
            document.content.as_bytes(),
            password,
        )?;
        crate::files::atomic_write_bytes(&path, &bytes).map_err(super::io_error)?;
    } else {
        crate::local_pool::accounts::protected_transfer::require_plaintext_permission()?;
        atomic_write(&path, &document.content).map_err(super::io_error)?;
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

pub(super) fn invalid_text(text: &str) -> bool {
    text.len() > MAX_EXPORT_TEXT || text.chars().any(char::is_control)
}
