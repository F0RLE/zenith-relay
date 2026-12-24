use super::*;
use crate::local_pool::{
    error::ErrorDiagnostics,
    source_connection::{self, SourceKeyChange, save_source_key},
    store::secret_store,
};
use zenith_relay_core::providers::{access::RENEW_AHEAD_MS, keys::KeyConnector, partner, vertex};
use zeroize::Zeroizing;

pub(super) fn waiting_for_key(record: &ProviderSourceRecord) -> bool {
    record.key_access.is_some_and(|a| {
        a.connector == KeyConnector::Partner(partner::Provider::MuseCode)
            && a.grant_expires_at_ms == Some(partner::PENDING_MUSE_KEY)
    })
}

fn unique_slot(store: &LocalPoolStore, record: &ProviderSourceRecord) -> bool {
    record.secret_ref == format!("source:{}", record.id)
        && !store
            .sources()
            .iter()
            .any(|s| s.id != record.id && s.secret_ref == record.secret_ref)
        && !store
            .keys()
            .iter()
            .any(|k| k.secret_ref == record.secret_ref)
}

/// The dispatching runtime may already be retired. Match both the exact
/// rejected child and the login that owned it before changing the vault.
pub(in crate::local_pool) async fn reject_muse(
    state: &DesktopState,
    id: &str,
    child: partner::MuseRejection,
    revision: Option<partner::AuthorizationRevision>,
) -> Result<()> {
    let _guard = state.setup_guard().await;
    let store = state.store()?;
    let Some(record) = store.source(id) else {
        return Ok(());
    };
    let Some(access) = record.key_access else {
        return Ok(());
    };
    let provider = partner::Provider::MuseCode;
    if access.connector != KeyConnector::Partner(provider) || !unique_slot(&store, record) {
        return Ok(());
    }
    let expires = access.grant_expires_at_ms.ok_or_else(sign_in_required)?;
    let raw = Zeroizing::new(secret_store::load(&record.secret_ref)?.ok_or_else(sign_in_required)?);
    let grant =
        partner::StoredGrant::read(provider, id, expires, &raw).ok_or_else(sign_in_required)?;
    if grant.authorization_revision() != revision || !child.matches(&grant) {
        return Ok(());
    }
    let pending = child.defer(grant).ok_or_else(sign_in_required)?;
    let sealed = pending.encode().map_err(LocalPoolError::invalid_state)?;
    secret_store::mark_refresh(store.last_source_write(), &record.secret_ref, &raw, &sealed)?;
    let fence = store.source_refresh_fence(id)?;
    state
        .refresh
        .schedule_after(&fence.identity(), RefreshKind::Auth, 0);
    Ok(())
}

fn recovery_due(record: &ProviderSourceRecord, expires: u64) -> bool {
    let provider = partner::Provider::MuseCode;
    record
        .key_access
        .is_some_and(|a| a.connector == KeyConnector::Partner(provider))
        && record.secret_ref == format!("source:{}", record.id)
        && secret_store::inspect_source_slot(&record.secret_ref)
            .ok()
            .flatten()
            .and_then(|raw| {
                partner::StoredGrant::read(provider, &record.id, expires, &Zeroizing::new(raw))
            })
            .is_some_and(|grant| grant.needs_muse_recovery())
}

pub(super) async fn prepare_catalog(state: &DesktopState, id: &str) -> Result<()> {
    let pending = {
        let store = state.store()?;
        let (source, fence) = store.source_refresh_scope(id)?;
        waiting_for_key(source).then_some(fence)
    };
    if let Some(fence) = pending {
        renew_partner(state, &fence, partner::Provider::MuseCode).await?;
    }
    Ok(())
}

pub(super) fn register(
    state: &DesktopState,
    record: &ProviderSourceRecord,
    fence: &SourceRefreshFence,
) -> Result<()> {
    let Some(access) = record.key_access else {
        return Ok(());
    };
    let Some(expires) = access.grant_expires_at_ms else {
        return Ok(());
    };
    let origin = match access.connector {
        KeyConnector::Vertex => vertex::TOKEN_ORIGIN,
        KeyConnector::Partner(provider)
            if provider.renewable()
                && partner::Application::desktop_for_grant(provider).is_ok() =>
        {
            provider.token_origin()
        }
        _ => return Ok(()),
    };
    let automatic = !waiting_for_key(record)
        && state.refresh_started.load(Ordering::Acquire)
        && can_refresh_automatically(state, record, RefreshKind::Auth);
    let identity = fence.identity();
    let target = fence.clone();
    state.register_refresh_job(
        RefreshRegistration {
            identity: identity.clone(),
            kind: RefreshKind::Auth,
            origin: origin.into(),
            active: record.in_pool,
            automatic,
            due_now: false,
        },
        None,
        move |state, _| async move {
            let refresh_value = renew(&state, &target).await;
            let outcome = renewal_outcome(&refresh_value, state.refresh.now_ms());
            RefreshResult {
                refresh_value,
                outcome,
            }
        },
    )?;
    if automatic {
        let delay = if recovery_due(record, expires) {
            0
        } else {
            expires
                .saturating_sub(zenith_relay_core::unix_time_ms())
                .saturating_sub(RENEW_AHEAD_MS)
        };
        state
            .refresh
            .schedule_after(&identity, RefreshKind::Auth, delay);
    }
    Ok(())
}

fn renewal_outcome(result: &RefreshReadResult, now: u64) -> RefreshOutcome {
    match result {
        Ok(_) => RefreshOutcome::Success,
        Err(error) if error.diagnostic.as_ref().and_then(|d| d.retryable) == Some(false) => {
            // A new sign-in creates a new source revision and registration.
            RefreshOutcome::Unsupported
        }
        Err(_) => RefreshOutcome::retry_after(now, None),
    }
}

fn sign_in_required() -> LocalPoolError {
    sign_in_problem("provider_sign_in_required")
}

fn sign_in_problem(reason: &'static str) -> LocalPoolError {
    LocalPoolError::invalid_state("sign in to the provider again").with_diagnostic(
        ErrorDiagnostics {
            reason: Some(reason.into()),
            retryable: Some(false),
            ..Default::default()
        },
    )
}

fn finish_partner_exchange<T>(
    result: std::result::Result<T, partner::RenewalError>,
    restore_unsent: impl FnOnce() -> Result<()>,
) -> Result<T> {
    match result {
        Ok(grant) => Ok(grant),
        Err(partner::RenewalError::NotSent) => {
            restore_unsent()?;
            Err(LocalPoolError::io(
                "provider authorization temporarily unavailable",
            ))
        }
        Err(partner::RenewalError::Rejected) => Err(sign_in_problem("provider_grant_rejected")),
        Err(partner::RenewalError::Unconfirmed) => {
            Err(sign_in_problem("provider_renewal_unconfirmed"))
        }
    }
}

async fn renew(state: &DesktopState, fence: &SourceRefreshFence) -> RefreshReadResult {
    let invalid = || LocalPoolError::invalid_state("Vertex authorization needs attention");
    let record = state.store()?.source_at_refresh_fence(fence)?.clone();
    if let Some(access) = record.key_access
        && let KeyConnector::Partner(provider) = access.connector
    {
        return renew_partner(state, fence, provider).await;
    }
    if !can_refresh_automatically(state, &record, RefreshKind::Auth) {
        return Err(invalid());
    }
    let raw = Zeroizing::new(secret_store::load(&record.secret_ref)?.ok_or_else(invalid)?);
    let expires = record
        .key_access
        .filter(|a| a.connector == KeyConnector::Vertex)
        .and_then(|a| a.grant_expires_at_ms)
        .ok_or_else(invalid)?;
    let grant = vertex::StoredGrant::read(&record.id, &record.base_url, expires, &raw)
        .ok_or_else(invalid)?;
    let proxy = source_connection::proxy_url(record.proxy_id.as_deref())?;
    let renewed = grant
        .renew(proxy.as_deref())
        .await
        .map_err(LocalPoolError::invalid_state)?;
    let _mutation = state.setup_guard().await;
    let mut current = state.store()?.source_at_refresh_fence(fence)?.clone();
    if !can_refresh_automatically(state, &current, RefreshKind::Auth)
        || proxy != source_connection::proxy_url(current.proxy_id.as_deref())?
        || secret_store::load(&current.secret_ref)?.as_deref() != Some(raw.as_str())
    {
        return Err(invalid());
    }
    current
        .key_access
        .as_mut()
        .ok_or_else(invalid)?
        .grant_expires_at_ms = Some(renewed.expires_at_ms());
    let secret = renewed.encode().map_err(LocalPoolError::invalid_state)?;
    save_source_key(state, &current, &secret, SourceKeyChange::GrantRenew)
        .await
        .map_err(LocalPoolError::from)?;
    Ok(RefreshRead::SourceAuthorization)
}

async fn renew_partner(
    state: &DesktopState,
    fence: &SourceRefreshFence,
    provider: partner::Provider,
) -> RefreshReadResult {
    use crate::local_pool::accounts::authority::{ProcessAccountLocks, ProcessLockConfig};
    let invalid = || LocalPoolError::invalid_state("provider authorization needs attention");
    let app = partner::Application::desktop_for_grant(provider).map_err(|_| invalid())?;
    let _owner = ProcessAccountLocks::with_config(state.root.clone(), ProcessLockConfig::default())
        .map_err(|_| invalid())?
        .acquire(&fence.source_id)
        .await
        .map_err(|_| invalid())?;
    let (grant, raw, marked, proxy, http) = {
        let _mutation = state.setup_guard().await;
        let store = state.store()?;
        let record = store.source_at_refresh_fence(fence)?;
        let expires = record
            .key_access
            .and_then(|a| a.grant_expires_at_ms)
            .ok_or_else(invalid)?;
        if !can_refresh_automatically(state, record, RefreshKind::Auth)
            || !unique_slot(&store, record)
        {
            return Err(invalid());
        }
        let proxy = source_connection::proxy_url(record.proxy_id.as_deref())?.map(Zeroizing::new);
        let http =
            partner::http_client(proxy.as_deref().map(String::as_str)).map_err(|_| invalid())?;
        #[cfg(test)]
        let http = crate::tests::PARTNER_TLS.get().cloned().unwrap_or(http);
        let raw = Zeroizing::new(secret_store::load(&record.secret_ref)?.ok_or_else(invalid)?);
        let mut grant =
            partner::StoredGrant::read(provider, &record.id, expires, &raw).ok_or_else(invalid)?;
        if expires > zenith_relay_core::unix_time_ms().saturating_add(RENEW_AHEAD_MS)
            && !grant.needs_muse_recovery()
        {
            return Err(invalid());
        }
        let marked = grant.begin_renewal(&app).map_err(|_| sign_in_required())?;
        // A lost reply or failed checkpoint must not make the old refresh
        // token reusable after restart. Reconcile any prior write first.
        secret_store::mark_refresh(store.last_source_write(), &record.secret_ref, &raw, &marked)?;
        (grant, raw, marked, proxy, http)
    };
    let result = grant.renew(&app, &http).await;
    let _mutation = state.setup_guard().await;
    let (mut record, grant) = {
        let store = state.store()?;
        let current = store.source_at_refresh_fence(fence)?;
        let grant = finish_partner_exchange(result, || {
            // Restore the precise sealed-slot payload only if we still own
            // both the source revision and the marker. Never recreate a slot.
            secret_store::mark_refresh(
                store.last_source_write(),
                &current.secret_ref,
                &marked,
                &raw,
            )
        })?;
        (current.clone(), grant)
    };
    if !can_refresh_automatically(state, &record, RefreshKind::Auth)
        || source_connection::proxy_url(record.proxy_id.as_deref())?.as_deref()
            != proxy.as_deref().map(String::as_str)
        || secret_store::load(&record.secret_ref)?.as_deref() != Some(marked.as_str())
    {
        return Err(invalid());
    }
    record
        .key_access
        .as_mut()
        .ok_or_else(invalid)?
        .grant_expires_at_ms = Some(grant.expires_at_ms());
    let encoded = grant.encode().map_err(LocalPoolError::invalid_state)?;
    save_source_key(state, &record, &encoded, SourceKeyChange::PartnerRefresh)
        .await
        .map_err(LocalPoolError::from)?;
    Ok(RefreshRead::SourceAuthorization)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unsent_exchange_restores_the_slot_and_schedules_a_retry() {
        use partner::RenewalError::{NotSent, Rejected, Unconfirmed};
        for error in [NotSent, Rejected, Unconfirmed] {
            let mut restored = false;
            let outcome = finish_partner_exchange(Err(error), || {
                restored = true;
                Ok(())
            });
            assert_eq!(restored, error == NotSent);
            let retry = renewal_outcome(&outcome, 0);
            if restored {
                assert!(matches!(retry, RefreshOutcome::FailedRetryAt(_)));
            } else {
                assert_eq!(retry, RefreshOutcome::Unsupported);
                let diagnostic = outcome.err().unwrap().diagnostic.unwrap();
                let expected = if error == Rejected {
                    "provider_grant_rejected"
                } else {
                    "provider_renewal_unconfirmed"
                };
                assert_eq!(diagnostic.reason.as_deref(), Some(expected));
            }
        }
        let stale: RefreshReadResult =
            finish_partner_exchange(Err(NotSent), || Err(SourceRefreshFence::conflict()));
        assert!(matches!(stale, Err(e) if e.code == crate::local_pool::error::ErrorCode::Conflict));
    }

    #[test]
    fn missing_or_already_claimed_refresh_tokens_wait_for_a_new_registration() {
        assert_eq!(
            renewal_outcome(&Err(sign_in_required()), 0),
            RefreshOutcome::Unsupported
        );
        assert!(matches!(
            renewal_outcome(&Err(LocalPoolError::io("temporary lock")), 0),
            RefreshOutcome::FailedRetryAt(_)
        ));
        assert_eq!(
            renewal_outcome(&Ok(RefreshRead::SourceAuthorization), 0),
            RefreshOutcome::Success
        );
    }
}
