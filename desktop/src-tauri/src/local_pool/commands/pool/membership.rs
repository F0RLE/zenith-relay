use super::*;
use crate::local_pool::{
    accounts::records::AccountPoolMembership,
    error::Result as LocalResult,
    models::ProviderSourceRecord,
    store::{LocalPoolStore, PoolMembershipPatch},
};
use std::collections::BTreeSet;
use zenith_relay_core::SourceProtocolResolution;
use zenith_relay_core::accounts::management::{
    MembershipError, PoolMembershipEvidence, validate_pool_membership,
};

#[derive(Default)]
pub(in crate::local_pool) struct MembershipUpdate {
    pub updated_in_place: bool,
    pub model_refresh_account_ids: Vec<String>,
}

/// Caller holds setup_guard. Split from the Tauri event wrapper so the
/// durable membership and live routing transaction can be exercised locally.
pub(in crate::local_pool) async fn apply_local_pool_membership(
    input: PoolMembershipInput,
    state: &DesktopState,
) -> CommandResult<MembershipUpdate> {
    let account_ids = input.account_ids.into_iter().collect::<BTreeSet<_>>();
    let source_ids = input.source_ids.into_iter().collect::<BTreeSet<_>>();
    let runtime = state.gateway.runtime().await;
    let offline_catalog = (runtime.is_none() && input.in_pool && !source_ids.is_empty())
        .then(|| state.model_metadata_catalog());
    let (accounts, mut previous) = {
        let store = state.store()?;
        validate_membership(&store, &account_ids, &source_ids, input.in_pool, |source| {
            if let Some(runtime) = &runtime {
                runtime.has_configured_source_route(&source.id)
            } else {
                source
                    .resolved_supports_any(offline_catalog.as_deref())
                    .unwrap_or(false)
            }
        })?;
        let accounts = store
            .accounts()
            .iter()
            .filter(|account| account_ids.contains(&account.account.id))
            .cloned()
            .collect::<Vec<_>>();
        let previous = PoolMembershipPatch {
            accounts: Default::default(),
            sources: store
                .sources()
                .iter()
                .filter(|source| source_ids.contains(&source.id) && source.in_pool != input.in_pool)
                .map(|source| (source.id.clone(), source.in_pool))
                .collect(),
        };
        (accounts, previous)
    };
    let mut target = PoolMembershipPatch {
        sources: previous
            .sources
            .keys()
            .map(|id| (id.clone(), input.in_pool))
            .collect(),
        ..Default::default()
    };
    let mut model_refresh_account_ids = Vec::new();
    // Keep the store mutex out of keyring I/O. The setup guard fences edits.
    for account in accounts {
        let id = &account.account.id;
        let saved = AccountPoolMembership::from_record(&account);
        let membership = AccountPoolMembership::requested(&account, input.in_pool)?;
        if membership != saved {
            target.accounts.insert(id.clone(), membership);
            if input.in_pool && !saved.in_pool {
                model_refresh_account_ids.push(id.clone());
            }
            previous.accounts.insert(id.clone(), saved);
        }
    }
    if target.accounts.is_empty() && target.sources.is_empty() {
        return Ok(MembershipUpdate::default());
    }

    let fenced_accounts = target.accounts.keys().cloned().collect::<Vec<_>>();
    let fenced_sources = target.sources.keys().cloned().collect::<Vec<_>>();
    let _dispatch_fences =
        fence_runtime_candidates(runtime.as_deref(), &fenced_accounts, &fenced_sources);
    state.store()?.write_pool_membership(&target)?;
    let now_ms = super::super::current_time_ms();
    let updated_in_place = runtime.as_deref().is_some_and(|runtime| {
        let policies_applied = state.store().is_ok_and(|store| {
            store
                .accounts()
                .iter()
                .filter(|account| target.accounts.contains_key(&account.account.id))
                .all(|account| {
                    runtime.update_account_policy(
                        &account.account.id,
                        runtime_account_policy(state, account, now_ms),
                    )
                })
        });
        policies_applied
            && super::super::apply_local_gateway_key_scope(state, runtime).unwrap_or(false)
    });
    if !updated_in_place {
        restart_or_rollback(state, || state.store()?.write_pool_membership(&previous)).await?;
    }
    for account_id in account_ids {
        state.sync_account_quota_refresh(&account_id, now_ms)?;
    }
    Ok(MembershipUpdate {
        updated_in_place,
        model_refresh_account_ids,
    })
}

fn validate_membership(
    store: &LocalPoolStore,
    account_ids: &BTreeSet<String>,
    source_ids: &BTreeSet<String>,
    in_pool: bool,
    has_route: impl Fn(&ProviderSourceRecord) -> bool,
) -> LocalResult<()> {
    let known_sources = store
        .sources()
        .iter()
        .map(|source| source.id.as_str())
        .collect::<Vec<_>>();
    let verified_sources = store
        .sources()
        .iter()
        .filter(|source| in_pool && source_ids.contains(&source.id))
        .filter(|source| has_route(source))
        .map(|source| source.id.as_str())
        .collect::<Vec<_>>();
    let settings = store.gateway();
    validate_pool_membership(
        store.accounts(),
        &PoolMembershipEvidence {
            requested_accounts: account_ids,
            requested_sources: source_ids,
            known_source_ids: &known_sources,
            verified_source_ids: &verified_sources,
            routes: &settings.account_routes,
            in_pool,
        },
    )
    .map_err(|error| {
        let (code, message) = match error {
            MembershipError::Empty => (
                ErrorCode::InvalidState,
                "at least one pool member is required",
            ),
            MembershipError::Missing => (ErrorCode::NotFound, "pool member not found"),
            MembershipError::RecoveryRequired => (
                ErrorCode::Conflict,
                "account requires local recovery before joining the pool",
            ),
            MembershipError::UnselectedRoute => (
                ErrorCode::Conflict,
                "Select this account route before adding it to the pool",
            ),
            MembershipError::UnverifiedSource => (
                ErrorCode::Conflict,
                "source must expose at least one verified API route before joining the local pool",
            ),
        };
        LocalPoolError::new(code, message)
    })?;

    if in_pool && !source_ids.is_empty() {
        crate::local_pool::source_connection::grant::check_membership(store, source_ids)?;
    }
    if in_pool
        && let Some(account) = store.accounts().iter().find(|account| {
            account_ids.contains(&account.account.id) && !account.has_pool_models(settings)
        })
    {
        let message = if zenith_relay_core::account_image_restriction(
            account.oauth_client_kind.unwrap_or_default(),
            account.account.subscription.plan_type.as_deref(),
        ) == Some(zenith_relay_core::ImageGenerationRestriction::ProviderFreePlan)
        {
            "OpenAI provider restriction: Images are unavailable for this Free account and no text models are enabled for the pool"
        } else {
            "Account has no models available for the pool"
        };
        return Err(LocalPoolError::new(ErrorCode::Conflict, message));
    }
    Ok(())
}
