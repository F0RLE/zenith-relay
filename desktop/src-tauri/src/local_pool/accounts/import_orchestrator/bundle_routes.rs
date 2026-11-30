use super::ImportItemStatus;
use crate::local_pool::accounts::quota_refresh::ImportItemResult;
use std::collections::{HashMap, HashSet};
use zenith_relay_core::accounts::{BundleRouteHint, ImportPreviewRow};

/// The file's selection can narrow pool admission. It cannot establish a
/// trusted association between grants or change an existing account's route.
pub(super) struct BundleRoutePlan<'a> {
    by_item: HashMap<&'a str, BundleRouteHint>,
}

impl<'a> BundleRoutePlan<'a> {
    pub(super) fn new(rows: &'a [ImportPreviewRow]) -> Self {
        Self {
            by_item: rows
                .iter()
                .filter_map(|row| Some((row.item_id.as_str(), row.bundle_route?)))
                .collect(),
        }
    }

    pub(super) fn contains(&self, item_id: &str) -> bool {
        self.by_item.contains_key(item_id)
    }

    pub(super) fn allows_pool(&self, item_id: &str) -> bool {
        self.by_item.get(item_id).is_none_or(|route| route.selected)
    }

    pub(super) fn unlinked_groups(
        &self,
        results: &[ImportItemResult],
        previously_saved: &HashSet<String>,
    ) -> usize {
        let mut saved = HashMap::<_, usize>::new();
        for item in results {
            if item.status == ImportItemStatus::Succeeded
                && item.created == Some(true)
                && let Some(route) = self.by_item.get(item.item_id.as_str())
            {
                *saved.entry(route.group).or_default() += 1;
            }
        }
        for id in previously_saved {
            if let Some(count) = self
                .by_item
                .get(id.as_str())
                .and_then(|route| saved.get_mut(&route.group))
            {
                *count += 1;
            }
        }
        saved.values().filter(|count| **count > 1).count()
    }
}
