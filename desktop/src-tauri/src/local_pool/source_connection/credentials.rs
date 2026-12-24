use super::*;
use crate::local_pool::runtime::restart_or_rollback;
use crate::local_pool::store::LocalPoolStore;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::local_pool) enum SourceKeyChange {
    Create,
    Import,
    Rotate,
    GrantCreate,
    GrantRenew,
    MuseReplace,
    CopilotRebind,
    PartnerRefresh,
}

#[derive(Debug)]
pub(in crate::local_pool) enum SourceKeyError {
    Secret(LocalPoolError),
    Store(LocalPoolError),
    Gateway(LocalPoolError),
}

impl From<SourceKeyError> for LocalPoolError {
    fn from(error: SourceKeyError) -> Self {
        match error {
            SourceKeyError::Secret(error)
            | SourceKeyError::Store(error)
            | SourceKeyError::Gateway(error) => error,
        }
    }
}

struct SourceWrite {
    secret_ref: String,
    previous: Option<Zeroizing<String>>,
    id: Option<[u8; 16]>,
}

impl SourceWrite {
    fn load(store: &LocalPoolStore, source: &ProviderSourceRecord) -> Result<Self> {
        let secret_ref = source.secret_ref.as_str();
        // Legacy source IDs can differ from their vault slot. Never migrate,
        // replace or delete a different kind of slot or a shared reference.
        if secret_ref.strip_prefix("source:").is_none_or(str::is_empty)
            || store
                .sources()
                .iter()
                .any(|other| other.id != source.id && other.secret_ref == secret_ref)
            || store.keys().iter().any(|key| key.secret_ref == secret_ref)
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source credential reference has no unique owner",
            ));
        }
        Ok(Self {
            secret_ref: secret_ref.to_owned(),
            previous: secret_store::load(secret_ref)?.map(Zeroizing::new),
            id: None,
        })
    }

    fn previous(&self) -> Option<&str> {
        self.previous.as_deref().map(String::as_str)
    }

    fn stage(&mut self, store: &LocalPoolStore, next: Option<&str>) -> Result<[u8; 16]> {
        let id = secret_store::stage_source_write(
            store.last_source_write(),
            &self.secret_ref,
            self.previous(),
            next,
        )?;
        self.id = Some(id);
        Ok(id)
    }

    fn finish(&mut self, store: &LocalPoolStore) -> Result<()> {
        if let Some(id) = self.id.take() {
            secret_store::finish_source_write(
                id,
                store.last_source_write(),
                &self.secret_ref,
                self.previous(),
            )?;
        }
        Ok(())
    }
}

/// The caller holds the setup guard through the record, key and runtime change.
pub(in crate::local_pool) async fn save_source_key(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    credential: &str,
    change: SourceKeyChange,
) -> std::result::Result<(), SourceKeyError> {
    use SourceKeyError::{Gateway, Secret, Store};
    let rebind = change == SourceKeyChange::CopilotRebind;
    let replacement = (change == SourceKeyChange::MuseReplace || rebind).then(|| {
        let mut updated = source.clone();
        if rebind {
            // A manual selection on the old origin is not catalog evidence.
            updated.last_test_status = None;
        }
        updated.forget_grant_observations();
        updated
    });
    let source = replacement.as_ref().unwrap_or(source);
    let create = matches!(
        change,
        SourceKeyChange::Create | SourceKeyChange::GrantCreate
    );
    let renew = matches!(
        change,
        SourceKeyChange::GrantRenew
            | SourceKeyChange::PartnerRefresh
            | SourceKeyChange::MuseReplace
            | SourceKeyChange::CopilotRebind
    );
    let replace = change == SourceKeyChange::Rotate || renew;
    let issued = change == SourceKeyChange::GrantCreate || renew;
    if source.expiring_grant() != issued {
        return Err(Store(LocalPoolError::invalid_state(
            "use the provider's sign-in method",
        )));
    }
    let grant = issued
        .then(|| grant::Credential::read(source, credential))
        .transpose()
        .map_err(Store)?;
    if change == SourceKeyChange::GrantCreate
        && !source.in_pool
        && grant.as_ref().is_some_and(|g| g.can_store_pending(source))
    {
        source
            .key_access
            .ok_or_else(|| Store(LocalPoolError::invalid_state("missing grant policy")))?
            .validate_routes(&source.base_url, &source.protocol_bindings)
            .map_err(|e| Store(core_error(e)))?;
    } else {
        let api_key = match &grant {
            Some(grant) => grant.token(source).map_err(Store)?,
            None => credential,
        };
        super::validate_key_access(source, api_key).map_err(Store)?;
    }
    let _dispatch_fences = fence_source_dispatch(state, &source.id).await;
    let (saved, mut write, publish) = {
        let mut store = state.store().map_err(Store)?;
        if create {
            super::validate_not_gateway_endpoint(
                &source.base_url,
                &store.gateway().client_base_url(),
            )
            .map_err(Store)?;
        }
        super::validate_subscription_slot(store.sources(), source).map_err(Store)?;
        let existing = store.source(&source.id);
        if issued && source.in_pool != existing.is_some_and(|saved| saved.in_pool) {
            return Err(Store(LocalPoolError::new(
                ErrorCode::Conflict,
                "authorization cannot change pool membership",
            )));
        }
        if existing.is_some_and(|saved| {
            create
                || saved.secret_ref != source.secret_ref
                || (saved.key_access != source.key_access && !renew)
                || (saved.key_access.is_some() && saved.base_url != source.base_url && !rebind)
                || (rebind && (saved.in_pool || saved.proxy_id != source.proxy_id))
        }) {
            return Err(Store(LocalPoolError::new(
                ErrorCode::Conflict,
                "source already exists or its credential reference changed",
            )));
        }
        if replace && existing.is_none() {
            return Err(Store(LocalPoolError::new(
                ErrorCode::NotFound,
                "source not found",
            )));
        }
        let publish = change != SourceKeyChange::Import
            || source.in_pool
            || existing.is_some_and(|existing| existing.in_pool);
        let mut write = SourceWrite::load(&store, source).map_err(Secret)?;
        let previous = write.previous();
        if replace && previous.is_none() {
            return Err(Secret(LocalPoolError::new(
                ErrorCode::NotFound,
                "source secret is missing",
            )));
        }
        if let Some(grant) = &grant {
            grant
                .verify_slot(source, &store, existing.zip(previous), change)
                .map_err(Store)?;
        }
        store.invalidate_source_refresh(&source.id).map_err(Store)?;
        if previous != Some(credential) {
            write.stage(&store, Some(credential)).map_err(Secret)?;
        }
        let saved = store
            .save_source_with_rollback(source, write.id)
            .map_err(|error| Store(write.finish(&store).err().unwrap_or(error)))?;
        (saved, write, publish)
    };
    if publish {
        restart_or_rollback(state, || {
            let mut store = state.store()?;
            let restored = store.rollback_saved_source(&saved);
            write.finish(&store)?;
            restored.map(drop)
        })
        .await
        .map_err(Gateway)?;
    }
    let store = state.store().map_err(Store)?;
    write.finish(&store).map_err(Secret)
}

/// The caller holds the setup guard through removal and secret cleanup.
pub(in crate::local_pool) async fn delete_source(
    state: &DesktopState,
    source_id: &str,
) -> Result<()> {
    let _dispatch_fences = fence_source_dispatch(state, source_id).await;
    let (removed, mut write) = {
        let mut store = state.store()?;
        let source = store
            .source(source_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        let mut write = SourceWrite::load(&store, source)?;
        let id = write.stage(&store, None)?;
        let removed = store
            .remove_source(source_id, id)
            .map_err(|error| write.finish(&store).err().unwrap_or(error))?;
        (removed, write)
    };
    restart_or_rollback(state, || {
        let mut store = state.store()?;
        let restored = store.restore_removed_source(&removed);
        write.finish(&store)?;
        restored
    })
    .await?;
    let store = state.store()?;
    write.finish(&store)
}

#[cfg(test)]
mod tests;
