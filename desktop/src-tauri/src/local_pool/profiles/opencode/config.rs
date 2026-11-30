use crate::{
    files::{atomic_write, atomic_write_bytes, read_regular_file_bounded},
    local_pool::{
        error::{ErrorCode, LocalPoolError},
        profiles::MAX_SNAPSHOT_NAME_CHARS,
        state::DesktopState,
    },
};
use serde_json::{Map, Value};

use super::{LEGACY_PROVIDERS_KEY, PROVIDERS_KEY, protocols};

mod order;
mod recovery;
#[cfg(test)]
pub(super) use order::serialize_config;
pub(super) use order::serialize_config_with_model_order;
pub(super) use recovery::restore_saved_config;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_SNAPSHOT_NAME_BYTES: u64 = MAX_SNAPSHOT_NAME_CHARS as u64 * 4;
const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;
const MISSING_CONFIG_MARKER: &[u8] = b"original config did not exist\n";

pub(super) fn backup_root(state: &DesktopState) -> PathBuf {
    state.opencode_backup_root()
}

pub(super) fn backup_path(state: &DesktopState) -> PathBuf {
    backup_root(state).join("original-opencode.json")
}

pub(super) fn missing_marker_path(state: &DesktopState) -> PathBuf {
    backup_root(state).join("original-opencode.missing")
}

pub(super) fn backup_name_path(state: &DesktopState) -> PathBuf {
    backup_root(state).join("original-opencode.name")
}

fn normalize_snapshot_name(snapshot_name: &str) -> Result<&str, LocalPoolError> {
    super::super::normalize_snapshot_name(snapshot_name, "OpenCode snapshot name is invalid")
}

pub(super) fn backup_name(state: &DesktopState) -> Option<String> {
    let bytes = read_optional_bytes(&backup_name_path(state), MAX_SNAPSHOT_NAME_BYTES).ok()??;
    let stored_name = std::str::from_utf8(&bytes).ok()?;
    normalize_snapshot_name(stored_name).ok().map(str::to_owned)
}

pub(super) fn backup_created_at_ms(state: &DesktopState) -> Option<u64> {
    let path = if backup_path(state).exists() {
        backup_path(state)
    } else if missing_marker_path(state).exists() {
        missing_marker_path(state)
    } else {
        return None;
    };
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
}

pub(super) fn read_config(path: &Path) -> Result<Map<String, Value>, LocalPoolError> {
    let Some(bytes) = read_config_bytes(path)? else {
        return Ok(Map::new());
    };
    parse_config_document(&bytes)
}

pub(super) fn read_config_bytes(path: &Path) -> Result<Option<Vec<u8>>, LocalPoolError> {
    read_optional_bytes(path, MAX_CONFIG_BYTES)
}

pub(super) fn parse_config_document(bytes: &[u8]) -> Result<Map<String, Value>, LocalPoolError> {
    decode_config_document(bytes)
        .map(Option::unwrap_or_default)
        .map_err(|error| match error {
            ConfigDecodeError::Encoding => {
                LocalPoolError::new(ErrorCode::Io, "OpenCode configuration is not valid UTF-8")
            }
            ConfigDecodeError::Jsonc(error) => LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("OpenCode config is not valid JSON: {error}"),
            ),
            ConfigDecodeError::Root => LocalPoolError::new(
                ErrorCode::InvalidState,
                "OpenCode config root must be a JSON object",
            ),
        })
}

enum ConfigDecodeError {
    Encoding,
    Jsonc(serde_json::Error),
    Root,
}

fn decode_config_document(bytes: &[u8]) -> Result<Option<Map<String, Value>>, ConfigDecodeError> {
    let content = std::str::from_utf8(bytes).map_err(|_| ConfigDecodeError::Encoding)?;
    if content.trim().is_empty() {
        return Ok(None);
    }
    match parse_jsonc(content).map_err(ConfigDecodeError::Jsonc)? {
        Value::Object(config) => Ok(Some(config)),
        _ => Err(ConfigDecodeError::Root),
    }
}

pub(super) fn write_config_with_model_order(
    path: &Path,
    config: &Map<String, Value>,
    models: &[String],
) -> Result<(), LocalPoolError> {
    let parent = path.parent().ok_or_else(|| {
        LocalPoolError::new(ErrorCode::Io, "OpenCode config has no parent directory")
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.to_string()))?;
    let content = serialize_config_with_model_order(config, models)
        .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.to_string()))?;
    if content.len().saturating_add(1) as u64 > MAX_CONFIG_BYTES {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "OpenCode configuration exceeds the supported file size",
        ));
    }
    atomic_write(path, &format!("{content}\n"))
        .map_err(|error| LocalPoolError::new(ErrorCode::Io, error))
}

pub(super) fn remove_managed_configuration(config: &mut Map<String, Value>) -> bool {
    let native = remove_managed_providers(config, PROVIDERS_KEY);
    let legacy = remove_managed_providers(config, LEGACY_PROVIDERS_KEY);
    let model_removed = config.get("model").is_some_and(protocols::managed_model);
    if model_removed {
        config.remove("model");
    }
    native || legacy || model_removed
}

pub(super) fn remove_managed_providers(config: &mut Map<String, Value>, key: &str) -> bool {
    let Some(providers) = config.get_mut(key).and_then(Value::as_object_mut) else {
        return false;
    };
    let before = providers.len();
    providers.retain(|id, _| !protocols::managed_id(id));
    let removed = providers.len() != before;
    if removed && providers.is_empty() {
        config.remove(key);
    }
    removed
}

/// OpenCode accepts JSONC. Strip comments and trailing commas without
/// touching characters inside JSON strings before handing the value to
/// serde_json. The original bytes remain recoverable through the backup.
pub(super) fn parse_jsonc(content: &str) -> Result<Value, serde_json::Error> {
    let mut cleaned = String::with_capacity(content.len());
    let mut chars = content.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            cleaned.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            cleaned.push(ch);
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            chars.next();
            cleaned.push(' ');
            for line_char in chars.by_ref() {
                if line_char == '\n' {
                    cleaned.push('\n');
                    break;
                }
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            cleaned.push(' ');
            let mut previous_char = '\0';
            let mut closed = false;
            for block_char in chars.by_ref() {
                if previous_char == '*' && block_char == '/' {
                    closed = true;
                    break;
                }
                if block_char == '\n' {
                    cleaned.push('\n');
                }
                previous_char = block_char;
            }
            if !closed {
                return Err(<serde_json::Error as serde::de::Error>::custom(
                    "Unterminated JSONC block comment",
                ));
            }
            continue;
        }
        cleaned.push(ch);
    }
    let chars = cleaned.chars().collect::<Vec<_>>();
    let mut normalized_json = String::with_capacity(chars.len());
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in chars.iter().copied().enumerate() {
        if in_string {
            normalized_json.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            normalized_json.push(ch);
            continue;
        }
        if ch == ',' {
            let mut lookahead_index = index + 1;
            while lookahead_index < chars.len() && chars[lookahead_index].is_whitespace() {
                lookahead_index += 1;
            }
            let follows_value = normalized_json
                .chars()
                .rev()
                .find(|ch| !ch.is_whitespace())
                .is_some_and(|ch| !matches!(ch, '[' | '{' | ':' | ','));
            if follows_value
                && lookahead_index < chars.len()
                && (chars[lookahead_index] == '}' || chars[lookahead_index] == ']')
            {
                continue;
            }
        }
        normalized_json.push(ch);
    }
    serde_json::from_str(&normalized_json)
}

pub(super) fn backup_original_config(
    state: &DesktopState,
    path: &Path,
    snapshot_name: Option<&str>,
) -> Result<bool, LocalPoolError> {
    let snapshot_name = snapshot_name.map(normalize_snapshot_name).transpose()?;
    let backup = backup_path(state);
    let missing = missing_marker_path(state);
    if read_optional_bytes(&backup, MAX_CONFIG_BYTES)?.is_some()
        || read_optional_bytes(&missing, MISSING_CONFIG_MARKER.len() as u64)?.is_some()
    {
        return Ok(false);
    }
    let original = read_optional_bytes(path, MAX_CONFIG_BYTES)?;
    fs::create_dir_all(backup_root(state))
        .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.to_string()))?;
    if let Some(snapshot_name) = snapshot_name {
        atomic_write(&backup_name_path(state), snapshot_name)
            .map_err(|error| LocalPoolError::new(ErrorCode::Io, error))?;
    }
    if let Some(original) = original {
        atomic_write_bytes(&backup, &original)
            .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.to_string()))?;
    } else {
        atomic_write_bytes(&missing, MISSING_CONFIG_MARKER)
            .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.to_string()))?;
    }
    Ok(true)
}

fn read_optional_bytes(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, LocalPoolError> {
    match read_regular_file_bounded(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(LocalPoolError::new(
            ErrorCode::Io,
            "OpenCode configuration or recovery data is not a readable regular file within its size limit",
        )),
    }
}
