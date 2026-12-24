//! The provider subject and issuing client never leave the protected slot.
//! The public source row carries only the expiry needed by the scheduler.
use super::*;
use crate::local_pool::store::{LocalPoolStore, SourceRefreshFence};
use std::collections::{BTreeSet, HashMap, HashSet};
use zenith_relay_core::providers::{
    access::GrantInfo,
    connectors::{GrantClaim, LoginCandidates, PoolClaims},
    device::StoredGrant,
    keys::{KeyConnector, SubscriptionKey},
    partner, vertex,
};
use zeroize::Zeroizing;

pub(in crate::local_pool) enum Credential {
    HuggingFace(StoredGrant),
    Vertex(Box<vertex::StoredGrant>),
    Partner(Box<partner::StoredGrant>),
}

impl Credential {
    #[cfg(test)]
    pub(in crate::local_pool) fn encode(
        source: &ProviderSourceRecord,
        client_id: &str,
        subject: &str,
        token: &str,
    ) -> Result<Zeroizing<String>> {
        StoredGrant::encode(&source.id, client_id, subject, Self::expiry(source)?, token)
            .ok_or_else(invalid)
    }

    fn expiry(source: &ProviderSourceRecord) -> Result<u64> {
        source
            .key_access
            .filter(|a| a.connector == KeyConnector::Huggingface)
            .and_then(|a| a.grant_expires_at_ms)
            .ok_or_else(invalid)
    }

    pub(super) fn read(source: &ProviderSourceRecord, raw: &str) -> Result<Self> {
        if let Some(access) = source.key_access
            && let KeyConnector::Partner(provider) = access.connector
        {
            access.endpoint(&source.base_url).map_err(core_error)?;
            return partner::StoredGrant::read(
                provider,
                &source.id,
                access.grant_expires_at_ms.ok_or_else(invalid)?,
                raw,
            )
            .filter(|g| {
                g.route()
                    .is_some_and(|r| r.base_url == source.base_url.trim_end_matches('/'))
            })
            .map(Box::new)
            .map(Self::Partner)
            .ok_or_else(invalid);
        }
        if let Some(access) = source
            .key_access
            .filter(|a| a.connector == KeyConnector::Vertex)
        {
            let expires = access.grant_expires_at_ms.ok_or_else(invalid)?;
            return vertex::StoredGrant::read(&source.id, &source.base_url, expires, raw)
                .map(Box::new)
                .map(Self::Vertex)
                .ok_or_else(invalid);
        }
        StoredGrant::read(&source.id, Self::expiry(source)?, raw)
            .map(Self::HuggingFace)
            .ok_or_else(invalid)
    }

    pub(super) fn can_store_pending(&self, source: &ProviderSourceRecord) -> bool {
        matches!(self, Self::Partner(g)
            if partner::Application::desktop_for_grant(g.provider())
                .is_ok_and(|app| g.can_store_pending(&source.id, &app)))
    }

    pub(super) fn token(&self, source: &ProviderSourceRecord) -> Result<&str> {
        match self {
            Self::HuggingFace(grant) => grant.token(&source.id),
            Self::Vertex(grant) => grant.token(&source.id),
            Self::Partner(grant) => {
                let app = partner::Application::desktop_for_grant(grant.provider())
                    .map_err(|_| invalid())?;
                grant.token(&source.id, &app)
            }
        }
        .ok_or_else(invalid)
    }

    fn claim(&self) -> Option<GrantClaim> {
        match self {
            Self::HuggingFace(grant) => grant.claim(),
            Self::Vertex(grant) => Some(grant.claim()),
            Self::Partner(grant) => Some(grant.claim()),
        }
    }

    fn pool_claim(&self) -> GrantClaim {
        match self {
            Self::HuggingFace(grant) => grant.pool_claim(),
            Self::Vertex(grant) => grant.claim(),
            Self::Partner(grant) => grant.claim(),
        }
    }

    /// A racing login may have saved this owner since the attempt started.
    fn check_capacity(&self, source: &ProviderSourceRecord, store: &LocalPoolStore) -> Result<()> {
        let claim = self.claim().ok_or_else(invalid)?;
        let issuer = source.key_access.ok_or_else(invalid)?.connector;
        let slots = Slots::new(store);
        for prior in store.sources().iter().filter(|record| {
            record.id != source.id
                && record.expiring_grant()
                && record.key_access.is_some_and(|a| a.connector == issuer)
        }) {
            let Some(old) = slots.read(prior)?.and_then(|grant| grant.claim()) else {
                continue;
            };
            if claim.same_owner(&old) {
                return Err(LocalPoolError::new(
                    ErrorCode::Conflict,
                    "sign in again on the existing provider connection",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn verify_slot(
        &self,
        source: &ProviderSourceRecord,
        store: &LocalPoolStore,
        previous: Option<(&ProviderSourceRecord, &str)>,
        change: SourceKeyChange,
    ) -> Result<()> {
        let Some((previous, raw)) = previous else {
            return self.check_capacity(source, store);
        };
        let prior = Credential::read(previous, raw)?;
        let matches = match (self, &prior) {
            (Self::Partner(grant), Self::Partner(old))
                if change == SourceKeyChange::CopilotRebind =>
            {
                !previous.in_pool
                    && !source.in_pool
                    && partner::Application::desktop_for_grant(grant.provider())
                        .is_ok_and(|app| grant.rebinds_copilot(old, &app, &source.base_url))
            }
            _ if change == SourceKeyChange::CopilotRebind => false,
            (Self::HuggingFace(grant), Self::HuggingFace(old)) => grant.same_principal(old),
            (Self::Vertex(grant), Self::Vertex(old)) => grant.same_principal(old),
            (Self::Partner(grant), Self::Partner(old)) => match change {
                SourceKeyChange::PartnerRefresh => grant.completes_renewal(old),
                SourceKeyChange::MuseReplace => {
                    !previous.in_pool
                        && partner::Application::desktop_for_grant(grant.provider())
                            .is_ok_and(|app| grant.replaces_muse(old, &app))
                }
                _ => grant.same_principal(old),
            },
            _ => false,
        };
        if !matches {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "use the original provider and account identity",
            ));
        }
        if prior.claim().is_none() {
            self.check_capacity(source, store)?;
        }
        Ok(())
    }
}

struct Slots<'a>(HashMap<&'a str, bool>);

/// Read the protected slot without migrating it or exchanging credentials.
/// A static key has no expiration/renewal contract, even after headless PKCE.
pub(in crate::local_pool) fn authorization(
    store: &LocalPoolStore,
    id: &str,
) -> Result<Option<GrantInfo>> {
    let source = store
        .source(id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
    if !source.expiring_grant() {
        return Ok(None);
    }
    if !grant_enabled(source) || source.secret_ref != format!("source:{}", source.id) {
        return Err(invalid());
    }
    let grant = Slots::new(store).read(source)?.ok_or_else(invalid)?;
    Ok(Some(match grant {
        Credential::HuggingFace(grant) => grant.info(),
        Credential::Vertex(grant) => grant.info(),
        Credential::Partner(grant) => {
            let app =
                partner::Application::desktop_for_grant(grant.provider()).map_err(|_| invalid())?;
            if !grant.issued_to(&app) {
                return Err(invalid());
            }
            grant.info()
        }
    }))
}

impl<'a> Slots<'a> {
    fn new(store: &'a LocalPoolStore) -> Self {
        let mut unique = HashMap::new();
        for record in store.sources() {
            unique
                .entry(record.secret_ref.as_str())
                .and_modify(|v| *v = false)
                .or_insert(true);
        }
        for key in store.keys() {
            unique.remove(key.secret_ref.as_str());
        }
        Self(unique)
    }

    fn read(&self, row: &ProviderSourceRecord) -> Result<Option<Credential>> {
        if self.0.get(row.secret_ref.as_str()) != Some(&true) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source credential reference has no unique owner",
            ));
        }
        secret_store::inspect_source_slot(&row.secret_ref)?
            .map(|raw| Credential::read(row, &Zeroizing::new(raw)))
            .transpose()
    }
}

/// A login without an explicit target can only update a matching connection
/// that existed at the start of the challenge and has not changed since.
pub(in crate::local_pool) enum LoginTarget {
    Exact(SourceRefreshFence),
    Discover(LoginCandidates<SourceRefreshFence>),
}

impl LoginTarget {
    pub(in crate::local_pool) fn capture(
        state: &DesktopState,
        connector: KeyConnector,
        target: Option<SourceRefreshFence>,
    ) -> Result<Self> {
        if let Some(fence) = target {
            return Ok(Self::Exact(fence));
        }
        let store = state.store()?;
        let slots = Slots::new(&store);
        let mut candidates = LoginCandidates::default();
        for row in store.sources().iter().filter(|row| {
            row.expiring_grant() && row.key_access.is_some_and(|a| a.connector == connector)
        }) {
            if let Some(claim) = slots.read(row)?.and_then(|grant| grant.claim()) {
                candidates.remember(claim, store.source_refresh_fence(&row.id)?);
            }
        }
        Ok(Self::Discover(candidates))
    }

    pub(in crate::local_pool) fn resolve(
        &self,
        claim: &GrantClaim,
    ) -> Result<Option<&SourceRefreshFence>> {
        match self {
            Self::Exact(fence) => Ok(Some(fence)),
            Self::Discover(candidates) => candidates
                .resolve(claim)
                .map_err(|reason| LocalPoolError::new(ErrorCode::Conflict, reason)),
        }
    }
}

pub(in crate::local_pool) fn existing_login(
    state: &DesktopState,
    fence: &SourceRefreshFence,
    proxy: &Option<String>,
    expiry: u64,
) -> Result<(ProviderSourceRecord, Credential)> {
    let store = state.store()?;
    let mut source = store.source_at_refresh_fence(fence)?.clone();
    if &source.proxy_id != proxy {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "use the saved connection proxy",
        ));
    }
    let old = Slots::new(&store).read(&source)?.ok_or_else(invalid)?;
    source
        .key_access
        .as_mut()
        .ok_or_else(invalid)?
        .grant_expires_at_ms = Some(expiry);
    Ok((source, old))
}

/// Check the final batch, not only the previously admitted records. A static
/// plan and a device grant may reserve the same resource across connectors.
pub(in crate::local_pool) fn check_membership(
    store: &LocalPoolStore,
    joining: &BTreeSet<String>,
) -> Result<()> {
    let tracked = |row: &ProviderSourceRecord| row.personal_subscription() || row.expiring_grant();
    let issuer = |row: &ProviderSourceRecord| {
        row.key_access
            .and_then(|a| a.pool_issuer(&row.base_url))
            .ok_or_else(invalid)
    };
    let affected = store
        .sources()
        .iter()
        .filter(|row| !row.in_pool && joining.contains(&row.id) && tracked(row))
        .map(issuer)
        .collect::<Result<HashSet<_>>>()?;
    if affected.is_empty() {
        return Ok(());
    }
    let slots = Slots::new(store);
    let mut claims = PoolClaims::default();
    for row in store
        .sources()
        .iter()
        .filter(|row| row.in_pool || joining.contains(&row.id))
    {
        if !tracked(row) || !affected.contains(&issuer(row)?) {
            continue;
        }
        let claim = if row.expiring_grant() {
            slots
                .read(row)?
                .filter(|g| !matches!(g, Credential::Partner(p) if p.pending_key()))
                .map(|grant| grant.pool_claim())
        } else {
            let connector = row.key_access.ok_or_else(invalid)?.connector;
            SubscriptionKey::ALL
                .into_iter()
                .find(|plan| plan.connector() == connector)
                .and_then(|plan| plan.claim(&row.base_url))
        }
        .ok_or_else(invalid)?;
        if !claims.admit(claim) {
            return Err(capacity_conflict());
        }
    }
    Ok(())
}

pub(super) fn capacity_conflict() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Conflict,
        "remove the overlapping connection from the pool first",
    )
}

fn invalid() -> LocalPoolError {
    LocalPoolError::invalid_state("invalid provider authorization")
}
