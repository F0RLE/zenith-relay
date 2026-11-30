use super::*;
use crate::local_pool::{
    accounts::{
        pool_resources::{linked_credential_facts, linked_quota_connections},
        records::candidate_health,
    },
    models::GatewaySettings,
    state::AccountCredentialFacts,
};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
};
use zenith_relay_core::providers::chatgpt::OAuthClientKind;

type QuotaSourcePriority = (bool, bool, bool, u64);

fn linked_quota_refresh_order<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
    account_id: &'a str,
    now_ms: u64,
) -> impl Iterator<Item = (&'a str, QuotaSourcePriority)> + 'a {
    let siwc = credentials
        .get(account_id)
        .and_then(Option::as_ref)
        .is_some_and(|facts| facts.oauth_client_kind == OAuthClientKind::Siwc);
    settings
        .account_route_group(account_id)
        .filter(|_| {
            siwc && accounts.iter().any(|account| {
                account.account.id == account_id
                    && account.recovery.is_none()
                    && !account.account.auth_state.requires_fresh_login()
            })
        })
        .into_iter()
        .flat_map(move |group| linked_quota_connections(group, account_id, accounts, credentials))
        .map(move |(record, facts)| {
            let quota = &record.account.quota;
            let oldest_window = quota
                .standard_windows()
                .map(|window| window.observed_at_ms)
                .min()
                .unwrap_or(0);
            let priority = (
                facts
                    .access_only_expiry_ms()
                    .is_none_or(|expiry| expiry > now_ms),
                facts.oauth_client_kind == OAuthClientKind::ExcelBps,
                quota.error.is_none(),
                oldest_window,
            );
            (record.account.id.as_str(), priority)
        })
}

pub(in crate::local_pool) fn quota_refresh_source(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    account_id: &str,
) -> String {
    linked_quota_refresh_order(
        settings,
        accounts,
        credentials,
        account_id,
        current_time_ms(),
    )
    .filter(|(_, (unexpired, ..))| *unexpired)
    .reduce(|current, next| if next.1 > current.1 { next } else { current })
    .map_or(account_id, |(source, _)| source)
    .to_string()
}

pub(in crate::local_pool::accounts) fn quota_refresh_targets(
    state: &DesktopState,
    account_ids: &[String],
) -> LocalResult<Vec<String>> {
    let store = state.store()?;
    let facts = linked_credential_facts(state, &store, account_ids.iter().map(String::as_str))?;
    let mut seen = BTreeSet::new();
    Ok(account_ids
        .iter()
        .map(|id| quota_refresh_source(store.gateway(), store.accounts(), &facts, id))
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

pub(in crate::local_pool::accounts) async fn refresh_account_quotas(
    state: &DesktopState,
    account_ids: Vec<String>,
) -> Vec<AccountQuotaRefreshItemResult> {
    // Buffered owns the in-flight futures on the heap. An inline join of five
    // full account refreshes makes Tauri's generated command dispatcher exceed
    // the Windows UI thread's stack, even when invoking a different command.
    stream::iter(account_ids)
        .map(|account_id| refresh_account_quota_item(state, account_id))
        .buffered(QUOTA_REFRESH_BATCH_SIZE)
        .collect()
        .await
}

async fn refresh_account_quota_item(
    state: &DesktopState,
    account_id: String,
) -> AccountQuotaRefreshItemResult {
    let quota_result = refresh_account_quota_once(state, &account_id)
        .await
        .and_then(checked_quota_response);
    match quota_result {
        Ok(response) => AccountQuotaRefreshItemResult {
            account_id,
            status: AccountQuotaRefreshStatus::Succeeded,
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
    let sources = {
        let store = state.store()?;
        let facts = linked_credential_facts(state, &store, [account_id])?;
        let mut sources = linked_quota_refresh_order(
            store.gateway(),
            store.accounts(),
            &facts,
            account_id,
            current_time_ms(),
        )
        .collect::<Vec<_>>();
        sources.sort_by_key(|(_, priority)| Reverse(*priority));
        sources
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>()
    };
    let (first, remaining) = sources
        .split_first()
        .map_or((account_id, &[][..]), |(id, rest)| (id.as_str(), rest));
    refresh_quota_in_order(first, remaining, |id| refresh_account_quota_once(state, id)).await
}

async fn refresh_quota_in_order<'a, F>(
    first: &'a str,
    remaining: &'a [String],
    mut read: impl FnMut(&'a str) -> F,
) -> LocalResult<AccountQuotaRefreshResponse>
where
    F: Future<Output = LocalResult<AccountQuotaRefreshResponse>> + Send,
{
    let mut result = read(first).await.and_then(checked_quota_response);
    for id in remaining {
        if result.as_ref().is_ok_and(has_reported_quota) {
            break;
        }
        let fallback = read(id).await.and_then(checked_quota_response);
        if (result.is_err() && fallback.is_ok()) || fallback.as_ref().is_ok_and(has_reported_quota)
        {
            result = fallback;
        }
    }
    result
}

fn has_reported_quota(response: &AccountQuotaRefreshResponse) -> bool {
    let account = &response.account.account;
    account.quota.error.is_none()
        && candidate_health(account).is_eligible()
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
    let target = quota_refresh_targets(state, std::slice::from_ref(&fence.account_id))?
        .into_iter()
        .next()
        .unwrap_or_else(|| fence.account_id.clone());
    let scope = AccountRefreshScope::capture(state, &target).await?;
    let response = read_account_quota_once(state, &scope, true).await?;
    state.store()?.ensure_account_refresh_current(fence)?;
    Ok(response)
}

pub(crate) async fn prepare_account_credentials(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<PreparedAccountCredentials> {
    let recovery_required = state
        .store()?
        .account(account_id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?
        .recovery
        .is_some();
    if recovery_required {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "account requires local recovery before use",
        ));
    }
    super::profile::sync_managed_account_profile(state, account_id).await?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let initial_account = state
        .store()?
        .account(account_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
    let stored = credentials
        .require(account_id)
        .map_err(credential_local_error)?;
    // Validate SIWC plan permission before admitting the new credential generation.
    super::super::records::require_plan_permission(&stored)?;
    let gateway = state.store()?.gateway().clone();
    let proxy = effective_proxy_config(&gateway, &stored)
        .map_err(|error| LocalPoolError::new(ErrorCode::GatewayUnavailable, error.message))?;
    let authority = state.token_authority();
    authority
        .register_if_newer(
            account_id,
            stored.to_token_set().map_err(credential_local_error)?,
            initial_account.account.auth_state,
        )
        .await
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("failed to register account token state: {error}"),
            )
        })?;
    let oauth = Arc::new(
        CodexOAuthClient::new_with_proxy_for_kind(stored.oauth_client_kind(), proxy.as_ref())
            .map_err(LocalPoolError::invalid_state)?,
    );
    let refresh = default_refresh_adapter(
        state.transient_root(),
        credentials.clone(),
        oauth,
        TOKEN_REFRESH_SKEW_MS,
    )
    .map_err(|_| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "failed to initialize account refresh locks",
        )
    })?;
    let persistence = credential_persistence(
        credentials.clone(),
        state.account_metadata_sink(),
        state.transient_root(),
    );
    let now_ms = current_time_ms();
    let prepared = authority
        .prepare_and_persist(
            account_id,
            now_ms,
            TOKEN_REFRESH_SKEW_MS,
            &refresh,
            &persistence,
        )
        .await;
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(zenith_relay_core::accounts::TokenAuthorityError::AccessTokenExpired) => {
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
    let current_credentials = credentials
        .require(account_id)
        .map_err(credential_local_error)?;
    super::super::records::require_plan_permission(&current_credentials)?;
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
    super::credentials::sync_account_profile_bindings(
        state,
        account_id,
        &prepared.tokens,
        &provider_account_id,
    )?;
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
            let response = AccountQuotaRefreshResponse {
                account: crate::local_pool::refresh::tests::account(),
                quota: outcome,
            };
            assert_eq!(checked_quota_response(response).is_err(), failed);
        }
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
