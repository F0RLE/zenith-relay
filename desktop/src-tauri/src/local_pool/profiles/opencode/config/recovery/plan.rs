use super::super::{
    ConfigDecodeError, DesktopState, ErrorCode, LEGACY_PROVIDERS_KEY, LocalPoolError,
    MAX_CONFIG_BYTES, MAX_SNAPSHOT_NAME_BYTES, MISSING_CONFIG_MARKER, PROVIDERS_KEY, Path, Value,
    backup_name_path, backup_path, decode_config_document, missing_marker_path,
    read_optional_bytes, remove_managed_configuration, remove_managed_providers,
    serialize_config_with_model_order,
};
use crate::local_pool::profiles::{journal::FileBatch, opencode::protocols};
use serde_json::Map;
use std::path::PathBuf;

type Config = Map<String, Value>;

struct CapturedFile {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    max_bytes: u64,
}

impl CapturedFile {
    fn read(path: PathBuf, max_bytes: u64) -> Result<Self, LocalPoolError> {
        let bytes = read_optional_bytes(&path, max_bytes)?;
        Ok(Self {
            path,
            bytes,
            max_bytes,
        })
    }

    fn check(&self) -> Result<(), LocalPoolError> {
        check_bytes(&self.path, &self.bytes, self.max_bytes)
    }

    fn replace(&self, batch: &mut FileBatch, next: Option<&[u8]>) -> Result<(), LocalPoolError> {
        batch.write(&self.path, self.max_bytes, self.bytes.as_deref(), next)
    }
}

pub(super) struct PreparedRestore {
    config: CapturedFile,
    restored: Option<Vec<u8>>,
    recovery: [CapturedFile; 3],
    record_index: usize,
}

impl PreparedRestore {
    pub(super) fn apply(self) -> Result<(), LocalPoolError> {
        let root = self.recovery[0]
            .path
            .parent()
            .ok_or_else(|| io_error("OpenCode recovery path is invalid"))?;
        FileBatch::run(root, |batch| self.restore(batch))
    }

    fn restore(&self, batch: &mut FileBatch) -> Result<(), LocalPoolError> {
        for file in &self.recovery {
            file.check()?;
        }
        self.config.check()?;
        self.config.replace(batch, self.restored.as_deref())?;
        check_bytes(&self.config.path, &self.restored, MAX_CONFIG_BYTES)?;
        for file in &self.recovery {
            file.check()?;
        }
        self.recovery[self.record_index].replace(batch, None)?;
        self.recovery[2].replace(batch, None)
    }
}

struct Recovery {
    files: [CapturedFile; 3],
    record_index: usize,
    original: Option<Config>,
}

fn read_recovery(state: &DesktopState) -> Result<Option<Recovery>, LocalPoolError> {
    let backup = CapturedFile::read(backup_path(state), MAX_CONFIG_BYTES)?;
    let missing = CapturedFile::read(
        missing_marker_path(state),
        MISSING_CONFIG_MARKER.len() as u64,
    )?;
    let name = CapturedFile::read(backup_name_path(state), MAX_SNAPSHOT_NAME_BYTES)?;
    let (record_index, original) = match (&backup.bytes, &missing.bytes) {
        (Some(bytes), None) => (0, Some(parse_snapshot(bytes)?)),
        (None, Some(bytes)) if bytes == MISSING_CONFIG_MARKER => (1, None),
        (None, None) if name.bytes.is_none() => return Ok(None),
        _ => {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "OpenCode recovery records are inconsistent",
            ));
        }
    };
    Ok(Some(Recovery {
        files: [backup, missing, name],
        record_index,
        original,
    }))
}

pub(in super::super) fn has_saved_config(state: &DesktopState) -> Result<bool, LocalPoolError> {
    read_recovery(state).map(|record| record.is_some())
}

pub(super) fn prepare(
    state: &DesktopState,
    path: &Path,
) -> Result<Option<PreparedRestore>, LocalPoolError> {
    let Some(Recovery {
        files,
        record_index,
        original,
    }) = read_recovery(state)?
    else {
        return Ok(None);
    };
    let config = CapturedFile::read(path.to_path_buf(), MAX_CONFIG_BYTES)?;
    let current = config
        .bytes
        .as_deref()
        .map(|bytes| parse_config(bytes, ErrorCode::InvalidState, true))
        .transpose()?
        .unwrap_or_default();
    let original_is_missing = original.is_none();
    let (restored_config, remove_file) = match original {
        Some(original) if config.bytes.is_none() => (original, false),
        Some(original) => (merge_connection(original, &current), false),
        None => {
            let mut restored = current.clone();
            let removed = remove_managed_configuration(&mut restored);
            let selection_removed = restored.remove("model").is_some();
            let empty = restored.is_empty();
            (restored, (removed || selection_removed) && empty)
        }
    };
    let restored = if remove_file {
        None
    } else if restored_config == current && (config.bytes.is_some() || original_is_missing) {
        config.bytes.clone()
    } else {
        let content = serialize_config_with_model_order(&restored_config, &[])
            .map_err(|_| io_error("OpenCode configuration could not be serialized"))?;
        Some(format!("{content}\n").into_bytes())
    };
    if restored
        .as_ref()
        .is_some_and(|bytes| bytes.len() as u64 > MAX_CONFIG_BYTES)
    {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "OpenCode restored configuration exceeds the supported file size",
        ));
    }
    Ok(Some(PreparedRestore {
        config,
        restored,
        recovery: files,
        record_index,
    }))
}

fn parse_config(
    bytes: &[u8],
    code: ErrorCode,
    allow_empty: bool,
) -> Result<Config, LocalPoolError> {
    let config = match decode_config_document(bytes) {
        Ok(Some(config)) => config,
        Ok(None) if allow_empty => return Ok(Map::new()),
        Ok(None) | Err(ConfigDecodeError::Jsonc(_)) => {
            return Err(LocalPoolError::new(
                code,
                "OpenCode configuration is not valid JSONC",
            ));
        }
        Err(ConfigDecodeError::Root) => {
            return Err(LocalPoolError::new(
                code,
                "OpenCode configuration root must be an object",
            ));
        }
        Err(ConfigDecodeError::Encoding) => {
            return Err(LocalPoolError::new(
                code,
                "OpenCode configuration is not valid UTF-8",
            ));
        }
    };
    if [PROVIDERS_KEY, LEGACY_PROVIDERS_KEY].iter().any(|key| {
        config
            .get(*key)
            .is_some_and(|providers| !providers.is_object())
    }) {
        return Err(LocalPoolError::new(
            code,
            "OpenCode provider settings must be an object for recovery",
        ));
    }
    Ok(config)
}

pub(in super::super) fn snapshot_document(bytes: &[u8]) -> Result<&[u8], LocalPoolError> {
    // A blank live document means an existing, empty config. A blank saved
    // file could instead be a truncated snapshot, so never create one.
    let document = if std::str::from_utf8(bytes).is_ok_and(|text| text.trim().is_empty()) {
        b"{}".as_slice()
    } else {
        bytes
    };
    parse_config(document, ErrorCode::InvalidState, false)?;
    Ok(document)
}

fn parse_snapshot(bytes: &[u8]) -> Result<Config, LocalPoolError> {
    let mut config = parse_config(bytes, ErrorCode::RecoveryRequired, false)?;
    let selects_legacy_relay = config
        .get("model")
        .and_then(protocols::model_selection)
        .is_some_and(|(id, _)| {
            protocols::managed_id(id)
                && config
                    .get(LEGACY_PROVIDERS_KEY)
                    .and_then(|p| p.get(id))
                    .is_some()
                && config.get(PROVIDERS_KEY).and_then(|p| p.get(id)).is_none()
        });
    remove_managed_providers(&mut config, LEGACY_PROVIDERS_KEY);
    if selects_legacy_relay {
        config.remove("model");
    }
    Ok(config)
}

fn merge_connection(original: Config, current: &Config) -> Config {
    // This is the user's Restore action, not a background detach. Restore
    // the selected definition even if a different app switched provider maps.
    let selected = original
        .get("model")
        .and_then(protocols::model_selection)
        .map(|(id, _)| id)
        .filter(|id| {
            [PROVIDERS_KEY, LEGACY_PROVIDERS_KEY]
                .iter()
                .any(|key| original.get(*key).and_then(|map| map.get(*id)).is_some())
        });
    let mut restored = current.clone();
    for (key, other) in [
        (PROVIDERS_KEY, LEGACY_PROVIDERS_KEY),
        (LEGACY_PROVIDERS_KEY, PROVIDERS_KEY),
    ] {
        let mut providers = original
            .get(key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(newer) = current.get(other).and_then(Value::as_object) {
            providers.retain(|id, _| {
                selected == Some(id.as_str())
                    || protocols::managed_id(id)
                    || !newer.contains_key(id)
            });
        }
        if let Some(current_providers) = current.get(key).and_then(Value::as_object) {
            for (id, provider) in current_providers {
                if !protocols::managed_id(id) && selected != Some(id.as_str()) {
                    providers.insert(id.clone(), provider.clone());
                }
            }
        }
        if providers.is_empty() {
            restored.remove(key);
        } else {
            restored.insert(key.into(), Value::Object(providers));
        }
    }
    match original.get("model") {
        Some(model) => {
            restored.insert("model".into(), model.clone());
        }
        None => {
            restored.remove("model");
        }
    }
    restored
}

fn check_bytes(path: &Path, expected: &Option<Vec<u8>>, limit: u64) -> Result<(), LocalPoolError> {
    if read_optional_bytes(path, limit)?.as_deref() != expected.as_deref() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "OpenCode configuration or recovery data changed during restoration; retry",
        ));
    }
    Ok(())
}

fn io_error(message: &str) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Io, message)
}
