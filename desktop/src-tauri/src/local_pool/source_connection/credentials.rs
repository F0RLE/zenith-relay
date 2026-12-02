use super::*;
use crate::local_pool::runtime::restart_or_rollback;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::local_pool) enum SourceKeyChange {
    Create,
    Import,
    Rotate,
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

/// The caller holds the setup guard through the record, key and runtime change.
pub(in crate::local_pool) async fn save_source_key(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    api_key: &str,
    change: SourceKeyChange,
) -> std::result::Result<(), SourceKeyError> {
    use SourceKeyError::{Gateway, Secret, Store};
    let _dispatch_fences = fence_source_dispatch(state, &source.id).await;
    let (saved, previous_key, key_changed, publish) = {
        let mut store = state.store().map_err(Store)?;
        let existing = store.source(&source.id);
        if existing.is_some_and(|saved| {
            change == SourceKeyChange::Create || saved.secret_ref != source.secret_ref
        }) {
            return Err(Store(LocalPoolError::new(
                ErrorCode::Conflict,
                "source already exists or its credential reference changed",
            )));
        }
        if change == SourceKeyChange::Rotate && existing.is_none() {
            return Err(Store(LocalPoolError::new(
                ErrorCode::NotFound,
                "source not found",
            )));
        }
        let publish = change != SourceKeyChange::Import
            || source.in_pool
            || existing.is_some_and(|existing| existing.in_pool);
        let previous_key = secret_store::load(&source.secret_ref).map_err(Secret)?;
        if change == SourceKeyChange::Rotate && previous_key.is_none() {
            return Err(Secret(LocalPoolError::new(
                ErrorCode::NotFound,
                "source secret is missing",
            )));
        }
        store.invalidate_source_refresh(&source.id).map_err(Store)?;
        let key_changed = previous_key.as_deref() != Some(api_key);
        if key_changed {
            secret_store::save(&source.secret_ref, api_key).map_err(Secret)?;
        }
        let saved = store.save_source_with_rollback(source).map_err(|error| {
            Store(if key_changed {
                match restore_key(&source.secret_ref, previous_key.as_deref()) {
                    Ok(()) => error,
                    Err(restore) => LocalPoolError::new(
                        ErrorCode::RecoveryRequired,
                        format!("{error}; failed to restore source secret: {restore}"),
                    ),
                }
            } else {
                error
            })
        })?;
        (saved, previous_key, key_changed, publish)
    };
    if publish {
        restart_or_rollback(state, || {
            if state.store()?.rollback_saved_source(&saved)? && key_changed {
                restore_key(&source.secret_ref, previous_key.as_deref())?;
            }
            Ok(())
        })
        .await
        .map_err(Gateway)?;
    }
    Ok(())
}

/// The caller holds the setup guard through removal and secret cleanup.
pub(in crate::local_pool) async fn delete_source(
    state: &DesktopState,
    source_id: &str,
) -> Result<()> {
    let secret_ref = state
        .store()?
        .source(source_id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?
        .secret_ref
        .clone();
    let previous_key = secret_store::load(&secret_ref)?;
    let _dispatch_fences = fence_source_dispatch(state, source_id).await;
    let removed = state.store()?.remove_source(source_id)?;
    restart_or_rollback(state, || state.store()?.restore_removed_source(&removed)).await?;

    let Err(cleanup) = secret_store::delete(&secret_ref) else {
        return Ok(());
    };
    if let Some(previous_key) = previous_key {
        let recovery = |action: &str, error: LocalPoolError| {
            LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!("{cleanup}; {action}: {error}"),
            )
        };
        secret_store::save(&secret_ref, &previous_key)
            .map_err(|error| recovery("failed to restore source secret", error))?;
        state
            .store()
            .and_then(|mut store| store.restore_removed_source(&removed))
            .map_err(|error| recovery("failed to restore deleted source", error))?;
        restart_or_rollback(state, || state.store()?.remove_source(source_id).map(drop))
            .await
            .map_err(|error| recovery("failed to restore gateway after source cleanup", error))?;
    }
    Err(cleanup)
}

fn restore_key(secret_ref: &str, previous: Option<&str>) -> Result<()> {
    match previous {
        Some(previous) => secret_store::save(secret_ref, previous),
        None => secret_store::delete(secret_ref),
    }
}

#[cfg(test)]
mod tests;
