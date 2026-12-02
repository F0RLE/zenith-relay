use super::NativeSecretBackend;
use super::credentials::{
    CredentialError, CredentialStore, StoredCodexCredentials,
    credential_invalid_state_error as credential_error, credential_secret_ref,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use zenith_relay_core::{
    CandidateHealth, CandidateQuota, WireApi, account_candidate_health,
    accounts::{
        AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity, AccountRecord,
    },
    providers::chatgpt::connector::credentials as credential_policy,
    quota::{QuotaSnapshot, Subscription, SubscriptionInput},
};

pub const CODEX_SOURCE_ID: &str = "openai_codex";
pub const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";

pub(in crate::local_pool) fn stored_pool_credentials_allow_use(
    account: &LocalAccountRecord,
) -> bool {
    CredentialStore::from_backend(NativeSecretBackend)
        .load(&account.account.id)
        .ok()
        .flatten()
        .is_some_and(|credentials| {
            credential_policy::validate_pool_account(&credentials, account.image_pool_enabled)
                .is_ok()
        })
}

pub(in crate::local_pool) fn validate_pool_account(
    credentials: &StoredCodexCredentials,
    image_pool_enabled: bool,
) -> Result<()> {
    credential_policy::validate_pool_account(credentials, image_pool_enabled)
        .map_err(LocalPoolError::invalid_state)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::local_pool) struct AccountPoolMembership {
    pub in_pool: bool,
    pub image_pool_enabled: bool,
}

impl AccountPoolMembership {
    /// Only an explicit membership action grants the native Images opt-in.
    pub(in crate::local_pool) fn requested(account_id: &str, in_pool: bool) -> Result<Self> {
        let image_pool_enabled = if in_pool {
            let credentials = CredentialStore::from_backend(NativeSecretBackend)
                .require(account_id)
                .map_err(credential_error)?;
            let images_only = credentials.oauth_client_kind()
                == zenith_relay_core::providers::chatgpt::OAuthClientKind::Codex;
            validate_pool_account(&credentials, images_only)?;
            images_only
        } else {
            false
        };
        Ok(Self {
            in_pool,
            image_pool_enabled,
        })
    }

    pub(in crate::local_pool) fn from_record(account: &LocalAccountRecord) -> Self {
        Self {
            in_pool: account.account.in_pool,
            image_pool_enabled: account.image_pool_enabled,
        }
    }

    pub(in crate::local_pool) fn apply_to(self, account: &mut LocalAccountRecord) {
        account.account.in_pool = self.in_pool;
        account.image_pool_enabled = self.image_pool_enabled;
    }
}

pub(in crate::local_pool) fn require_plan_permission(
    credentials: &StoredCodexCredentials,
) -> Result<()> {
    credential_policy::require_plan_permission(credentials).map_err(LocalPoolError::invalid_state)
}

pub fn new_account_record(
    credentials: &StoredCodexCredentials,
    auth_mode: AccountAuthMode,
    models: Vec<String>,
    priority: i32,
    now_ms: u64,
) -> Result<LocalAccountRecord> {
    let provider_account_id = credentials.provider_account_id().ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "ChatGPT credentials do not contain an account id",
        )
    })?;
    let identity_hash = credential_identity_hash(
        credentials.oauth_client_kind(),
        provider_account_id,
        credentials.provider_user_id(),
        credentials.email(),
    );
    let secret_fingerprint = hash(
        credentials
            .agent_identity()
            .map(|agent| agent.private_key())
            .or_else(|| credentials.refresh_token())
            .or_else(|| {
                if credentials.has_oauth() {
                    None
                } else {
                    credentials.id_token()
                }
            })
            .unwrap_or_else(|| credentials.access_token())
            .as_bytes(),
    );
    let identity = AccountIdentity::from_hashed_parts(
        CODEX_SOURCE_ID,
        "chatgpt.com/backend-api/codex",
        &identity_hash,
        &secret_fingerprint,
        "default",
        None,
    )
    .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
    let snapshot = credentials.snapshot();
    let label = snapshot
        .identity
        .clone()
        .unwrap_or_else(|| "ChatGPT account".to_string());
    let auth_state = if credentials.is_agent_identity()
        || credentials.refresh_token().is_some()
        || credentials.is_siwc_identity_only()
    {
        AccountAuthState::Active
    } else {
        AccountAuthState::DegradedAccessOnly
    };
    let mut subscription = Subscription::normalize(SubscriptionInput {
        plan_type: snapshot.plan_type,
        active_until_ms: None,
        forbidden: false,
        observed_at_ms: now_ms,
    });
    subscription.updated_at_ms = None;
    let mut account_record = LocalAccountRecord {
        account: AccountRecord {
            id: credentials.local_account_id().to_string(),
            label,
            identity,
            auth_mode,
            auth_state,
            health: AccountHealthState::Healthy,
            source_id: CODEX_SOURCE_ID.to_string(),
            secret_refs: vec![
                credential_secret_ref(credentials.local_account_id()).map_err(credential_error)?,
            ],
            subscription,
            quota: QuotaSnapshot::default(),
            token_generation: credentials.generation(),
            token_updated_at_ms: Some(credentials.issued_at_ms()),
            tags: BTreeSet::new(),
            enabled: true,
            in_pool: false,
            draining: false,
            created_at_ms: now_ms,
            last_used_at_ms: None,
            last_error_code: None,
        },
        oauth_client_kind: Some(credentials.oauth_client_kind()),
        sign_in_network: None,
        image_pool_enabled: false,
        provider_family: Some("openai".to_string()),
        purchase_cost_micro_usd: None,
        quota_limits: Default::default(),
        recovery: None,
        wire_api: WireApi::Responses,
        models,
        discovered_models: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority,
        weight: 1,
        cooldowns: BTreeMap::new(),
        consecutive_failures: 0,
        client_auth_status: None,
        last_client_login_redirect_at_ms: None,
    };
    account_record.normalize();
    Ok(account_record)
}

pub fn identity_hash(
    provider_account_id: &str,
    provider_user_id: Option<&str>,
    email: Option<&str>,
) -> String {
    let account = provider_account_id.trim().to_ascii_lowercase();
    let user = provider_user_id
        .map(str::trim)
        .filter(|provider_user_id| !provider_user_id.is_empty())
        .map(str::to_ascii_lowercase);
    let email = email
        .map(str::trim)
        .filter(|email_address| !email_address.is_empty())
        .map(str::to_ascii_lowercase);
    let identity_material = match (email, user) {
        (Some(email), _) => format!("account:{account}\0email:{email}"),
        (None, Some(user)) => format!("account:{account}\0user:{user}"),
        (None, None) => format!("account:{account}"),
    };
    hash(identity_material.as_bytes())
}

pub fn credential_identity_hash(
    kind: zenith_relay_core::providers::chatgpt::OAuthClientKind,
    provider_account_id: &str,
    provider_user_id: Option<&str>,
    email: Option<&str>,
) -> String {
    kind.scope_identity_key(&identity_hash(provider_account_id, provider_user_id, email))
}

pub(in crate::local_pool) fn codex_credentials_match(
    credentials: &CredentialStore<NativeSecretBackend>,
    account: &LocalAccountRecord,
    target: &str,
) -> std::result::Result<bool, CredentialError> {
    let Some(stored) = credentials.load(&account.account.id)? else {
        return Ok(false);
    };
    let Some(provider_account_id) = stored.provider_account_id() else {
        return Ok(false);
    };
    Ok(credential_identity_hash(
        stored.oauth_client_kind(),
        provider_account_id,
        stored.provider_user_id(),
        stored.email(),
    ) == target)
}

/// Find the single ChatGPT account for an identity hash.
/// A stored hash wins. Otherwise `matches` compares loaded credentials.
/// Every candidate is still visited, so a later credential error is not hidden
/// by an earlier duplicate.
pub fn find_codex_account<'a, E>(
    accounts: &'a [LocalAccountRecord],
    identity_hash: &str,
    mut matches: impl FnMut(&LocalAccountRecord) -> std::result::Result<bool, E>,
    duplicate: impl Fn() -> E,
) -> std::result::Result<Option<&'a LocalAccountRecord>, E> {
    let direct = accounts
        .iter()
        .filter(|account| {
            account.account.source_id == CODEX_SOURCE_ID
                && account.account.identity.identity_hash == identity_hash
        })
        .collect::<Vec<_>>();
    if direct.len() > 1 {
        return Err(duplicate());
    }
    if let Some(account) = direct.into_iter().next() {
        return Ok(Some(account));
    }

    let mut found = None;
    let mut extra = false;
    for account in accounts {
        if account.account.source_id != CODEX_SOURCE_ID {
            continue;
        }
        if matches(account)? {
            if found.is_some() {
                extra = true;
            } else {
                found = Some(account);
            }
        }
    }
    if extra { Err(duplicate()) } else { Ok(found) }
}

pub fn candidate_health(account: &AccountRecord) -> CandidateHealth {
    account_candidate_health(
        account.auth_state,
        account.health,
        account.subscription.status,
        account.last_error_code.as_deref(),
    )
}

pub fn candidate_quota_with_stale_after(
    quota: &QuotaSnapshot,
    now_ms: u64,
    stale_after_ms: u64,
) -> CandidateQuota {
    CandidateQuota::from_snapshot(quota, now_ms, stale_after_ms)
}

fn hash(secret_bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(secret_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenith_relay_core::{
        accounts::ReauthReason,
        quota::{QuotaWindow, QuotaWindowKind, SubscriptionStatus},
    };

    fn credentials() -> StoredCodexCredentials {
        credentials_for_plan("plus")
    }

    fn credentials_for_plan(plan: &str) -> StoredCodexCredentials {
        StoredCodexCredentials::new(
            "account_local",
            "access-secret".into(),
            Some("refresh-secret".into()),
            Some("id-secret".into()),
            Some(60_000),
            1,
            2,
            Some("private@example.test".into()),
            Some("provider-account".into()),
            None,
            None,
            Some(plan.into()),
            false,
        )
        .unwrap()
    }

    #[test]
    fn free_plan_is_accepted_for_native_and_bps() {
        use zenith_relay_core::providers::chatgpt::OAuthClientKind;
        let native = credentials_for_plan("chatgpt_free_tier");
        let account =
            new_account_record(&native, AccountAuthMode::OAuth, Vec::new(), 0, 1).unwrap();
        assert_eq!(
            account.account.subscription.plan_type.as_deref(),
            Some("free")
        );
        let bps = native.with_oauth_client_kind(OAuthClientKind::ExcelBps);
        let account = new_account_record(&bps, AccountAuthMode::OAuth, Vec::new(), 0, 1).unwrap();
        assert_eq!(
            account.account.subscription.plan_type.as_deref(),
            Some("free")
        );
        assert!(validate_pool_account(&bps, false).is_ok());
    }

    #[test]
    fn codex_pool_restriction_preserves_storage_and_refresh_permission() {
        use zenith_relay_core::providers::chatgpt::OAuthClientKind;
        for plan in ["free", "plus", "pro"] {
            let native = credentials_for_plan(plan);
            assert!(validate_pool_account(&native, false).is_err());
            assert!(validate_pool_account(&native, true).is_ok());
            assert!(require_plan_permission(&native).is_ok());
            assert!(new_account_record(&native, AccountAuthMode::OAuth, Vec::new(), 0, 1).is_ok());
            let bps = native.with_oauth_client_kind(OAuthClientKind::ExcelBps);
            assert!(validate_pool_account(&bps, false).is_ok());
            assert!(validate_pool_account(&bps, true).is_ok());
        }
    }

    #[test]
    fn pool_admission_requires_saved_credentials() {
        let id = format!("synthetic-missing-{}", uuid::Uuid::new_v4().simple());
        let error = AccountPoolMembership::requested(&id, true).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidState);
        assert_eq!(error.message, "stored ChatGPT credentials are missing");
    }

    #[test]
    fn account_record_contains_only_local_ids_and_hashes() {
        let account_record = new_account_record(
            &credentials(),
            AccountAuthMode::OAuth,
            vec!["gpt-test".into()],
            10,
            1,
        )
        .unwrap();
        let serialized = serde_json::to_string(&account_record).unwrap();
        assert_eq!(account_record.account.id, "account_local");
        assert_eq!(account_record.priority, 10);
        assert_eq!(account_record.account.subscription.updated_at_ms, None);
        assert!(!serialized.contains("provider-account"));
        assert!(!serialized.contains("access-secret"));
        assert!(!serialized.contains("refresh-secret"));
        assert!(serialized.contains("p***@e***.test"));
    }

    #[test]
    fn unavailable_account_can_be_saved_without_discovered_models() {
        let mut account_record =
            new_account_record(&credentials(), AccountAuthMode::OAuth, Vec::new(), 0, 1).unwrap();
        account_record.account.health = AccountHealthState::Unhealthy;
        account_record.account.last_error_code = Some("models_unauthorized".into());

        assert!(account_record.models.is_empty());
        assert_eq!(
            candidate_health(&account_record.account),
            CandidateHealth::Unhealthy
        );
    }

    #[test]
    fn team_members_have_distinct_account_identities() {
        let first = identity_hash("shared-team", Some("shared-user"), Some("one@example.test"));
        let second = identity_hash("shared-team", Some("shared-user"), Some("two@example.test"));
        assert_ne!(first, second);
        assert!(!first.contains("shared-team"));
    }

    #[test]
    fn auth_and_subscription_states_are_hard_filters() {
        let mut account_record = new_account_record(
            &credentials(),
            AccountAuthMode::OAuth,
            vec!["gpt-test".into()],
            0,
            1,
        )
        .unwrap();
        account_record.account.auth_state =
            AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
        assert_eq!(
            candidate_health(&account_record.account),
            CandidateHealth::ReauthRequired
        );
        account_record.account.auth_state = AccountAuthState::Active;
        account_record.account.subscription.status = SubscriptionStatus::Forbidden;
        assert_eq!(
            candidate_health(&account_record.account),
            CandidateHealth::Blocked
        );
        account_record.account.subscription.status = SubscriptionStatus::Active;
        account_record.account.auth_state = AccountAuthState::DegradedAccessOnly;
        account_record.account.last_error_code = Some("upstream_unauthorized".into());
        assert_eq!(
            candidate_health(&account_record.account),
            CandidateHealth::Healthy
        );
    }

    #[test]
    fn quota_uses_most_constrained_window_and_becomes_stale() {
        let quota = QuotaSnapshot {
            primary: Some(QuotaWindow {
                kind: QuotaWindowKind::Primary,
                provider_cycle_id: None,
                window_start_ms: None,
                available_basis_points: Some(8_000),
                explicitly_full: None,
                reset_at_ms: None,
                window_minutes: None,
                observed_at_ms: 1,
                full_transition_fingerprint: None,
                exhaustion_transition_fingerprint: None,
            }),
            secondary: Some(QuotaWindow {
                kind: QuotaWindowKind::Secondary,
                provider_cycle_id: None,
                window_start_ms: None,
                available_basis_points: Some(2_000),
                explicitly_full: None,
                reset_at_ms: None,
                window_minutes: None,
                observed_at_ms: 1,
                full_transition_fingerprint: None,
                exhaustion_transition_fingerprint: None,
            }),
            supplemental: Vec::new(),
            limit_reached: false,
            reset_credits_available: None,
            available_credits_micro_units: None,
            provider_credits_available: false,
            provider_credits_unlimited: false,
            provider_credits_observed_at_ms: None,
            direct_balance_micro_usd: None,
            updated_at_ms: Some(1),
            error: None,
        };
        assert_eq!(
            candidate_quota_with_stale_after(&quota, 2, zenith_relay_core::QUOTA_STALE_AFTER_MS),
            CandidateQuota::Available(2_000)
        );
        assert_eq!(
            candidate_quota_with_stale_after(
                &quota,
                zenith_relay_core::QUOTA_STALE_AFTER_MS + 2,
                zenith_relay_core::QUOTA_STALE_AFTER_MS,
            ),
            CandidateQuota::Stale
        );
    }
}
