use crate::local_pool::error::{ErrorCode, LocalPoolError, Result as LocalResult};
use std::path::PathBuf;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use zenith_relay_core::accounts::{MAX_IMPORT_BYTES, MAX_IMPORT_ITEMS};

pub(super) fn pick_account_import_paths(app: &AppHandle) -> LocalResult<Option<Vec<PathBuf>>> {
    let Some(files) = app
        .dialog()
        .file()
        .add_filter("Account files", &["json", "txt", "age"])
        .blocking_pick_files()
    else {
        return Ok(None);
    };
    let paths = files
        .into_iter()
        .map(|file| {
            file.into_path().map_err(|_| {
                LocalPoolError::new(ErrorCode::InvalidState, "selected file path is invalid")
            })
        })
        .collect::<LocalResult<Vec<_>>>()?;
    Ok(Some(paths))
}

pub(super) fn encrypted_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("age"))
}

pub(super) fn read_with_password(
    paths: Vec<PathBuf>,
    password: Option<String>,
) -> LocalResult<Vec<String>> {
    use super::super::protected_transfer::{MAX_FILE_BYTES, decrypt};
    let password = password.map(zeroize::Zeroizing::new);
    if paths.iter().any(|path| encrypted_path(path)) {
        let [path] = paths.as_slice() else {
            return Err(LocalPoolError::invalid_state(
                "select one password-protected file at a time",
            ));
        };
        let password = password
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .ok_or_else(|| LocalPoolError::invalid_state("file password is required"))?;
        let bytes = crate::files::read_regular_file_bounded(path, MAX_FILE_BYTES as u64)
            .map_err(|_| LocalPoolError::io("could not read protected export"))?;
        let plaintext = decrypt(&bytes, age::secrecy::SecretString::from(password.as_str()))?;
        let text = std::str::from_utf8(&plaintext)
            .map_err(|_| LocalPoolError::invalid_state("invalid protected account document"))?;
        return Ok(vec![text.to_owned()]);
    }
    if password.is_some() {
        return Err(LocalPoolError::invalid_state(
            "a file password is only used for protected files",
        ));
    }
    read_import_documents(paths)
}

pub(crate) fn read_import_documents(paths: Vec<PathBuf>) -> LocalResult<Vec<String>> {
    if paths.is_empty() || paths.len() > MAX_IMPORT_ITEMS {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            format!("select between 1 and {MAX_IMPORT_ITEMS} import files"),
        ));
    }
    let mut total_bytes = 0usize;
    let mut documents = Vec::with_capacity(paths.len());
    for path in paths {
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension_text| {
                extension_text.eq_ignore_ascii_case("json")
                    || extension_text.eq_ignore_ascii_case("txt")
            })
        {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "selected import file must use the .json, .txt or .age extension",
            ));
        }
        let remaining = (MAX_IMPORT_BYTES - total_bytes) as u64;
        let bytes = crate::files::read_regular_file_bounded(&path, remaining).map_err(|_| {
            LocalPoolError::new(
                ErrorCode::Io,
                "selected import file is unreadable or exceeds the size limit",
            )
        })?;
        total_bytes += bytes.len();
        documents.push(String::from_utf8(bytes).map_err(|_| {
            LocalPoolError::new(ErrorCode::Io, "failed to read selected import file")
        })?);
    }
    Ok(documents)
}
