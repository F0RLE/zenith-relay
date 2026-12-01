use super::*;
use backup::account_backups;
use catalog_state::{LocalBackupSnapshot, local_backup_snapshot};

pub fn credential_kind(
    codex_home: &Path,
    backup_root: &Path,
) -> Result<Option<ProfileCredentialKind>> {
    let _profile_guard = lock_codex_profile();
    credential_kind_locked(codex_home, backup_root)
}

pub(crate) fn active_managed_account_id(
    codex_home: &Path,
    backup_root: &Path,
) -> Result<Option<String>> {
    let _profile_guard = lock_codex_profile();
    ensure_single_profile_backup(codex_home, backup_root)?;
    if let Some(backup_path) = account_backup_for_profile(codex_home, backup_root)? {
        let backup_bytes = read_optional_bytes(&backup_path)?;
        return Ok(parse_account_backup_snapshot(&backup_bytes, &backup_path)?
            .map(|backup| backup.managed_account_id));
    }
    Ok(local_backup(codex_home, backup_root)?.and_then(|backup| backup.bound_oauth_account_id))
}

pub fn profile_bindings(codex_home: &Path, backup_root: &Path) -> Result<Vec<ProfileBinding>> {
    let _profile_guard = lock_codex_profile();
    ensure_single_profile_backup(codex_home, backup_root)?;
    let mut bindings = collect_account_bindings(backup_root, true)?;
    if let Some(backup) = local_backup(codex_home, backup_root)? {
        let profile_dir = canonical_profile_dir(codex_home)?;
        let document = read_profile_config(&profile_dir)?;
        let auth_path = profile_dir.join(AUTH_FILE);
        let auth_bytes = snapshot_credentials::read_profile_auth(&profile_dir)?;
        let active = managed_config_matches(&document, &backup)
            && managed_auth_matches_snapshot(&auth_bytes, &auth_path, &backup)?;
        bindings.push(ProfileBinding {
            profile_dir: profile_dir.to_string_lossy().into_owned(),
            credential_kind: backup.credential_kind(),
            credential_id: if backup.managed_key_id.is_empty() {
                "local_gateway".to_string()
            } else {
                backup.managed_key_id
            },
            bound_oauth_account_id: backup.bound_oauth_account_id,
            active,
        });
    } else if codex_home.exists() {
        let profile_dir = canonical_profile_dir(codex_home)?;
        let document = read_profile_config(&profile_dir)?;
        if document_has_provider(&document) {
            bindings.push(ProfileBinding {
                profile_dir: profile_dir.to_string_lossy().into_owned(),
                credential_kind: ProfileCredentialKind::LocalGateway,
                credential_id: "local_gateway".to_string(),
                bound_oauth_account_id: None,
                active: false,
            });
        }
    }
    bindings.sort_by(|left, right| left.profile_dir.cmp(&right.profile_dir));
    Ok(bindings)
}

pub fn account_bindings(backup_root: &Path) -> Result<Vec<ProfileBinding>> {
    let mut bindings = collect_account_bindings(backup_root, false)?;
    bindings.sort_by(|left, right| left.profile_dir.cmp(&right.profile_dir));
    Ok(bindings)
}

fn collect_account_bindings(
    backup_root: &Path,
    check_activity: bool,
) -> Result<Vec<ProfileBinding>> {
    let mut bindings = Vec::new();
    for backup in account_backups(backup_root)? {
        let backup = backup?;
        let active = if check_activity {
            let profile_dir = Path::new(&backup.profile_dir);
            let config = read_profile_config(profile_dir)?;
            let auth_path = profile_dir.join(AUTH_FILE);
            let auth_bytes = snapshot_credentials::read_profile_auth(profile_dir)?;
            snapshot::account_connection_matches(&config)
                && account_auth_matches_snapshot(
                    &auth_bytes,
                    &auth_path,
                    &backup.managed_access_hash,
                )?
        } else {
            false
        };
        bindings.push(binding_from_backup(&backup, active));
    }
    Ok(bindings)
}

fn read_profile_config(profile_dir: &Path) -> Result<DocumentMut> {
    let config_path = profile_dir.join(CONFIG_FILE);
    let config_bytes = read_optional_bytes(&config_path)?;
    parse_config(snapshot_text(&config_bytes, &config_path)?.unwrap_or_default())
}

mod tokens;
pub(crate) use tokens::managed_account_token_update;
pub(super) use tokens::managed_token;

pub fn sync_account_bindings(
    backup_root: &Path,
    account_id: &str,
    tokens: &TokenSet,
    provider_account_id: &str,
) -> Result<usize> {
    let _profile_guard = lock_codex_profile();
    let mut updated = 0;
    for binding in account_bindings(backup_root)? {
        if binding.credential_id != account_id {
            continue;
        }
        let profile_dir = PathBuf::from(&binding.profile_dir);
        if !profile_dir.exists() {
            continue;
        }
        updated += usize::from(account::sync_account_profile_with(
            &profile_dir,
            backup_root,
            tokens,
            provider_account_id,
        )?);
    }
    Ok(updated)
}

pub fn sync_local_gateway_binding(
    codex_home: &Path,
    backup_root: &Path,
    account_id: &str,
    tokens: &TokenSet,
    provider_account_id: &str,
) -> Result<bool> {
    let _profile_guard = lock_codex_profile();
    let Some(LocalBackupSnapshot {
        path: backup_path,
        bytes: backup_bytes,
        mut backup,
        ..
    }) = local_backup_snapshot(codex_home, backup_root)?
    else {
        return Ok(false);
    };
    if backup.bound_oauth_account_id.as_deref() != Some(account_id) {
        return Ok(false);
    }
    if tokens.id_token().is_none() {
        return Ok(false);
    }
    let next_hash = key_hash(tokens.access_token());

    let profile_dir = canonical_profile_dir(codex_home)?;
    let auth_path = profile_dir.join(AUTH_FILE);
    let auth_bytes = snapshot_credentials::read_profile_auth(&profile_dir)?;
    let document = read_profile_config(&profile_dir)?;
    let auth_matches_previous = managed_auth_matches_snapshot(&auth_bytes, &auth_path, &backup)?;
    let auth_matches_next =
        account_auth_matches_tokens(&auth_bytes, &auth_path, tokens, provider_account_id)?;
    if !managed_config_matches(&document, &backup) || (!auth_matches_previous && !auth_matches_next)
    {
        return Ok(false);
    }
    if auth_matches_next && backup.managed_oauth_access_hash.as_deref() == Some(next_hash.as_str())
    {
        return Ok(false);
    }

    backup.managed_oauth_access_hash = Some(next_hash);
    let updated_backup = serialize_backup(&backup)?;
    replace_if_unchanged(&backup_path, &backup_bytes, &updated_backup)?;
    if auth_matches_next {
        return Ok(true);
    }
    let credential = account_auth_content(tokens, provider_account_id)?;
    projection::update_auth_with_rollback(
        &auth_path,
        &auth_bytes,
        &credential,
        (&backup_path, &updated_backup, &backup_bytes),
    )
}

pub(in crate::local_pool::profiles) fn refresh_stopped_model_catalog(
    codex_home: &Path,
    backup_root: &Path,
    catalog: CodexCatalog,
    binding: &ProfileBinding,
    supports_websockets: Option<bool>,
    secrets: &impl SecretBackend,
) -> Result<()> {
    let set_transport = |enabled| {
        gateway_attach::set_local_gateway_websockets_with_backend(
            codex_home,
            backup_root,
            enabled,
            Some(&binding.credential_id),
            secrets,
        )
    };
    let previous_transport = supports_websockets
        .map(set_transport)
        .transpose()?
        .flatten();
    let result = (|| {
        let context_change = context::sync_context_policy(codex_home, backup_root)?;
        refresh_managed_model_catalog(codex_home, backup_root, catalog, Some(binding))
            .map_err(|error| context_change.rollback().err().unwrap_or(error))
    })();
    if result.is_err()
        && let Some(previous) = previous_transport
    {
        set_transport(previous)?;
    }
    result.map(|_| ())
}

pub(crate) fn refresh_managed_model_catalog(
    codex_home: &Path,
    backup_root: &Path,
    catalog: CodexCatalog,
    expected_binding: Option<&ProfileBinding>,
) -> Result<bool> {
    let _profile_guard = lock_codex_profile();
    let Some(mut snapshot) = local_backup_snapshot(codex_home, backup_root)? else {
        return Ok(false);
    };
    let backup = &snapshot.backup;
    if expected_binding.is_some_and(|binding| {
        binding.credential_kind != backup.credential_kind()
            || binding.credential_id != backup.managed_key_id
            || binding.bound_oauth_account_id != backup.bound_oauth_account_id
    }) {
        return Ok(false);
    }
    if backup.attach_pending || backup.restore_pending {
        return Err(profile_restore_blocked());
    }
    snapshot.reconcile_pending_catalog()?;
    let LocalBackupSnapshot {
        path: backup_path,
        bytes: backup_bytes,
        mut backup,
        catalog_path,
        catalog_bytes,
        catalog_ownership,
    } = snapshot;
    if catalog_ownership != CatalogOwnership::Verified {
        return Err(profile_restore_blocked());
    }
    if backup.managed_model_catalog_path.is_none() {
        return Ok(false);
    }

    let profile_dir = canonical_profile_dir(codex_home)?;
    let auth_path = profile_dir.join(AUTH_FILE);
    let auth_bytes = snapshot_credentials::read_profile_auth(&profile_dir)?;
    let document = read_profile_config(&profile_dir)?;
    if !managed_config_matches(&document, &backup)
        || !managed_auth_matches_snapshot(&auth_bytes, &auth_path, &backup)?
    {
        return Ok(false);
    }

    let catalog = catalog::build_managed_model_catalog_for_refresh(
        codex_home,
        backup.previous_model_catalog_json.as_deref(),
        catalog_bytes.as_deref(),
        catalog,
    )?;
    if catalog_bytes.as_deref() == Some(catalog.as_bytes()) {
        return Ok(false);
    }

    backup.managed_model_catalog_pending_hash = Some(key_hash(&catalog));
    backup.managed_model_catalog_pending_remove = false;
    let pending_backup = serialize_backup(&backup)?;
    replace_if_unchanged(&backup_path, &backup_bytes, &pending_backup)?;
    if let Err(error) =
        apply_model_catalog_change(&catalog_path, &catalog_bytes, Some(&catalog), true)
    {
        return Err(with_rollback(
            error,
            rollback_file(&backup_path, &pending_backup, &backup_bytes),
        ));
    }
    backup.managed_model_catalog_hash = backup.managed_model_catalog_pending_hash.take();
    let committed_backup = serialize_backup(&backup)?;
    replace_if_unchanged(
        &backup_path,
        &Some(pending_backup.into_bytes()),
        &committed_backup,
    )?;
    let _ = invalidate_models_cache(codex_home);
    Ok(true)
}
