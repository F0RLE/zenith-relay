//! The encrypted undo record contains exact before/after documents, not a
//! guessed provider from a rotating diagnostic backup. Only changed TOML
//! leaves and the authentication credential block belong to the attachment.
use super::*;

pub(super) fn update_auth_with_rollback(
    auth_path: &Path,
    auth_snapshot: &Option<Vec<u8>>,
    credential: &str,
    backup: (&Path, &str, &Option<Vec<u8>>),
) -> Result<bool> {
    let update = (|| {
        let updated = merge_auth(snapshot_text(auth_snapshot, auth_path)?, Some(credential))?
            .ok_or_else(|| LocalPoolError::invalid_state("updated credential is missing"))?;
        let home = auth_path.parent().ok_or_else(|| {
            LocalPoolError::invalid_state("Profile authorization path has no parent")
        })?;
        snapshot_credentials::update_auth(home, auth_snapshot, Some(&updated))
    })();
    update
        .map(|()| true)
        .map_err(|error| with_rollback(error, rollback_file(backup.0, backup.1, backup.2)))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Projection {
    version: u32,
    config_before: Option<String>,
    config_after: String,
    auth_before: Option<String>,
}

impl Projection {
    pub(super) fn previous_config(&self) -> Result<Option<DocumentMut>> {
        self.config_before.as_deref().map(parse_config).transpose()
    }

    /// Preserve the old record until the new account binding is committed.
    pub(super) fn fork_for_native_account(
        mut self,
        secrets: &impl SecretBackend,
    ) -> Result<Option<String>> {
        let mut document = parse_config(&self.config_after)?;
        clear_account_routing_overrides(&mut document);
        let updated = document.to_string();
        if updated == self.config_after {
            return Ok(None);
        }
        self.config_after = updated;
        self.write_new(secrets).map(Some)
    }

    fn write(&self, secret_ref: &str, secrets: &impl SecretBackend) -> Result<()> {
        let json = serde_json::to_string(self).map_err(LocalPoolError::invalid_state)?;
        secrets.save(secret_ref, &json)
    }

    fn write_new(&self, secrets: &impl SecretBackend) -> Result<String> {
        let secret_ref = format!("profile:codex:projection:{}", uuid::Uuid::new_v4());
        self.write(&secret_ref, secrets)?;
        Ok(secret_ref)
    }
}

pub(super) fn save(
    config_before: Option<&str>,
    config_after: &str,
    auth_before: Option<&str>,
    secrets: &impl SecretBackend,
) -> Result<String> {
    Projection {
        version: 1,
        config_before: config_before.map(str::to_owned),
        config_after: config_after.to_owned(),
        auth_before: auth_before.map(str::to_owned),
    }
    .write_new(secrets)
}

pub(super) fn load(secret_ref: &str, secrets: &impl SecretBackend) -> Result<Projection> {
    let projection_json = secrets.load(secret_ref)?.ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "Profile undo record is missing",
        )
    })?;
    let projection: Projection = serde_json::from_str(&projection_json).map_err(|_| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "Profile undo record is invalid",
        )
    })?;
    if projection.version != 1 {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "Unsupported profile undo record version",
        ));
    }
    Ok(projection)
}

pub(super) fn update_websockets(
    secret_ref: &str,
    provider_id: &str,
    enabled: bool,
    secrets: &impl SecretBackend,
) -> Result<()> {
    let mut projection = load(secret_ref, secrets)?;
    let mut config_document = parse_config(&projection.config_after)?;
    if !set_managed_websockets(&mut config_document, provider_id, enabled) {
        return Err(profile_restore_blocked());
    }
    // Update only our setting: current user-added fields must never become
    // part of the managed projection and disappear on restore.
    projection.config_after = config_document.to_string();
    projection.write(secret_ref, secrets)
}

/// Record the Ultra picker switch on an existing undo snapshot. A later
/// attach must not leave the switch behind when the original profile is restored.
pub(super) fn record_show_ultra_picker(
    secret_ref: &str,
    secrets: &impl SecretBackend,
) -> Result<()> {
    let mut projection = load(secret_ref, secrets)?;
    let mut config_document = parse_config(&projection.config_after)?;
    if desktop_bool(&config_document, DESKTOP_SHOW_ULTRA_IN_MODEL_PICKER_KEY) == Some(true) {
        return Ok(());
    }
    enable_show_ultra_picker(&mut config_document);
    if desktop_bool(&config_document, DESKTOP_SHOW_ULTRA_IN_MODEL_PICKER_KEY) != Some(true) {
        return Ok(());
    }
    projection.config_after = config_document.to_string();
    projection.write(secret_ref, secrets)
}

mod auth;
mod restore;

pub(super) use auth::merge_auth;
pub(super) use restore::restore_from_backup;
