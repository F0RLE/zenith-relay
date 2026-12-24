use super::{ImportItemError, ItemResult, SourceIdentity};
use crate::local_pool::{error::Result as LocalResult, state::DesktopState, store::secret_store};
use std::collections::HashMap;
use zenith_relay_core::error_codes;

enum SavedSource {
    Unique(String),
    Ambiguous,
}

pub(super) struct SourceImportTargets {
    by_identity: HashMap<SourceIdentity, SavedSource>,
}

impl SourceImportTargets {
    pub(super) fn load(state: &DesktopState) -> ItemResult<Self> {
        let sources = state
            .store()
            .map_err(|_| source_store_unavailable())?
            .sources()
            .iter()
            .filter(|source| !source.expiring_grant())
            .map(|source| {
                (
                    source.id.clone(),
                    source.base_url.clone(),
                    source.secret_ref.clone(),
                )
            })
            .collect::<Vec<_>>();
        Self::read(sources, secret_store::load)
    }

    pub(super) fn read(
        sources: Vec<(String, String, String)>,
        mut load_key: impl FnMut(&str) -> LocalResult<Option<String>>,
    ) -> ItemResult<Self> {
        let mut targets = Self {
            by_identity: HashMap::with_capacity(sources.len()),
        };
        for (id, base_url, secret_ref) in sources {
            let Some(key) = load_key(&secret_ref).map_err(|_| {
                ImportItemError::new(
                    error_codes::SOURCE_SECRET_STORE_FAILED,
                    "source secret store is unavailable",
                )
            })?
            else {
                continue;
            };
            targets
                .by_identity
                .entry(SourceIdentity::new(&base_url, &key)?)
                .and_modify(|saved| *saved = SavedSource::Ambiguous)
                .or_insert(SavedSource::Unique(id));
        }
        Ok(targets)
    }

    pub(super) fn find(&self, identity: &SourceIdentity) -> ItemResult<Option<&str>> {
        match self.by_identity.get(identity) {
            None => Ok(None),
            Some(SavedSource::Unique(id)) => Ok(Some(id)),
            Some(SavedSource::Ambiguous) => Err(ImportItemError::recovery(
                "multiple local sources have the same credential identity",
            )),
        }
    }

    pub(super) fn record_save(
        &mut self,
        identity: SourceIdentity,
        resolved: Option<SourceIdentity>,
        id: String,
    ) {
        let identity = if let Some(resolved) = resolved {
            self.by_identity.remove(&identity);
            resolved
        } else {
            identity
        };
        self.by_identity.insert(identity, SavedSource::Unique(id));
    }
}

pub(super) fn source_store_unavailable() -> ImportItemError {
    ImportItemError::new(
        error_codes::SOURCE_STORE_FAILED,
        "source store is unavailable",
    )
}
