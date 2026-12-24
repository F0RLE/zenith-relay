use super::*;
use crate::local_pool::{
    accounts::pool_resources::{
        can_monitor_linked_quota, linked_account_connections, linked_credential_facts,
    },
    models::GatewaySettings,
    state::AccountCredentialFacts,
};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};
use zenith_relay_core::accounts::linked_quota::{
    ReaderPriority, read_in_order, reader_priority, uses_linked_quota,
};

fn linked_quota_refresh_order<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
    account_id: &'a str,
    now_ms: u64,
) -> impl Iterator<Item = (&'a str, ReaderPriority)> + 'a {
    let linked = credentials
        .get(account_id)
        .and_then(Option::as_ref)
        .filter(|facts| {
            uses_linked_quota(facts.oauth_client_kind)
                && facts.has_oauth
                && facts.plan_use_enabled
                && zenith_relay_core::providers::access::AuthSwitches::desktop_account(
                    facts.oauth_client_kind,
                )
        });
    settings
        .account_route_group(account_id)
        .filter(|_| {
            linked.is_some_and(|facts| {
                accounts.iter().any(|account| {
                    account.account.id == account_id
                        && account
                            .oauth_client_kind
                            .is_none_or(|issuer| issuer == facts.oauth_client_kind)
                        && account.recovery.is_none()
                        && !account.account.auth_state.requires_fresh_login()
                })
            })
        })
        .into_iter()
        .flat_map(move |group| linked_account_connections(group, account_id, accounts, credentials))
        .filter(|(record, facts)| can_monitor_linked_quota(record, *facts))
        .map(move |(record, facts)| {
            let priority = reader_priority(
                facts.oauth_client_kind,
                &record.account.quota,
                facts.access_only_expiry_ms(),
                now_ms,
            );
            (record.account.id.as_str(), priority)
        })
}

pub(in crate::local_pool) fn inventory_quota_source<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
    account_id: &'a str,
    now_ms: u64,
) -> &'a str {
    // The full inventory also refreshes the other native readers directly.
    linked_quota_refresh_order(settings, accounts, credentials, account_id, now_ms)
        .filter(|(_, (unexpired, ..))| *unexpired)
        .reduce(|current, next| if next.1 > current.1 { next } else { current })
        .map_or(account_id, |(id, _)| id)
}

struct QuotaRefreshTarget {
    account_id: String,
    readers: Vec<String>,
}

impl QuotaRefreshTarget {
    fn manual(
        settings: &GatewaySettings,
        accounts: &[LocalAccountRecord],
        credentials: &HashMap<String, Option<AccountCredentialFacts>>,
        account_id: &str,
        now_ms: u64,
    ) -> Self {
        let mut readers =
            linked_quota_refresh_order(settings, accounts, credentials, account_id, now_ms)
                .collect::<Vec<_>>();
        readers.sort_by_key(|(_, priority)| Reverse(*priority));
        Self {
            account_id: account_id.into(),
            readers: readers.into_iter().map(|(id, _)| id.to_owned()).collect(),
        }
    }

    fn direct(account_id: String) -> Self {
        Self {
            account_id,
            readers: Vec::new(),
        }
    }

    async fn refresh(&self, state: &DesktopState) -> LocalResult<AccountQuotaRefreshResponse> {
        // Cached routing facts choose readers, not authority to use one.
        if !self.readers.is_empty() {
            AccountUse::open(state, &self.account_id, AccountAction::Prepare)?;
        }
        let (first, remaining) = self
            .readers
            .split_first()
            .map_or((self.account_id.as_str(), &[][..]), |(first, rest)| {
                (first.as_str(), rest)
            });
        refresh_quota_in_order(first, remaining, |id| refresh_account_quota_once(state, id)).await
    }
}

fn selected_quota_accounts<'a>(
    store: &'a crate::local_pool::store::LocalPoolStore,
    requested: &[String],
) -> LocalResult<Vec<&'a str>> {
    let mut seen = HashSet::new();
    requested
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .map(|id| {
            store
                .account(id)
                .filter(|record| {
                    record.account.in_pool
                        && !record.account.draining
                        && record.can_monitor_quota()
                        && store.gateway().account_route_is_selected(id)
                })
                .map(|record| record.account.id.as_str())
                .ok_or_else(|| {
                    LocalPoolError::new(ErrorCode::Conflict, "selected pool account changed")
                })
        })
        .collect()
}

pub(super) async fn refresh_quota_batch(
    state: &DesktopState,
    pool_account_ids: Option<&[String]>,
) -> LocalResult<(Vec<String>, Vec<AccountQuotaRefreshItemResult>)> {
    let (account_ids, targets) = {
        let store = state.store()?;
        let account_ids = match pool_account_ids {
            None => store
                .accounts()
                .iter()
                .filter(|account| account.recovery.is_none())
                .map(|account| account.account.id.as_str())
                .collect(),
            Some(requested) => selected_quota_accounts(&store, requested)?,
        };
        let facts = linked_credential_facts(state, &store, account_ids.iter().copied())?;
        let now_ms = current_time_ms();
        let mut seen = HashSet::new();
        let targets = if pool_account_ids.is_some() {
            account_ids
                .iter()
                .map(|id| {
                    QuotaRefreshTarget::manual(
                        store.gateway(),
                        store.accounts(),
                        &facts,
                        id,
                        now_ms,
                    )
                })
                .collect()
        } else {
            account_ids
                .iter()
                .map(|id| {
                    inventory_quota_source(store.gateway(), store.accounts(), &facts, id, now_ms)
                })
                .filter(|id| seen.insert(*id))
                .map(|id| QuotaRefreshTarget::direct(id.into()))
                .collect()
        };
        (
            account_ids.into_iter().map(str::to_owned).collect(),
            targets,
        )
    };
    Ok((account_ids, refresh_account_quotas(state, targets).await))
}

async fn refresh_account_quotas(
    state: &DesktopState,
    targets: Vec<QuotaRefreshTarget>,
) -> Vec<AccountQuotaRefreshItemResult> {
    // Buffered owns the in-flight futures on the heap. An inline join of five
    // full account refreshes makes Tauri's generated command dispatcher exceed
    // the Windows UI thread's stack, even when invoking a different command.
    stream::iter(targets)
        .map(|target| refresh_account_quota_item(state, target))
        .buffered(QUOTA_REFRESH_BATCH_SIZE)
        .collect()
        .await
}

async fn refresh_account_quota_item(
    state: &DesktopState,
    target: QuotaRefreshTarget,
) -> AccountQuotaRefreshItemResult {
    let quota_result = target.refresh(state).await;
    let account_id = target.account_id;
    match quota_result {
        Ok(response) => AccountQuotaRefreshItemResult {
            account_id,
            status: AccountQuotaRefreshStatus::from(&response.quota),
            response: Some(response),
            error: None,
        },
        Err(error) => AccountQuotaRefreshItemResult {
            account_id,
            status: AccountQuotaRefreshStatus::Failed,
            response: None,
            error: Some(error.into()),
        },
    }
}

pub(in crate::local_pool::accounts) async fn refresh_manual_account_quota(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<AccountQuotaRefreshResponse> {
    let target = {
        let store = state.store()?;
        let facts = linked_credential_facts(state, &store, [account_id])?;
        QuotaRefreshTarget::manual(
            store.gateway(),
            store.accounts(),
            &facts,
            account_id,
            current_time_ms(),
        )
    };
    target.refresh(state).await
}

async fn refresh_quota_in_order<'a, F>(
    first: &'a str,
    remaining: &'a [String],
    mut read: impl FnMut(&'a str) -> F,
) -> LocalResult<AccountQuotaRefreshResponse>
where
    F: Future<Output = LocalResult<AccountQuotaRefreshResponse>> + Send,
{
    read_in_order(
        first,
        remaining.iter().map(String::as_str),
        |id| {
            let response = read(id);
            async { response.await.and_then(checked_quota_response) }
        },
        has_reported_quota,
    )
    .await
}

fn has_reported_quota(response: &AccountQuotaRefreshResponse) -> bool {
    let account = &response.account.account;
    account.quota.error.is_none()
        && account.candidate_health().is_eligible()
        && account.quota.has_reported_base_quota()
}

fn checked_quota_response(
    response: AccountQuotaRefreshResponse,
) -> LocalResult<AccountQuotaRefreshResponse> {
    if let AccountQuotaOutcome::Failed { code, .. } = &response.quota {
        return Err(LocalPoolError::new(
            ErrorCode::GatewayUnavailable,
            format!("quota refresh failed: {code}"),
        ));
    }
    Ok(response)
}

/// Reset verification owns its provider read while holding the redemption
/// coordinator; joining a quota job waiting for that coordinator would deadlock.
pub(in crate::local_pool::accounts) async fn verify_reset_account_quota(
    state: &DesktopState,
    fence: &crate::local_pool::store::AccountRefreshFence,
) -> LocalResult<AccountQuotaRefreshResponse> {
    state.store()?.ensure_account_refresh_current(fence)?;
    let scope = AccountRefreshScope::capture(state, &fence.account_id).await?;
    let response = read_account_quota_once(state, &scope, true).await?;
    state.store()?.ensure_account_refresh_current(fence)?;
    Ok(response)
}

pub(crate) async fn prepare_account_credentials(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<PreparedAccountCredentials> {
    let (scope, grant) = AccountUse::open(state, account_id, AccountAction::Prepare)?;
    prepare_for_action(state, &scope, grant).await
}

pub(super) async fn prepare_for_action(
    state: &DesktopState,
    scope: &AccountUse,
    mut stored: StoredCodexCredentials,
) -> LocalResult<PreparedAccountCredentials> {
    let account_id = scope.id();
    let profile_scope = scope.native_profile();
    let native = profile_scope.check(state, &stored).is_ok();
    if native {
        super::profile::sync_for_scope(state, &profile_scope).await?;
        stored = scope.reload(state)?;
    }
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let gateway = state.store()?.gateway().clone();
    let proxy = effective_proxy_config(&gateway, &stored)
        .map_err(|error| LocalPoolError::new(ErrorCode::GatewayUnavailable, error.message))?;
    let auth_state = scope.check(state, &stored)?;
    let authority = state.token_authority();
    authority
        .register_if_newer(
            account_id,
            stored.to_token_set().map_err(credential_local_error)?,
            auth_state,
        )
        .await
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("failed to register account token state: {error}"),
            )
        })?;
    scope.check(state, &stored)?;
    let oauth = Arc::new(
        refresh_client(stored.oauth_client_kind(), proxy.as_ref())
            .map_err(LocalPoolError::invalid_state)?,
    );
    let refresh = account_refresh_adapter(
        state,
        credentials.clone(),
        oauth,
        TOKEN_REFRESH_SKEW_MS,
        Some(scope.fence.clone()),
    )
    .map_err(|_| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "failed to initialize account refresh locks",
        )
    })?;
    let refresh = if scope.preparing_gateway() {
        refresh.for_codex_login(&stored)
    } else {
        refresh
    };
    let persistence = credential_persistence(
        credentials.clone(),
        state.account_metadata_sink(),
        state.transient_root(),
    );
    let now_ms = current_time_ms();
    let prepared = authority
        .prepare_for_host(
            account_id,
            now_ms,
            TOKEN_REFRESH_SKEW_MS,
            Arc::new(refresh),
            Arc::new(persistence),
            zenith_relay_core::accounts::RenewalOrigin::Management,
        )
        .await
        .map_err(|failure| failure.error);
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(zenith_relay_core::accounts::TokenAuthorityError::AccessTokenExpired) => {
            scope.check(state, &stored)?;
            let rejected_tokens = stored.to_token_set().map_err(credential_local_error)?;
            mark_access_only_reauthentication(state, account_id, &rejected_tokens).await?;
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "account access token expired and cannot be refreshed",
            ));
        }
        Err(error) => {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("failed to prepare account credentials: {error}"),
            ));
        }
    };
    let _profile_lock = if native {
        let locks = ProcessAccountLocks::with_config(
            state.transient_root(),
            MANAGED_PROFILE_OBSERVATION_LOCK,
        )
        .map_err(|_| LocalPoolError::invalid_state("profile lock is unavailable"))?;
        match locks.acquire(account_id).await {
            Ok(guard) => Some(guard),
            Err(ProcessLockError::Timeout) => None,
            Err(_) => return Err(LocalPoolError::invalid_state("profile lock is unavailable")),
        }
    } else {
        None
    };
    let current_credentials = scope.check_tokens(state, &prepared.tokens)?;
    if scope.preparing_gateway() {
        super::profile::check_gateway_login(&current_credentials)?;
    }
    let provider_account_id = current_credentials
        .provider_account_id()
        .map(str::to_string)
        .ok_or_else(|| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                "account credentials do not contain a provider account id",
            )
        })?;
    let proxy = effective_proxy_config(&gateway, &current_credentials)
        .map_err(|error| LocalPoolError::new(ErrorCode::GatewayUnavailable, error.message))?;
    let sync_profile =
        _profile_lock.is_some() && profile_scope.check(state, &current_credentials).is_ok();
    let _revision = prepared
        .dispatch_revision()
        .guard()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::Conflict, "account authorization changed"))?;
    if sync_profile {
        super::credentials::sync_codex_profile_bindings(
            state,
            account_id,
            &prepared.tokens,
            &provider_account_id,
        )?;
    }
    drop(_revision);
    Ok(PreparedAccountCredentials {
        oauth_client_kind: current_credentials.oauth_client_kind(),
        token_revision: prepared.dispatch_revision().clone(),
        tokens: prepared.tokens,
        provider_account_id,
        proxy,
    })
}

#[cfg(test)]
mod response_tests {
    use super::*;

    #[tokio::test]
    async fn pool_batch_rejects_parked_accounts_and_deduplicates_members_before_reading() {
        let state = crate::local_pool::refresh::tests::state();
        let mut member = crate::local_pool::refresh::tests::account();
        member.account.in_pool = true;
        let parked = crate::local_pool::refresh::tests::account();
        let id = member.account.id.clone();
        let other = parked.account.id.clone();
        {
            let mut store = state.store().unwrap();
            store.upsert_account(member).unwrap();
            store.upsert_account(parked).unwrap();
            assert_eq!(
                selected_quota_accounts(&store, &[id.clone(), id.clone()]).unwrap(),
                [id.as_str()]
            );
            assert!(selected_quota_accounts(&store, &[id, other]).is_err());
        }
        crate::local_pool::refresh::tests::cleanup(state).await;
    }

    #[tokio::test]
    async fn bulk_quota_refresh_keeps_a_small_future_and_reports_every_failed_account() {
        let root = crate::files::test_temp_root("relay-quota-batch");
        let state = DesktopState::open(root.clone()).unwrap();
        let ids = (0..QUOTA_REFRESH_BATCH_SIZE + 2)
            .map(|index| format!("synthetic-missing-{index}"))
            .collect::<Vec<_>>();
        let targets = ids
            .iter()
            .cloned()
            .map(QuotaRefreshTarget::direct)
            .collect();
        let refresh = refresh_account_quotas(&state, targets);
        // Tauri constructs the command dispatcher on the Windows UI stack.
        assert!(std::mem::size_of_val(&refresh) < 16 * 1024);
        assert!(std::mem::size_of_val(&refresh_quota_batch(&state, None)) < 16 * 1024);

        let results = refresh.await;
        assert_eq!(results.len(), ids.len());
        for (result, id) in results.iter().zip(&ids) {
            assert_eq!(&result.account_id, id);
            assert_eq!(result.status, AccountQuotaRefreshStatus::Failed);
            assert!(result.response.is_none());
            assert!(result.error.is_some());
            assert!(!state.quota_refresh_in_flight(id).unwrap());
        }
        let (accounts, results) = refresh_quota_batch(&state, Some(&[])).await.unwrap();
        assert!(accounts.is_empty() && results.is_empty());
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn linked_quota_uses_the_second_reader_when_the_first_has_no_usable_quota() {
        use zenith_relay_core::providers::chatgpt::parse_codex_usage;

        for (first_usage, first_error, calls) in [
            (Some(100), None, vec!["bps"]),
            (None, None, vec!["bps", "codex"]),
            (
                None,
                Some(error_codes::QUOTA_UNAUTHORIZED),
                vec!["bps", "codex"],
            ),
            (None, Some(error_codes::QUOTA_TIMEOUT), vec!["bps", "codex"]),
        ] {
            let mut checked = Vec::new();
            let result = refresh_quota_in_order("bps", &["codex".into()], |id| {
                checked.push(id.to_string());
                let mut account = crate::local_pool::refresh::tests::account();
                account.account.id = id.into();
                if let Some(used_percent) = if id == "bps" { first_usage } else { Some(25) } {
                    let body = serde_json::json!({
                        "rate_limit": {"primary_window": {"used_percent": used_percent}},
                    });
                    account.account.quota = parse_codex_usage(body.to_string().as_bytes(), 10_000)
                        .unwrap()
                        .quota
                        .normalize(&account.account.quota)
                        .unwrap()
                        .0;
                }
                std::future::ready(Ok(AccountQuotaRefreshResponse {
                    account,
                    quota: match first_error.filter(|_| id == "bps") {
                        Some(code) => AccountQuotaOutcome::Failed {
                            code: code.into(),
                            retryable: code == error_codes::QUOTA_TIMEOUT,
                        },
                        None => AccountQuotaOutcome::Updated {
                            transitions: vec![],
                            exhaustion_transitions: vec![],
                        },
                    },
                }))
            })
            .await
            .unwrap();
            assert_eq!(checked, calls);
            assert_eq!(result.account.account.id, *calls.last().unwrap());
        }
    }

    #[test]
    fn failed_observation_cannot_complete_a_manual_refresh_successfully() {
        for outcome in [
            AccountQuotaOutcome::Failed {
                code: "quota_transport".into(),
                retryable: true,
            },
            AccountQuotaOutcome::Failed {
                code: "quota_unauthorized".into(),
                retryable: false,
            },
            AccountQuotaOutcome::Updated {
                transitions: vec![],
                exhaustion_transitions: vec![],
            },
            AccountQuotaOutcome::Skipped,
        ] {
            let failed = matches!(outcome, AccountQuotaOutcome::Failed { .. });
            let status = AccountQuotaRefreshStatus::from(&outcome);
            assert_eq!(status == AccountQuotaRefreshStatus::Failed, failed);
            assert_eq!(
                status == AccountQuotaRefreshStatus::Skipped,
                matches!(outcome, AccountQuotaOutcome::Skipped)
            );
            let response = AccountQuotaRefreshResponse {
                account: crate::local_pool::refresh::tests::account(),
                quota: outcome,
            };
            assert_eq!(checked_quota_response(response).is_err(), failed);
        }
    }

    #[test]
    fn card_refresh_distinguishes_discovery_from_a_skipped_quota() {
        let json = serde_json::to_value(AccountCardRefreshResponse {
            observation: AccountQuotaRefreshResponse {
                account: crate::local_pool::refresh::tests::account(),
                quota: AccountQuotaOutcome::Skipped,
            },
            models_updated: true,
        })
        .unwrap();
        assert_eq!(json["quota"]["status"], "skipped");
        assert_eq!(json["modelsUpdated"], true);
    }

    #[test]
    fn refresh_ipc_keeps_both_exhaustion_fields_in_sync() {
        use zenith_relay_core::quota::{QuotaTransition, QuotaWindowKind};

        let mut response = AccountQuotaRefreshResponse {
            account: crate::local_pool::refresh::tests::account(),
            quota: AccountQuotaOutcome::Updated {
                transitions: vec![],
                exhaustion_transitions: vec![QuotaTransition {
                    window_kind: QuotaWindowKind::Secondary,
                    fingerprint: "synthetic-edge".into(),
                    transitioned_at_ms: 20,
                }],
            },
        };
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["quota"]["status"], "updated");
        assert_eq!(json["exhaustionTransitions"].as_array().unwrap().len(), 1);
        assert_eq!(
            json["exhaustionTransitions"],
            json["quota"]["exhaustion_transitions"]
        );

        response.quota = AccountQuotaOutcome::Updated {
            transitions: vec![],
            exhaustion_transitions: vec![],
        };
        let json = serde_json::to_value(&response).unwrap();
        assert!(json.get("exhaustionTransitions").is_none());
        assert!(json["quota"].get("exhaustion_transitions").is_none());
    }
}
