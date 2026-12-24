mod account;
mod profile;
mod routing;

use super::{LocalPoolError, Result};
use serde::Serialize;

pub(super) fn serialize_pretty<T: Serialize + ?Sized>(serializable: &T) -> Result<String> {
    let json_text =
        serde_json::to_string_pretty(serializable).map_err(LocalPoolError::invalid_state)?;
    Ok(format!("{json_text}\n"))
}

pub(super) use account::{
    account_auth_content, account_auth_matches_snapshot, account_auth_matches_tokens,
    account_backup_for_profile, account_backup_path, account_backup_read_limit,
    account_backup_secret_ref, account_backups, account_managed_config_matches,
    auth_credential_kind, auth_snapshot_json, binding_from_backup, canonical_profile_dir,
    cleanup_account_attach_secrets, ensure_single_profile_backup, parse_account_backup_snapshot,
    read_account_backup, restore_account_config, rollback_account_backup, serialize_account_backup,
};
pub(super) use profile::{
    cleanup_created_backup_secret, delete_backup_secrets, discard_backup,
    discard_managed_binding_locked, parse_backup_snapshot, replace_backup_if_unchanged,
    restore_secret_snapshot, rollback_backup, serialize_backup,
};
pub(super) use routing::RoutingBackup;
