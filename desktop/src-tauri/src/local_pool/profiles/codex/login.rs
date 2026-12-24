use super::*;
use crate::launcher::settings::Application;
use crate::local_pool::error::ErrorDiagnostics;
use zenith_relay_core::providers::chatgpt::connector::import::imported_identity;

const CALL_URL: &str = "experimental_realtime_webrtc_call_base_url";
const SIDEBAND_URL: &str = "experimental_realtime_ws_base_url";

fn voice_targets(base_url: &str) -> Result<[(&'static str, String); 2]> {
    let origin = base_url
        .strip_suffix("/v1")
        .ok_or_else(profile_restore_blocked)?;
    if !origin
        .strip_prefix("http://127.0.0.1:")
        .is_some_and(|port| port.parse::<u16>().is_ok_and(|port| port != 0))
    {
        return Err(profile_restore_blocked());
    }
    // Codex selects the JSON offer format by the /backend-api component.
    // Never send the application bearer to a pre-existing external override.
    Ok([
        (CALL_URL, format!("{origin}/backend-api/codex")),
        (SIDEBAND_URL, base_url.replacen("http://", "ws://", 1)),
    ])
}

pub(super) fn configure_voice(document: &mut DocumentMut, base_url: &str) -> Result<()> {
    for (key, target) in voice_targets(base_url)? {
        if let Some(existing) = document.get(key) {
            if existing.as_str() != Some(&target) {
                return Err(LocalPoolError::new(
                    ErrorCode::Conflict,
                    "Codex has custom Realtime settings",
                )
                .with_diagnostic(ErrorDiagnostics {
                    reason: Some("codex_voice_conflict".into()),
                    ..Default::default()
                }));
            }
        } else {
            document[key] = value(target);
        }
    }
    Ok(())
}

pub(crate) struct VoiceLogin {
    pub binding: String,
    pub managed_id: Option<String>,
    pub matching_import_id: Option<String>,
    pub account: String,
    pub access: String,
}

pub(crate) fn voice_login(home: &Path, backups: &Path, base_url: &str) -> Result<VoiceLogin> {
    let _guard = lock_codex_profile();
    let backup = local_backup(home, backups)?.ok_or_else(profile_restore_blocked)?;
    let config = home.join(CONFIG_FILE);
    let document =
        parse_config(snapshot_text(&read_optional_bytes(&config)?, &config)?.unwrap_or_default())?;
    let snapshot = snapshot_credentials::read_profile_auth(home)?;
    if backup.attach_pending
        || backup.restore_pending
        || backup.managed_key_id != Application::Chatgpt.pool_key_id()
        || backup.managed_base_url != base_url
        || !managed_config_matches(&document, &backup)
        || !managed_auth_matches_snapshot(&snapshot, &home.join(AUTH_FILE), &backup)?
        || voice_targets(base_url)?.iter().any(|(key, target)| {
            document.get(key).and_then(|item| item.as_str()) != Some(target.as_str())
        })
    {
        return Err(profile_restore_blocked());
    }
    let (account, access) = credentials(&snapshot).ok_or_else(profile_restore_blocked)?;
    Ok(VoiceLogin {
        binding: backup.voice_binding.ok_or_else(profile_restore_blocked)?,
        managed_id: backup.bound_oauth_account_id,
        matching_import_id: backup.matching_import_id,
        account,
        access,
    })
}

/// A preflight receipt, not another copy of the user's credentials.
pub(crate) struct CurrentLogin {
    pub(crate) managed_account_id: Option<String>,
    pub(crate) matching_import_id: Option<String>,
    pub(super) account_hash: String,
    access_hash: String,
}

pub(super) fn credentials(snapshot: &Option<Vec<u8>>) -> Option<(String, String)> {
    let auth = auth_snapshot_json(snapshot)?;
    if auth_credential_kind(&auth) != Some(ProfileCredentialKind::OAuthAccount)
        || auth.get("OPENAI_API_KEY").is_some_and(|key| !key.is_null())
    {
        return None;
    }
    let tokens = auth.get("tokens")?.as_object()?;
    let account = managed_token(tokens, "account_id")?;
    let access = managed_token(tokens, "access_token")?;
    let id = managed_token(tokens, "id_token")?;
    if managed_token(tokens, "refresh_token")? == "__missing_refresh_token__"
        || imported_identity(Some(id), Some(access))
            .account_id_hints
            .iter()
            .any(|hint| hint != account)
    {
        return None;
    }
    Some((account.to_owned(), access.to_owned()))
}

pub(crate) fn current_login(home: &Path, backups: &Path) -> Result<CurrentLogin> {
    let _guard = lock_codex_profile();
    ensure_single_profile_backup(home, backups)?;
    let snapshot = snapshot_credentials::read_profile_auth(home)?;
    let (account, access) = credentials(&snapshot).ok_or_else(|| {
        LocalPoolError::invalid_state("Sign in to ChatGPT in Codex or choose a saved account")
            .with_diagnostic(ErrorDiagnostics {
                reason: Some("codex_login_missing".into()),
                ..Default::default()
            })
    })?;
    let access_hash = key_hash(&access);
    let managed_account_id = if let Some(path) = account_backup_for_profile(home, backups)? {
        let backup = read_account_backup(&path)?;
        if backup.managed_access_hash != access_hash {
            return Err(profile_restore_blocked());
        }
        Some(backup.managed_account_id)
    } else if let Some(backup) = local_backup(home, backups)? {
        if backup.bound_oauth_account_id.is_some()
            && backup.managed_oauth_access_hash.as_ref() != Some(&access_hash)
        {
            return Err(profile_restore_blocked());
        }
        backup.bound_oauth_account_id
    } else {
        None
    };
    Ok(CurrentLogin {
        managed_account_id,
        matching_import_id: None,
        account_hash: key_hash(&account),
        access_hash,
    })
}

impl CurrentLogin {
    pub(crate) fn matches(&self, account: &str, access: &str) -> bool {
        key_hash(account) == self.account_hash && key_hash(access) == self.access_hash
    }

    pub(super) fn validate(
        &self,
        snapshot: &Option<Vec<u8>>,
        bound: Option<&BoundOAuthProfile<'_>>,
    ) -> Result<()> {
        if !credentials(snapshot).is_some_and(|(account, access)| self.matches(&account, &access))
            || self.managed_account_id.as_deref() != bound.map(|profile| profile.account_id)
            || bound.is_some_and(|profile| {
                !self.matches(profile.provider_account_id, profile.tokens.access_token())
            })
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "Codex sign-in changed. Connect again.",
            ));
        }
        Ok(())
    }
}
