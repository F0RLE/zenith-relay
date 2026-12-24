use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{ProcessAccountLocks, ProcessLockConfig},
        credentials::{
            CredentialStore, StoredCodexCredentials, credential_local_error as credential_error,
        },
        mutations::rollback::{AccountRecordCommit, AccountWriteRollback},
        oauth_flow::{OAuthFlowFailureReason, OAuthFlowProgress, OAuthFlowStage},
        proxy::{effective_proxy_config, proxy_timezone},
        quota_refresh::{
            AccountQuotaOutcome, register_and_read_authorization, sync_account_profile_bindings,
        },
        records::new_account_record,
    },
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::{LocalAccountRecord, SignInNetwork},
    state::DesktopState,
};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use zenith_relay_core::{
    ProxyConfig,
    accounts::AccountAuthMode,
    providers::chatgpt::{
        AccountModelsClient, CodexQuotaClient, ModelDiscoveryFailure, OAuthClientKind,
        connector::{credentials::next_credential_generation, observations},
    },
    providers::connectors::AccountAction,
};

use super::account::{apply_sign_in_catalog, find_existing_account, preserve_existing_settings};
use super::checkpoint::{
    OAuthCompletionCheckpoint, completion_checkpoint, restore_completion_checkpoint,
};
use super::flow::flow_error;

struct PreparedOAuthCompletion {
    now_ms: u64,
    sign_in_proxy_url: Option<String>,
    checkpoint: OAuthCompletionCheckpoint,
    encoded_checkpoint: String,
    had_existing: bool,
    credentials: StoredCodexCredentials,
    account_record: LocalAccountRecord,
    model_read: Result<Vec<String>, ModelDiscoveryFailure>,
    local_account_id: String,
    account_hash: String,
    quota_reset_delay: Option<u64>,
}

pub(super) async fn complete_oauth(
    login_id: &str,
    state: &DesktopState,
) -> LocalResult<LocalAccountRecord> {
    let flow = state.oauth_flow();
    let mut progress = OAuthFlowProgress::new();
    flow.report_diagnostic(login_id, progress.diagnostic(None));
    let result = async {
        let prepared = prepare_oauth_completion(login_id, state, &mut progress).await?;
        flow.advance_diagnostic(login_id, &mut progress, OAuthFlowStage::Saving);
        commit_oauth_completion(login_id, state, prepared, &progress).await
    }
    .await;
    // Only the window's draft lease may discard uncommitted storage on
    // close. A failed save alone does not prove ownership of a directory.
    if let Err(error) = &result {
        let reason = match error.code {
            ErrorCode::SecretStoreUnavailable => OAuthFlowFailureReason::StorageUnavailable,
            ErrorCode::Conflict => OAuthFlowFailureReason::Conflict,
            ErrorCode::RecoveryRequired => OAuthFlowFailureReason::RecoveryRequired,
            _ => match progress.stage() {
                OAuthFlowStage::Callback => OAuthFlowFailureReason::CallbackInvalid,
                OAuthFlowStage::TokenExchange => OAuthFlowFailureReason::TokenExchangeFailed,
                OAuthFlowStage::IdentityValidation => OAuthFlowFailureReason::IdentityInvalid,
                OAuthFlowStage::Saving => OAuthFlowFailureReason::SaveFailed,
            },
        };
        let diagnostic = progress.diagnostic(Some(reason));
        let mut fields = vec![
            ("login", crate::diagnostics::hash_identifier(login_id)),
            ("stage", format!("{:?}", diagnostic.stage)),
            ("reason", format!("{reason:?}")),
            ("elapsed_ms", diagnostic.elapsed_ms.to_string()),
        ];
        // Only the token exchange adapter supplies a closed provider code here.
        if progress.stage() == OAuthFlowStage::TokenExchange
            && let Some(details) = &error.diagnostic
        {
            if let Some(status) = details.status {
                fields.push(("http_status", status.to_string()));
            }
            if let Some(code) = &details.reason {
                fields.push(("provider_code", code.clone()));
            }
        }
        crate::diagnostics::record_operation("oauth", "stage_failed", &fields);
        flow.report_diagnostic(login_id, diagnostic);
    }
    result
}

async fn prepare_oauth_completion(
    login_id: &str,
    state: &DesktopState,
    progress: &mut OAuthFlowProgress,
) -> LocalResult<PreparedOAuthCompletion> {
    let login_hash = crate::diagnostics::hash_identifier(login_id);
    crate::diagnostics::breadcrumb(
        "oauth",
        "completion_checkpoint",
        &[("login", login_hash.clone())],
    );
    let flow = state.oauth_flow();
    let now_ms = super::super::current_time_ms();
    let settings = state.store()?.gateway().clone();
    let start = flow.status(login_id).map_err(flow_error)?;
    let route = super::SignInRoute::for_attempt(state, &start)?;
    let (checkpoint, encoded_checkpoint, target_account_id) =
        completion_checkpoint(&flow, login_id, now_ms, route.proxy.as_ref(), progress).await?;
    let old_accounts = current_accounts(state)?;
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    let existing = if let Some(target_account_id) = target_account_id.as_deref() {
        let target = old_accounts
            .iter()
            .find(|account| account.account.id == target_account_id)
            .ok_or_else(|| {
                LocalPoolError::new(ErrorCode::NotFound, "OAuth target account was not found")
            })?;
        let target_credentials = credential_store
            .load(target_account_id)
            .map_err(credential_error)?;
        if !checkpoint.matches_saved_account(target, target_credentials.as_ref()) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "OAuth account does not match the selected local account",
            ));
        }
        Some(target)
    } else {
        find_existing_account(&old_accounts, &checkpoint, |id| {
            credential_store.load(id).map_err(credential_error)
        })?
    };
    if existing.is_some_and(|record| record.recovery.is_some()) {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "OAuth target account requires local recovery before use",
        ));
    }
    let local_account_id = existing
        .map(|account| account.account.id.clone())
        .unwrap_or_else(|| completion_account_id(&start));
    let account_hash = crate::diagnostics::hash_identifier(&local_account_id);
    let previous_credentials = credential_store
        .load(&local_account_id)
        .map_err(credential_error)?;
    if let Some(binding) = &checkpoint.device_binding {
        binding.check_current(state, previous_credentials.as_ref())?;
    }
    let generation = next_credential_generation(
        existing.map(|record| &record.account),
        previous_credentials.as_ref(),
    );
    let mut credentials = checkpoint
        .to_credentials(&local_account_id, generation)
        .map_err(credential_error)?;
    if let Some(previous_credentials) = previous_credentials.as_ref() {
        credentials = inherit_session_material(credentials, previous_credentials)?;
    } else if existing.is_some() && start.notes_account_id.is_some() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "The saved method's network settings are unavailable. Sign in on its original card.",
        ));
    } else if let Some(source) = start.notes_account_id.as_deref() {
        credentials = route.inherit(credentials, |candidate| {
            let mut record =
                new_account_record(candidate, AccountAuthMode::OAuth, Vec::new(), 0, now_ms)?;
            record.account.identity.identity_hash = checkpoint.identity_hash();
            super::super::account_routes::verify_route_source(
                &settings,
                &old_accounts,
                source,
                &record,
                candidate,
                |id| credential_store.require(id).map_err(credential_error),
            )
        })?;
    }
    // Discovering a previously saved method from another card is not permission
    // to replace that method's own network settings.
    let sign_in_proxy_url = route
        .explicit_url(existing.is_some() && start.notes_account_id.is_some())
        .map(str::to_owned);
    credentials = with_sign_in_proxy(credentials, sign_in_proxy_url.as_deref())?;
    let proxy = effective_proxy_config(&settings, &credentials)?;
    let mut account_record =
        new_account_record(&credentials, AccountAuthMode::OAuth, Vec::new(), 0, now_ms)?;
    let device_identity = zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
        &browser_profile_id(&start),
    );
    account_record.account.identity.identity_hash = checkpoint.identity_hash();
    account_record.sign_in_network =
        flow.callback_proxy_hint(login_id)
            .ok()
            .flatten()
            .map(|hint| SignInNetwork {
                from_file: false,
                hint,
            });
    if let Some(active_until_ms) = checkpoint.subscription_active_until_ms {
        account_record.account.subscription = zenith_relay_core::quota::Subscription::normalize(
            zenith_relay_core::quota::SubscriptionInput {
                plan_type: account_record.account.subscription.plan_type.clone(),
                active_until_ms: Some(active_until_ms),
                forbidden: false,
                observed_at_ms: now_ms,
            },
        );
    }
    if let Some(existing) = existing {
        account_record.account.quota = existing.account.quota.clone();
        preserve_existing_settings(&mut account_record, existing);
    }
    // Discover with the new credentials' plan hint, not the previous record's
    // potentially stale subscription. Fresh quota still gates the durable commit.
    let can_discover = account_record
        .authorize_grant(&credentials, AccountAction::ReadModels)
        .is_ok();
    let (quota_outcome, model_read) = tokio::join!(
        refresh_sign_in_quota(
            device_identity.clone(),
            &mut account_record,
            &credentials,
            proxy.as_ref(),
            &checkpoint,
            now_ms,
            std::time::Duration::from_secs(settings.quota_request_timeout_seconds),
        ),
        discover_sign_in_models(
            device_identity,
            proxy.as_ref(),
            &credentials,
            &checkpoint.provider_account_id,
            now_ms,
            can_discover,
        ),
    );
    let model_read = model_read?;
    crate::diagnostics::breadcrumb(
        "oauth",
        "initial_probes_complete",
        &[
            ("login", login_hash),
            (
                "models_found",
                model_read.as_ref().map_or(0, Vec::len).to_string(),
            ),
            ("model_issue", model_read.is_err().to_string()),
        ],
    );
    let quota_reset_delay = crate::local_pool::refresh::reset_due_delay(
        &account_record.account,
        &quota_outcome,
        now_ms,
    );
    let had_existing = existing.is_some();
    Ok(PreparedOAuthCompletion {
        now_ms,
        sign_in_proxy_url,
        checkpoint,
        encoded_checkpoint,
        had_existing,
        credentials,
        account_record,
        model_read,
        local_account_id,
        account_hash,
        quota_reset_delay,
    })
}

async fn discover_sign_in_models(
    device_identity: zenith_relay_core::providers::chatgpt::AccountDeviceIdentity,
    proxy: Option<&ProxyConfig>,
    credentials: &StoredCodexCredentials,
    provider_account_id: &str,
    now_ms: u64,
    can_discover: bool,
) -> LocalResult<Result<Vec<String>, ModelDiscoveryFailure>> {
    if !can_discover {
        return Ok(Ok(Vec::new()));
    }
    let client_version = zenith_relay_core::providers::chatgpt::configured_codex_client_version();
    let result = match AccountModelsClient::new_with_proxy(proxy) {
        Ok(client) => {
            client
                .with_account_device_identity(device_identity)
                .with_oauth_client_kind(credentials.oauth_client_kind())
                .discover_authorized(
                    credentials
                        .authorization(now_ms)
                        .map_err(credential_error)?,
                    provider_account_id,
                    &client_version,
                )
                .await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = &result {
        crate::local_pool::accounts::model_probe::record_failure(
            credentials.local_account_id(),
            credentials.oauth_client_kind(),
            proxy.is_some(),
            error,
        );
    }
    Ok(result)
}

async fn refresh_sign_in_quota(
    device_identity: zenith_relay_core::providers::chatgpt::AccountDeviceIdentity,
    account_record: &mut LocalAccountRecord,
    credentials: &StoredCodexCredentials,
    proxy: Option<&ProxyConfig>,
    checkpoint: &OAuthCompletionCheckpoint,
    now_ms: u64,
    timeout: std::time::Duration,
) -> AccountQuotaOutcome {
    if account_record
        .authorize_grant(credentials, AccountAction::ReadQuota)
        .is_err()
    {
        return AccountQuotaOutcome::Skipped;
    }
    let quota_result = match CodexQuotaClient::new_with_proxy_and_timeout(proxy, timeout) {
        Ok(quota) => {
            quota
                .with_account_device_identity(device_identity)
                .with_proxy_timezone(proxy_timezone(proxy))
                .refresh_data_with_subscription(
                    &checkpoint.access_token,
                    &checkpoint.provider_account_id,
                    now_ms,
                    &account_record.account.subscription,
                    true,
                )
                .await
        }
        Err(error) => Err(error),
    };
    observations::apply_quota_result(&mut account_record.account, quota_result, now_ms)
}

/// Logical profile of the card. It is not the WebView2 storage key: methods
/// sharing a card still have independent cookies and site data.
pub(super) fn browser_profile_id(start: &super::OAuthFlowStart) -> String {
    start
        .device_profile_id
        .clone()
        .or_else(|| start.target_account_id.clone())
        // Compatibility with a pending snapshot written before card profiles.
        .unwrap_or_else(|| local_account_id_for_attempt(&start.login_id))
}

/// Reserve a separate connection (and WebView2 storage) before linking a
/// method. Reopening the same attempt must reuse that reservation.
pub(super) fn completion_account_id(start: &super::OAuthFlowStart) -> String {
    start
        .target_account_id
        .clone()
        .or_else(|| {
            start
                .device_profile_id
                .clone()
                .filter(|_| start.notes_account_id.is_none())
        })
        .unwrap_or_else(|| local_account_id_for_attempt(&start.login_id))
}

pub(super) fn local_account_id_for_attempt(login_id: &str) -> String {
    let digest = Sha256::digest(
        [
            b"zenith-relay/oauth-local-account/v1\0".as_slice(),
            login_id.as_bytes(),
        ]
        .concat(),
    );
    let mut id = [0_u8; 16];
    id.copy_from_slice(&digest[..16]);
    id[6] = (id[6] & 0x0f) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
    format!("account_{}", Uuid::from_bytes(id).simple())
}

async fn commit_oauth_completion(
    login_id: &str,
    state: &DesktopState,
    prepared: PreparedOAuthCompletion,
    progress: &OAuthFlowProgress,
) -> LocalResult<LocalAccountRecord> {
    let PreparedOAuthCompletion {
        now_ms,
        sign_in_proxy_url,
        checkpoint,
        encoded_checkpoint,
        had_existing,
        credentials,
        mut account_record,
        model_read,
        local_account_id,
        account_hash,
        quota_reset_delay,
    } = prepared;
    let flow = state.oauth_flow();
    let start = flow.status(login_id).map_err(flow_error)?;
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    // OAuth exchange and initial probes can take long enough for a background
    // refresh or a desktop-profile synchronization to rotate the same
    // account. Serialize only the final durable credential write, then derive
    // its generation from the fresh snapshot while holding the shared lock.
    // Do not await TokenAuthority while holding this lock: its refresh adapter
    // deliberately acquires the locks in the opposite order.
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .map_err(|_| {
                LocalPoolError::new(
                    ErrorCode::InvalidState,
                    "OAuth credential lock is unavailable",
                )
            })?;
    let commit_guard = locks.acquire(&local_account_id).await.map_err(|_| {
        LocalPoolError::new(
            ErrorCode::Conflict,
            "account credentials are being refreshed",
        )
    })?;
    let commit_previous_credentials = credential_store
        .load(&local_account_id)
        .map_err(credential_error)?;
    if !zenith_relay_core::providers::access::AuthSwitches::desktop_account(checkpoint.client_kind)
        || commit_previous_credentials
            .as_ref()
            .is_some_and(|previous| previous.oauth_client_kind() != checkpoint.client_kind)
    {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "sign-in method changed",
        ));
    }
    if let Some(binding) = &checkpoint.device_binding {
        binding.check_current(state, commit_previous_credentials.as_ref())?;
    }
    let (commit_previous_account, previous_group) = {
        let store = state.store()?;
        (
            store.account(&local_account_id).cloned(),
            store
                .gateway()
                .account_route_group(&local_account_id)
                .cloned(),
        )
    };
    let identity_changed = match commit_previous_account.as_ref() {
        Some(account) => {
            account.recovery.is_some()
                || !checkpoint.matches_saved_account(account, commit_previous_credentials.as_ref())
        }
        None => had_existing || commit_previous_credentials.is_some(),
    };
    if identity_changed {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "OAuth target account changed while completing sign-in",
        ));
    }
    let generation = next_credential_generation(
        commit_previous_account
            .as_ref()
            .map(|record| &record.account),
        commit_previous_credentials.as_ref(),
    );
    let mut committed_credentials = inherit_session_material(
        checkpoint
            .to_credentials(&local_account_id, generation)
            .map_err(credential_error)?,
        &credentials,
    )?;
    if let Some(previous) = commit_previous_credentials.as_ref() {
        committed_credentials = inherit_session_material(committed_credentials, previous)?;
    }
    let committed_credentials =
        with_sign_in_proxy(committed_credentials, sign_in_proxy_url.as_deref())?;
    if let Some(previous_account_snapshot) = commit_previous_account.as_ref() {
        preserve_existing_settings(&mut account_record, previous_account_snapshot);
    }
    apply_sign_in_catalog(
        &mut account_record,
        commit_previous_account.as_ref(),
        committed_credentials.oauth_client_kind(),
        model_read,
    );
    account_record
        .account
        .set_token_version(committed_credentials.token_version());
    let authority_tokens = committed_credentials
        .has_oauth()
        .then(|| committed_credentials.to_token_set())
        .transpose()
        .map_err(credential_error)?;
    // A replaced login may change the provider principal while an old
    // request is waiting to send. Fence that account before committing the
    // credential and keep it closed through publication or restore.
    let runtime = state.gateway.runtime().await;
    let dispatch_fences = super::super::fence_runtime_candidates(
        runtime.as_deref(),
        std::slice::from_ref(&local_account_id),
        &[],
    );
    // Pin the card before the final route check. Publication may take time:
    // it must not mint fresh evidence for a newer card or extend the deadline.
    let anchor = if let Some(id) = start.notes_account_id.as_deref() {
        let purpose = if flow.quota_owner(login_id).map_err(flow_error)?.is_some() {
            super::AuthPurpose::ReadQuota
        } else {
            super::AuthPurpose::Attach
        };
        let store = state.store()?;
        let version = store
            .account(id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::Conflict, "Sign-in card changed"))?
            .account
            .token_version();
        Some(super::super::account_routes::CardAnchor {
            source: id,
            version,
            peer: super::super::account_routes::card_peer(store.gateway(), id).and_then(|peer| {
                Some((
                    peer.to_owned(),
                    store.account(peer)?.account.token_version(),
                ))
            }),
            purpose,
            completed: std::time::Instant::now(),
        })
    } else {
        None
    };
    super::SignInRoute::for_attempt(state, &start)?;
    state
        .store()?
        .invalidate_account_refresh(&[&local_account_id])?;
    credential_store
        .save(&committed_credentials)
        .map_err(credential_error)?;
    crate::diagnostics::breadcrumb(
        "oauth",
        "credentials_committed",
        &[("account", account_hash.clone())],
    );
    let rollback = AccountWriteRollback {
        previous_credentials: commit_previous_credentials.as_ref(),
        previous_record: commit_previous_account.as_ref(),
        attempted_credentials: &committed_credentials,
        attempted_record: &account_record,
    };
    let account_write = state
        .store()
        .and_then(|mut store| store.upsert_account(account_record.clone()));
    if let Err(error) = account_write {
        let restored = rollback.restore_if_current(
            state,
            &credential_store,
            AccountRecordCommit::PossiblyPartial,
        );
        drop(commit_guard);
        return Err(match restored {
            Ok(true) => error,
            Ok(false) => {
                super::super::fail_closed(
                    state,
                    "OAuth completion was superseded before runtime synchronization".into(),
                )
                .await
            }
            Err(_) => {
                super::super::fail_closed(
                    state,
                    "OAuth completion could not restore the previous account state".into(),
                )
                .await
            }
        });
    }

    // Keep the managed ChatGPT profile in lockstep with the committed OAuth
    // snapshot while the account lock is still held. Otherwise the profile
    // observer can read the old desktop token after re-authentication, assign
    // it a newer generation, and overwrite the newly committed token.
    if let Err(error) = authority_tokens.as_ref().map_or(Ok(()), |tokens| {
        sync_account_profile_bindings(
            state,
            &local_account_id,
            tokens,
            &checkpoint.provider_account_id,
        )
    }) {
        let profiles_restored = match commit_previous_credentials.as_ref() {
            Some(previous_credentials) => previous_credentials
                .to_token_set()
                .map(|tokens| {
                    sync_account_profile_bindings(
                        state,
                        &local_account_id,
                        &tokens,
                        &checkpoint.provider_account_id,
                    )
                    .is_ok()
                })
                .unwrap_or(false),
            // A newly created account has no managed profile binding yet.
            None => true,
        };
        let restored =
            rollback.restore_if_current(state, &credential_store, AccountRecordCommit::Committed);
        drop(commit_guard);
        return Err(match (profiles_restored, restored) {
            (true, Ok(true)) => error,
            _ => {
                super::super::fail_closed(
                    state,
                    "OAuth completion could not restore the previous account and profile state"
                        .into(),
                )
                .await
            }
        });
    }
    #[cfg(windows)]
    if start.target_account_id.is_none() && completion_account_id(&start) == local_account_id {
        super::window::private_profile::PrivateProfile::retain(&local_account_id);
    }
    if authority_tokens.is_none() {
        // A successful identity-only reauthorization replaces the old grant;
        // it must not leave the previous login usable in the runtime authority.
        state.token_authority().remove(&local_account_id);
    }
    drop(commit_guard);

    let mut current_login = false;
    if let Some(authority_tokens) = authority_tokens {
        let authorization = register_and_read_authorization(
            state,
            &local_account_id,
            authority_tokens.clone(),
            account_record.account.auth_state,
            "failed to register OAuth account credentials",
            "OAuth account authorization disappeared",
        )
        .await?;
        let authority_state_changed = authorization.tokens != authority_tokens
            || authorization.auth_state != account_record.account.auth_state;
        current_login = !authority_state_changed;
        if authority_state_changed
            && reconcile_completion_authority(
                state,
                &local_account_id,
                &account_record,
                &authorization,
            )
            .is_err()
        {
            return Err(super::super::fail_closed(
                state,
                "newer OAuth account state could not be persisted".to_string(),
            )
            .await);
        }
    }
    // The OAuth credentials are committed at this point. Runtime failures must
    // not restore a stale account snapshot over a later refresh/login; retry
    // the current state without a data rollback instead.
    let publication = if current_login
        && let (Some(previous), Some(saved), Some(runtime)) = (
            commit_previous_account.as_ref(),
            commit_previous_credentials.as_ref(),
            runtime.as_ref(),
        )
        && publication::same_route(previous, &account_record, saved, &committed_credentials)
        && let Some(mode) = publication::publish(
            state,
            runtime,
            &account_record,
            previous_group.as_ref(),
            !dispatch_fences.is_empty(),
        )
        .await
    {
        mode
    } else {
        super::super::restart_or_rollback(state, || Ok(())).await?;
        if runtime.is_some() {
            "runtime_replacement"
        } else {
            "offline"
        }
    };
    drop(dispatch_fences);
    state.sync_account_quota_refresh(
        &local_account_id,
        now_ms.saturating_add(quota_reset_delay.unwrap_or(15 * 60_000)),
    )?;
    flow.report_diagnostic(login_id, progress.diagnostic(None));
    if let Err(error) = flow.complete(login_id).await.map_err(flow_error) {
        // Keep registrations derived from committed credentials/current state.
        state.store()?.notify_refresh_changed();
        let checkpoint_restored =
            restore_completion_checkpoint(&checkpoint.login_id, &encoded_checkpoint).is_ok();
        let error = if checkpoint_restored {
            error
        } else {
            LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "OAuth completion rollback could not restore pending state",
            )
        };
        return Err(error);
    }
    // The renderer attaches the connection in the next command. Only an
    // actual, still-current OAuth completion can authorize that handoff.
    super::super::account_routes::remember_card_sign_in(
        state,
        anchor.filter(|_| current_login),
        &account_record,
    );
    crate::diagnostics::record_operation(
        "oauth",
        "completed",
        &[
            ("account", account_hash),
            ("publication", publication.into()),
        ],
    );
    Ok(account_record)
}

fn inherit_session_material(
    mut credentials: StoredCodexCredentials,
    template: &StoredCodexCredentials,
) -> LocalResult<StoredCodexCredentials> {
    if credentials.oauth_client_kind() != template.oauth_client_kind() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "OAuth client does not match the existing account",
        ));
    }
    credentials = credentials.inherit_login_notes_from(template);
    credentials = credentials
        .with_proxy_route(
            template.proxy_url().map(str::to_string),
            template.bypass_common_proxy(),
        )
        .map_err(credential_error)?;
    if let Some(agent_identity) = template.agent_identity() {
        credentials = credentials.with_agent_identity(agent_identity.clone());
    }
    if let Some(headers) = template.basis_points_headers() {
        credentials = credentials
            .with_basis_points_headers(Some(headers.clone()))
            .map_err(credential_error)?;
    }
    Ok(credentials)
}

fn with_sign_in_proxy(
    credentials: StoredCodexCredentials,
    proxy_url: Option<&str>,
) -> LocalResult<StoredCodexCredentials> {
    match proxy_url {
        Some(url) => credentials
            .with_proxy_url(Some(url.to_string()))
            .map_err(credential_error),
        None => Ok(credentials),
    }
}

mod publication;
mod saved_state;

pub(super) use saved_state::{current_accounts, reconcile_completion_authority};

/// Skip the external exchange and provider probes, not the Desktop handoff.
#[cfg(test)]
pub(in crate::local_pool::commands) async fn commit_synthetic_card_login(
    state: &DesktopState,
    source: &str,
    grant: &StoredCodexCredentials,
    quota_only: bool,
) -> LocalAccountRecord {
    let _setup = state.setup_guard().await;
    let route = super::SignInRoute::resolve(state, Some(source), None).unwrap();
    let kind = grant.oauth_client_kind();
    let quota_owner = quota_only.then_some(source);
    let client = super::CodexOAuthClient::new_with_proxy_for_kind(kind, None).unwrap();
    let start = state
        .oauth_flow()
        .start_scoped(
            &client,
            super::SignInScope {
                target_account_id: None,
                sign_in_proxy_id: None,
                notes_account_id: Some(source),
                route_digest: route
                    .binding(state, kind, None, Some(source), quota_owner, None)
                    .unwrap(),
                quota_owner,
                device_profile_id: super::route::device_profile_id(state, None, Some(source))
                    .unwrap()
                    .as_deref(),
            },
        )
        .await
        .unwrap();
    let now_ms = super::super::current_time_ms();
    let mut checkpoint = super::tests::native_checkpoint(
        grant.provider_account_id().unwrap(),
        grant.provider_user_id(),
        grant.email().unwrap(),
    );
    checkpoint.login_id.clone_from(&start.login_id);
    checkpoint.client_kind = kind;
    checkpoint.issued_at_ms = now_ms;
    checkpoint.expires_at_ms = Some(now_ms + 3_600_000);
    checkpoint.id_token = grant.id_token().map(str::to_owned);
    let accounts = current_accounts(state).unwrap();
    let saved = CredentialStore::from_backend(NativeSecretBackend);
    let existing = find_existing_account(&accounts, &checkpoint, |id| {
        saved.load(id).map_err(credential_error)
    })
    .unwrap()
    .unwrap();
    let local_account_id = existing.account.id.clone();
    let credentials = checkpoint
        .to_credentials(&local_account_id, grant.generation() + 1)
        .unwrap();
    let prepared = PreparedOAuthCompletion {
        now_ms,
        sign_in_proxy_url: None,
        encoded_checkpoint: super::checkpoint::encode_completion_checkpoint(&checkpoint).unwrap(),
        checkpoint,
        had_existing: true,
        account_record: new_account_record(&credentials, AccountAuthMode::OAuth, vec![], 0, now_ms)
            .unwrap(),
        credentials,
        model_read: Ok(existing.models.clone()),
        account_hash: crate::diagnostics::hash_identifier(&local_account_id),
        local_account_id,
        quota_reset_delay: None,
    };
    commit_oauth_completion(&start.login_id, state, prepared, &OAuthFlowProgress::new())
        .await
        .unwrap()
}
