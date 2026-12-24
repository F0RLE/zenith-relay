//! Source incarnations are independent from account/proxy revisions. Neither
//! credentials nor credential hashes are persisted as refresh identity.
use super::{
    LocalPoolStore, STATE_SOURCES,
    refresh_revisions::{advance_revision, reconcile_revisions, valid_revision_index},
    serialize_state,
    vault::SourceWriteId,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Range};
use zenith_relay_core::{
    QUOTA_STALE_AFTER_MS, SourceTransportRecord, quota::ProviderQuota,
    scheduler::refresh::RefreshIdentity,
};

pub(super) const STATE_SOURCE_REVISIONS: &str = "source_refresh_revisions";
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceRefreshRevisions {
    clock: u64,
    sources: BTreeMap<String, u64>,
    // Only a random transaction ID crosses the vault / SQLite boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_secret_write: Option<SourceWriteId>,
    // Only negative evidence with a deadline survives a process restart.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    plan_blocks: BTreeMap<String, ProviderQuota>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceRefreshFence {
    pub source_id: String,
    revision: u64,
}

pub(crate) struct SavedSource<'a> {
    fence: SourceRefreshFence,
    previous_source: Option<ProviderSourceRecord>,
    previous_blocks: Option<ProviderQuota>,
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
    previous_blocks: Option<ProviderQuota>,
}

enum SourceEntryWrite<'a> {
    Configuration,
    Observation,
    Credential {
        id: Option<SourceWriteId>,
        blocks: Option<&'a ProviderQuota>,
    },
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
        let (clock, revisions) = reconcile_revisions(
            self.clock,
            &self.sources,
            previous_sources,
            sources,
            |source| source.id.as_str(),
            same_scope,
        )
        .ok_or_else(invalid)?;
        let mut plan_blocks = self.plan_blocks.clone();
        if !plan_blocks.is_empty() {
            let old = previous_sources
                .iter()
                .map(|s| (s.id.as_str(), s))
                .collect::<BTreeMap<_, _>>();
            let new = sources
                .iter()
                .map(|s| (s.id.as_str(), s))
                .collect::<BTreeMap<_, _>>();
            plan_blocks.retain(|id, _| {
                old.get(id.as_str())
                    .zip(new.get(id.as_str()))
                    .is_some_and(|(a, b)| same_plan(a, b))
            });
        }
        Ok(Self {
            clock,
            sources: revisions,
            last_secret_write: self.last_secret_write,
            plan_blocks,
        })
    }

    fn with_source_entry(&self, source_id: &str, present: bool) -> Result<Self> {
        let mut updated = self.clone();
        if present {
            let revision = advance_revision(&mut updated.clock).ok_or_else(invalid)?;
            updated.sources.insert(source_id.into(), revision);
        } else {
            updated.sources.remove(source_id);
            updated.plan_blocks.remove(source_id);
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
            (_, Some(updated)) => {
                let mut next = self.with_source_entry(&updated.id, true)?;
                if !previous.is_some_and(|old| same_plan(old, updated)) {
                    next.plan_blocks.remove(&updated.id);
                }
                Ok(Some(next))
            }
            (Some(previous), None) => self.with_source_entry(&previous.id, false).map(Some),
            (None, None) => Err(invalid()),
        }
    }
}
impl LocalPoolStore {
    pub(crate) fn last_source_write(&self) -> Option<SourceWriteId> {
        self.source_refresh_revisions.last_secret_write
    }

    pub(crate) fn saved_plan_blocks(
        &self,
        fence: &SourceRefreshFence,
        now: u64,
    ) -> Option<ProviderQuota> {
        if !self
            .source_at_refresh_fence(fence)
            .ok()?
            .personal_subscription()
        {
            return None;
        }
        let saved = self
            .source_refresh_revisions
            .plan_blocks
            .get(&fence.source_id)?;
        let windows: Vec<_> = saved.blocks_at(now, QUOTA_STALE_AFTER_MS).collect();
        (!windows.is_empty()).then_some(ProviderQuota {
            observed_at_ms: saved.observed_at_ms,
            windows,
        })
    }

    pub(crate) fn save_plan_blocks(
        &mut self,
        fence: &SourceRefreshFence,
        quota: &ProviderQuota,
    ) -> Result<()> {
        if !self.source_at_refresh_fence(fence)?.personal_subscription() {
            return Err(SourceRefreshFence::conflict());
        }
        let windows: Vec<_> = quota
            .blocks_at(quota.observed_at_ms, QUOTA_STALE_AFTER_MS)
            .collect();
        let previous = self
            .source_refresh_revisions
            .plan_blocks
            .get(&fence.source_id);
        if previous.map_or(windows.is_empty(), |p| p.windows == windows) {
            return Ok(());
        }
        let mut updated = self.source_refresh_revisions.clone();
        if windows.is_empty() {
            updated.plan_blocks.remove(&fence.source_id);
        } else {
            updated.plan_blocks.insert(
                fence.source_id.clone(),
                ProviderQuota {
                    observed_at_ms: quota.observed_at_ms,
                    windows,
                },
            );
        }
        self.database
            .replace_state_json(&[(STATE_SOURCE_REVISIONS, serialize_state(&updated)?)])?;
        self.source_refresh_revisions = updated;
        Ok(())
    }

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
        self.write_source_record(source, SourceEntryWrite::Configuration)
            .map(drop)
    }

    pub(crate) fn save_source_with_rollback<'a>(
        &mut self,
        source: &'a ProviderSourceRecord,
        write_id: Option<SourceWriteId>,
    ) -> Result<SavedSource<'a>> {
        let previous_blocks = self
            .source_refresh_revisions
            .plan_blocks
            .get(&source.id)
            .cloned();
        let write = match write_id {
            Some(id) => {
                // The vault has verified the same principal (or the claimed
                // rotating grant). A new access token is not a quota reset.
                // Static plan keys, by contrast, can name a different owner.
                let blocks = previous_blocks.as_ref().filter(|_| {
                    source.expiring_grant()
                        && self
                            .source(&source.id)
                            .is_some_and(|old| old.expiring_grant() && same_plan(old, source))
                });
                SourceEntryWrite::Credential {
                    id: Some(id),
                    blocks,
                }
            }
            None => SourceEntryWrite::Configuration,
        };
        let previous_source = self.write_source_record(source.clone(), write)?;
        Ok(SavedSource {
            fence: self.source_refresh_fence(&source.id)?,
            previous_source,
            previous_blocks,
            source,
        })
    }

    /// A fixed cost belongs to the physical plan, not a model, credential
    /// revision or protocol. It never needs a runtime restart or a fetch.
    pub(crate) fn set_source_subscription_cost(
        &mut self,
        id: &str,
        cost: Option<u64>,
    ) -> Result<()> {
        let mut source = self
            .source(id)
            .cloned()
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        if !source.personal_subscription() {
            return Err(LocalPoolError::invalid_state(
                "expected a subscription connection",
            ));
        }
        source.purchase_cost_micro_usd = cost;
        source
            .validate_price_overrides()
            .map_err(LocalPoolError::invalid_state)?;
        let edit = self.prepare_source_edit(source, &BTreeMap::new())?;
        self.save_source_edit(edit).map(drop)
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
        source.catalog_issue.clone_from(&current.catalog_issue);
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

    pub(crate) fn remove_source(
        &mut self,
        source_id: &str,
        write_id: SourceWriteId,
    ) -> Result<RemovedSource> {
        let index = self
            .source_index(source_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
        let previous_blocks = self
            .source_refresh_revisions
            .plan_blocks
            .get(source_id)
            .cloned();
        let write = SourceEntryWrite::Credential {
            id: Some(write_id),
            blocks: None,
        };
        let source = self
            .commit_source_entry(index..index + 1, None, write)?
            .ok_or_else(invalid)?;
        Ok(RemovedSource {
            index,
            source,
            previous_blocks,
        })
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
            SourceEntryWrite::Credential {
                id: None,
                blocks: removed.previous_blocks.as_ref(),
            },
        )
        .map(drop)
    }

    fn write_source_record(
        &mut self,
        mut source: ProviderSourceRecord,
        write: SourceEntryWrite<'_>,
    ) -> Result<Option<ProviderSourceRecord>> {
        let index = self.source_index(&source.id).unwrap_or(self.sources.len());
        if let Some(previous) = self.sources.get(index) {
            source.last_used_at.clone_from(&previous.last_used_at);
            if previous == &source && matches!(write, SourceEntryWrite::Configuration) {
                return Ok(Some(source));
            }
        }
        let end = (index + 1).min(self.sources.len());
        self.commit_source_entry(index..end, Some(source), write)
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
        self.rollback_source(
            &saved.fence,
            saved.previous_source.as_ref(),
            saved.source,
            SourceEntryWrite::Credential {
                id: None,
                blocks: saved.previous_blocks.as_ref(),
            },
        )
    }

    pub(crate) fn rollback_source_refresh<T>(
        &mut self,
        applied: &AppliedSourceRefresh<'_, T>,
    ) -> Result<bool> {
        self.rollback_source(
            applied.fence,
            Some(&applied.previous_source),
            &applied.source,
            SourceEntryWrite::Configuration,
        )
    }

    /// A replaced or edited source no longer belongs to this operation.
    fn rollback_source(
        &mut self,
        fence: &SourceRefreshFence,
        previous: Option<&ProviderSourceRecord>,
        attempted: &ProviderSourceRecord,
        write: SourceEntryWrite<'_>,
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
        self.commit_source_entry(index..index + 1, restored, write)?;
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
        write: SourceEntryWrite<'_>,
    ) -> Result<Option<ProviderSourceRecord>> {
        let previous = self.sources.get(range.clone()).ok_or_else(invalid)?.first();
        let observation = matches!(write, SourceEntryWrite::Observation);
        let revisions = match write {
            SourceEntryWrite::Observation => None,
            SourceEntryWrite::Configuration => self
                .source_refresh_revisions
                .for_entry_change(previous, source.as_ref())?,
            SourceEntryWrite::Credential { id, blocks } => {
                let source_id = &source.as_ref().or(previous).ok_or_else(invalid)?.id;
                let mut next = self
                    .source_refresh_revisions
                    .with_source_entry(source_id, source.is_some())?;
                next.last_secret_write = id;
                if let Some(blocks) = blocks {
                    next.plan_blocks.insert(source_id.clone(), blocks.clone());
                } else {
                    next.plan_blocks.remove(source_id);
                }
                Some(next)
            }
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
fn same_plan(previous: &ProviderSourceRecord, updated: &ProviderSourceRecord) -> bool {
    previous.personal_subscription()
        && previous.key_access.map(|a| a.connector) == updated.key_access.map(|a| a.connector)
        && previous.secret_ref == updated.secret_ref
        && previous.base_url == updated.base_url
}

fn same_scope(
    previous_source: &ProviderSourceRecord,
    updated_source: &ProviderSourceRecord,
) -> bool {
    previous_source.enabled == updated_source.enabled
        && previous_source.key_access.map(|a| a.connector)
            == updated_source.key_access.map(|a| a.connector)
        && previous_source.transport_identity() == updated_source.transport_identity()
        && previous_source.has_manual_catalog() == updated_source.has_manual_catalog()
}
fn invalid() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        "source refresh revisions are invalid",
    )
}
