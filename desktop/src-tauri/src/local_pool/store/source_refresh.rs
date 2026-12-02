//! Source incarnations are independent from account/proxy revisions. Neither
//! credentials nor credential hashes are persisted as refresh identity.
use super::{
    LocalPoolStore, STATE_SOURCES,
    refresh_revisions::{advance_revision, reconcile_revisions, valid_revision_index},
    serialize_state,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Range};
use zenith_relay_core::{SourceTransportRecord, scheduler::refresh::RefreshIdentity};

pub(super) const STATE_SOURCE_REVISIONS: &str = "source_refresh_revisions";
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceRefreshRevisions {
    clock: u64,
    sources: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceRefreshFence {
    pub source_id: String,
    revision: u64,
}

pub(crate) struct SavedSource<'a> {
    fence: SourceRefreshFence,
    previous_source: Option<ProviderSourceRecord>,
    source: &'a ProviderSourceRecord,
}

pub(crate) struct PreparedSourceEdit {
    target: usize,
    source: ProviderSourceRecord,
    priorities: Vec<(usize, i32)>,
}

pub(crate) struct SavedSourceEdit {
    // The edited source is first; the rest changed only in priority.
    pub previous: Vec<ProviderSourceRecord>,
    pub updated: Vec<ProviderSourceRecord>,
}

pub(crate) struct RemovedSource {
    index: usize,
    source: ProviderSourceRecord,
}

#[derive(PartialEq, Eq)]
enum SourceEntryWrite {
    Configuration,
    Observation,
}

#[derive(Debug)]
pub(crate) struct AppliedSourceRefresh<'a, T> {
    fence: &'a SourceRefreshFence,
    pub previous_source: ProviderSourceRecord,
    pub source: ProviderSourceRecord,
    pub refresh_result: T,
}

impl SourceRefreshFence {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn identity(&self) -> RefreshIdentity {
        RefreshIdentity::new(
            zenith_relay_core::scheduler::source_member_key(&self.source_id),
            self.revision,
            0,
        )
    }

    pub(crate) fn conflict() -> LocalPoolError {
        LocalPoolError::new(ErrorCode::Conflict, "source changed during refresh")
    }
}
impl SourceRefreshRevisions {
    pub(super) fn validate(&self, sources: &[ProviderSourceRecord]) -> Result<()> {
        if !valid_revision_index(
            self.clock,
            &self.sources,
            sources.iter().map(|source| source.id.as_str()),
        ) {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn with_sources(
        &self,
        previous_sources: &[ProviderSourceRecord],
        sources: &[ProviderSourceRecord],
    ) -> Result<Self> {
        let (clock, sources) = reconcile_revisions(
            self.clock,
            &self.sources,
            previous_sources,
            sources,
            |source| source.id.as_str(),
            same_scope,
        )
        .ok_or_else(invalid)?;
        Ok(Self { clock, sources })
    }

    fn with_source_entry(&self, source_id: &str, present: bool) -> Result<Self> {
        let mut updated = self.clone();
        if present {
            let revision = advance_revision(&mut updated.clock).ok_or_else(invalid)?;
            updated.sources.insert(source_id.into(), revision);
        } else {
            updated.sources.remove(source_id);
        }
        Ok(updated)
    }

    fn for_entry_change(
        &self,
        previous: Option<&ProviderSourceRecord>,
        updated: Option<&ProviderSourceRecord>,
    ) -> Result<Option<Self>> {
        match (previous, updated) {
            (Some(previous), Some(updated)) if same_scope(previous, updated) => Ok(None),
            (_, Some(updated)) => self.with_source_entry(&updated.id, true).map(Some),
            (Some(previous), None) => self.with_source_entry(&previous.id, false).map(Some),
            (None, None) => Err(invalid()),
        }
    }
}
impl LocalPoolStore {
    pub(crate) fn source_refresh_scope(
        &self,
        source_id: &str,
    ) -> Result<(&ProviderSourceRecord, SourceRefreshFence)> {
        let source = self
            .source(source_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        Ok((source, self.source_refresh_fence(source_id)?))
    }

    /// Looks up the revision for a source already found under the store lock.
    pub(crate) fn source_refresh_fence(&self, source_id: &str) -> Result<SourceRefreshFence> {
        let revision = self
            .source_refresh_revisions
            .sources
            .get(source_id)
            .copied()
            .ok_or_else(invalid)?;
        Ok(SourceRefreshFence {
            source_id: source_id.into(),
            revision,
        })
    }
    pub(crate) fn ensure_source_refresh_current(&self, fence: &SourceRefreshFence) -> Result<()> {
        if self.source_refresh_revisions.sources.get(&fence.source_id) != Some(&fence.revision) {
            return Err(SourceRefreshFence::conflict());
        }
        Ok(())
    }

    pub(crate) fn source_at_refresh_fence(
        &self,
        fence: &SourceRefreshFence,
    ) -> Result<&ProviderSourceRecord> {
        self.ensure_source_refresh_current(fence)?;
        self.source(&fence.source_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))
    }

    /// Catalog discovery can normalize the endpoint without advancing the revision.
    pub(crate) fn source_at_refresh_endpoint(
        &self,
        fence: &SourceRefreshFence,
        expected_base_url: &str,
    ) -> Result<&ProviderSourceRecord> {
        let source = self.source_at_refresh_fence(fence)?;
        if source.base_url != expected_base_url {
            return Err(SourceRefreshFence::conflict());
        }
        Ok(source)
    }

    pub(crate) fn invalidate_source_refresh(&mut self, source_id: &str) -> Result<()> {
        if !self
            .source_refresh_revisions
            .sources
            .contains_key(source_id)
        {
            return Ok(());
        }
        let updated_revisions = self
            .source_refresh_revisions
            .with_source_entry(source_id, true)?;
        self.database.replace_state_json(&[(
            STATE_SOURCE_REVISIONS,
            serialize_state(&updated_revisions)?,
        )])?;
        self.source_refresh_revisions = updated_revisions;
        self.notify_refresh_changed();
        Ok(())
    }

    pub fn upsert_source(&mut self, source: ProviderSourceRecord) -> Result<()> {
        self.write_source_record(source).map(drop)
    }

    pub(crate) fn save_source_with_rollback<'a>(
        &mut self,
        source: &'a ProviderSourceRecord,
    ) -> Result<SavedSource<'a>> {
        let previous_source = self.write_source_record(source.clone())?;
        Ok(SavedSource {
            fence: self.source_refresh_fence(&source.id)?,
            previous_source,
            source,
        })
    }

    /// The setup guard keeps source positions stable through commit and publication.
    pub(crate) fn prepare_source_edit(
        &self,
        mut source: ProviderSourceRecord,
        priorities: &BTreeMap<String, i32>,
    ) -> Result<PreparedSourceEdit> {
        let target = self
            .source_index(&source.id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        let mut reordered = Vec::new();
        if !priorities.is_empty() {
            reordered.extend(
                self.sources
                    .iter()
                    .enumerate()
                    .filter(|(_, saved)| priorities.contains_key(&saved.id))
                    .map(|(index, saved)| (index, saved.id.as_str(), saved.priority)),
            );
            zenith_relay_core::apply_source_priorities(
                &mut reordered,
                priorities,
                |(_, id, _)| id,
                |(_, _, saved), priority| *saved = priority,
            )
            .map_err(|_| LocalPoolError::invalid_state("source priority target not found"))?;
        }
        let priorities = reordered
            .into_iter()
            .filter_map(|(index, _, priority)| {
                if index == target {
                    source.priority = priority;
                    return None;
                }
                (self.sources[index].priority != priority).then_some((index, priority))
            })
            .collect();
        Ok(PreparedSourceEdit {
            target,
            source,
            priorities,
        })
    }

    pub(crate) fn save_source_edit(
        &mut self,
        edit: PreparedSourceEdit,
    ) -> Result<Option<SavedSourceEdit>> {
        let PreparedSourceEdit {
            target,
            mut source,
            priorities,
        } = edit;
        let current = &self.sources[target];
        source.in_pool = current.in_pool;
        source.secret_ref.clone_from(&current.secret_ref);
        source.last_used_at.clone_from(&current.last_used_at);
        source.last_test_at.clone_from(&current.last_test_at);
        source
            .last_test_status
            .clone_from(&current.last_test_status);
        source.last_error.clone_from(&current.last_error);
        if priorities.is_empty() && &source == current {
            return Ok(None);
        }
        let revisions = self
            .source_refresh_revisions
            .for_entry_change(Some(current), Some(&source))?;
        let mut edits = vec![(target, source)];
        edits.extend(priorities.into_iter().map(|(index, priority)| {
            let mut source = self.sources[index].clone();
            source.priority = priority;
            (index, source)
        }));
        let by_index = edits
            .iter()
            .map(|(index, source)| (*index, source))
            .collect::<BTreeMap<_, _>>();
        self.persist_source_inventory(
            self.sources
                .iter()
                .enumerate()
                .map(|(index, source)| by_index.get(&index).copied().unwrap_or(source)),
            revisions.as_ref(),
        )?;
        let updated = edits.iter().map(|(_, source)| source.clone()).collect();
        let previous = edits
            .into_iter()
            .map(|(index, source)| std::mem::replace(&mut self.sources[index], source))
            .collect();
        self.publish_source_revisions(revisions, false);
        Ok(Some(SavedSourceEdit { previous, updated }))
    }

    /// The same setup guard still owns the settings; use the latest observations.
    pub(crate) fn rollback_source_edit(&mut self, saved: SavedSourceEdit) -> Result<()> {
        let mut previous = saved.previous.into_iter();
        let source = previous.next().ok_or_else(invalid)?;
        let priorities = previous
            .map(|source| (source.id, source.priority))
            .collect();
        let edit = self.prepare_source_edit(source, &priorities)?;
        self.save_source_edit(edit).map(drop)
    }

    pub(crate) fn remove_source(&mut self, source_id: &str) -> Result<RemovedSource> {
        let index = self
            .source_index(source_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        let source = self
            .commit_source_entry(index..index + 1, None, SourceEntryWrite::Configuration)?
            .ok_or_else(invalid)?;
        Ok(RemovedSource { index, source })
    }

    pub(crate) fn restore_removed_source(&mut self, removed: &RemovedSource) -> Result<()> {
        if self.source(&removed.source.id).is_some() {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source was replaced before deletion could be rolled back",
            ));
        }
        self.commit_source_entry(
            removed.index..removed.index,
            Some(removed.source.clone()),
            SourceEntryWrite::Configuration,
        )
        .map(drop)
    }

    fn write_source_record(
        &mut self,
        mut source: ProviderSourceRecord,
    ) -> Result<Option<ProviderSourceRecord>> {
        let index = self.source_index(&source.id).unwrap_or(self.sources.len());
        if let Some(previous) = self.sources.get(index) {
            source.last_used_at.clone_from(&previous.last_used_at);
            if previous == &source {
                return Ok(Some(source));
            }
        }
        let end = (index + 1).min(self.sources.len());
        self.commit_source_entry(index..end, Some(source), SourceEntryWrite::Configuration)
    }

    pub(crate) fn apply_source_refresh<'a, T>(
        &mut self,
        fence: &'a SourceRefreshFence,
        apply: impl FnOnce(&mut ProviderSourceRecord) -> Result<T>,
    ) -> Result<AppliedSourceRefresh<'a, T>> {
        self.ensure_source_refresh_current(fence)?;
        let index = self.source_index(&fence.source_id).ok_or_else(invalid)?;
        let mut source = self.sources[index].clone();
        let refresh_result = apply(&mut source)?;
        if source.id != fence.source_id {
            return Err(invalid());
        }
        let previous_source = self
            .commit_source_entry(
                index..index + 1,
                Some(source),
                SourceEntryWrite::Observation,
            )?
            .ok_or_else(invalid)?;
        Ok(AppliedSourceRefresh {
            fence,
            previous_source,
            source: self.sources[index].clone(),
            refresh_result,
        })
    }

    pub(crate) fn rollback_saved_source(&mut self, saved: &SavedSource<'_>) -> Result<bool> {
        self.rollback_source(&saved.fence, saved.previous_source.as_ref(), saved.source)
    }

    pub(crate) fn rollback_source_refresh<T>(
        &mut self,
        applied: &AppliedSourceRefresh<'_, T>,
    ) -> Result<bool> {
        self.rollback_source(
            applied.fence,
            Some(&applied.previous_source),
            &applied.source,
        )
    }

    /// A replaced or edited source no longer belongs to this operation.
    fn rollback_source(
        &mut self,
        fence: &SourceRefreshFence,
        previous: Option<&ProviderSourceRecord>,
        attempted: &ProviderSourceRecord,
    ) -> Result<bool> {
        if self.ensure_source_refresh_current(fence).is_err() {
            return Ok(false);
        }
        let index = self.source_index(&fence.source_id).ok_or_else(invalid)?;
        let current = &self.sources[index];
        // Runtime assembly can change last_error without replacing the record.
        let mut expected = attempted.clone();
        expected.last_used_at.clone_from(&current.last_used_at);
        expected.last_error.clone_from(&current.last_error);
        if current != &expected {
            return Ok(false);
        }
        let restored = previous.cloned().map(|mut restored| {
            restored.last_used_at.clone_from(&current.last_used_at);
            restored
        });
        self.commit_source_entry(index..index + 1, restored, SourceEntryWrite::Configuration)?;
        Ok(true)
    }

    fn source_index(&self, source_id: &str) -> Option<usize> {
        self.sources
            .iter()
            .position(|source| source.id == source_id)
    }

    fn commit_source_entry(
        &mut self,
        range: Range<usize>,
        source: Option<ProviderSourceRecord>,
        write: SourceEntryWrite,
    ) -> Result<Option<ProviderSourceRecord>> {
        let previous = self.sources.get(range.clone()).ok_or_else(invalid)?.first();
        let observation = write == SourceEntryWrite::Observation;
        let revisions = if observation {
            None
        } else {
            self.source_refresh_revisions
                .for_entry_change(previous, source.as_ref())?
        };
        self.persist_source_inventory(
            self.sources[..range.start]
                .iter()
                .chain(source.as_ref())
                .chain(&self.sources[range.end..]),
            revisions.as_ref(),
        )?;
        let previous_source = self.sources.splice(range, source).next();
        self.publish_source_revisions(revisions, observation);
        Ok(previous_source)
    }

    fn persist_source_inventory<'a>(
        &self,
        sources: impl Iterator<Item = &'a ProviderSourceRecord>,
        revisions: Option<&SourceRefreshRevisions>,
    ) -> Result<()> {
        // Serialize the full list for its size limit, borrowing unchanged rows.
        let sources = sources.collect::<Vec<_>>();
        let mut entries = vec![(STATE_SOURCES, serialize_state(&sources)?)];
        if let Some(revisions) = revisions {
            entries.push((STATE_SOURCE_REVISIONS, serialize_state(revisions)?));
        }
        self.database.replace_state_json(&entries)
    }

    fn publish_source_revisions(
        &mut self,
        revisions: Option<SourceRefreshRevisions>,
        observation: bool,
    ) {
        let refresh_changed = observation || revisions.is_some();
        if let Some(revisions) = revisions {
            self.source_refresh_revisions = revisions;
        }
        if refresh_changed {
            self.notify_refresh_changed();
        }
    }
}
fn same_scope(
    previous_source: &ProviderSourceRecord,
    updated_source: &ProviderSourceRecord,
) -> bool {
    previous_source.enabled == updated_source.enabled
        && previous_source.transport_identity() == updated_source.transport_identity()
        && previous_source.has_manual_catalog() == updated_source.has_manual_catalog()
}
fn invalid() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        "source refresh revisions are invalid",
    )
}
