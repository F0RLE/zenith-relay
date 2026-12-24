use super::{ImportItemStatus, account_lookup::ImportAccountInventory};
use crate::local_pool::{
    accounts::{
        NativeSecretBackend, credentials::CredentialStore, quota_refresh::ImportItemResult,
    },
    commands::account_routes::route_identity,
    models::LocalAccountRecord,
    state::DesktopState,
};
use std::collections::{HashMap, HashSet};
use zenith_relay_core::accounts::{
    AccountRouteGroup, BundleRouteHint, ImportPreviewRow, validate_account_route_groups,
    validate_account_route_principals,
};

/// The file's selection can narrow pool admission. It cannot establish a
/// trusted association between grants or change an existing account's route.
pub(super) struct BundleRoutePlan<'a> {
    by_item: HashMap<&'a str, BundleRouteHint>,
    saved: HashMap<usize, SavedCard<'a>>,
    link: bool,
}

#[derive(Default)]
struct SavedCard<'a> {
    methods: Vec<(bool, &'a LocalAccountRecord)>,
    route: Option<&'a AccountRouteGroup>,
    keep_selection: bool,
    blocked: bool,
}

impl<'a> BundleRoutePlan<'a> {
    pub(super) fn new(
        rows: &'a [ImportPreviewRow],
        preview_at_ms: u64,
        inventory: Option<&'a ImportAccountInventory>,
        link: bool,
        confirmed_saved: &HashSet<String>,
    ) -> Self {
        let mut by_item = HashMap::new();
        let mut saved = HashMap::<_, SavedCard<'a>>::new();
        for row in rows {
            let Some(hint) = row.bundle_route else {
                continue;
            };
            let id = row.item_id.as_str();
            by_item.insert(id, hint);
            let Some(inventory) = inventory else {
                continue;
            };
            let confirmed = link && confirmed_saved.contains(id);
            match inventory.bundle_grant_target(id) {
                Ok(None) if !confirmed && !row.existing => {}
                Ok(Some(record)) if confirmed => {
                    let card = saved.entry(hint.group).or_default();
                    let route = inventory.gateway.account_route_group(&record.account.id);
                    // Only new, unpooled siblings can be waiting for a failed primary.
                    card.keep_selection |= row.existing
                        || record.account.created_at_ms < preview_at_ms
                        || route.is_some()
                        || record.account.in_pool;
                    if !card.methods.is_empty()
                        && (route != card.route || (route.is_none() && card.keep_selection))
                    {
                        card.blocked = true;
                    }
                    card.route = route;
                    card.methods.push((hint.selected, record));
                }
                _ => saved.entry(hint.group).or_default().blocked = true,
            }
        }
        Self {
            by_item,
            saved,
            link: link && inventory.is_some(),
        }
    }

    pub(super) fn allows_pool(&self, item_id: &str) -> bool {
        self.by_item.get(item_id).is_none_or(|route| {
            route.selected
                && !self
                    .saved
                    .get(&route.group)
                    .is_some_and(|card| card.keep_selection)
        })
    }

    pub(super) fn finish(
        &self,
        results: &[ImportItemResult],
        state: &DesktopState,
        credentials: &CredentialStore<NativeSecretBackend>,
    ) -> usize {
        let mut created = HashMap::<_, Vec<_>>::new();
        let mut pending = HashSet::new();
        for item in results {
            let Some(route) = self.by_item.get(item.item_id.as_str()) else {
                continue;
            };
            if item.status == ImportItemStatus::Failed && route.selected && self.link {
                pending.insert(route.group);
            } else if item.status == ImportItemStatus::Succeeded && item.created == Some(true) {
                created
                    .entry(route.group)
                    .or_default()
                    .push((route.selected, item));
            }
        }
        created
            .into_iter()
            .filter(|(group, items)| {
                let saved = self.saved.get(group);
                !pending.contains(group)
                    && (saved.is_some() || items.len() > 1)
                    && (!self.link || !link_card(state, credentials, items, saved))
            })
            .count()
    }
}

// Apply the manual principal checks to every member, never the fresh-login exception.
fn link_card(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    items: &[(bool, &ImportItemResult)],
    saved: Option<&SavedCard<'_>>,
) -> bool {
    if saved.is_some_and(|card| card.blocked) {
        return false;
    }
    let previous = saved.and_then(|card| card.route);
    let existing = saved.map_or(&[][..], |card| card.methods.as_slice());
    if previous.is_some_and(|route| {
        route.account_ids.len() != existing.len()
            || !route
                .account_ids
                .iter()
                .all(|id| existing.iter().any(|(_, record)| &record.account.id == id))
    }) {
        return false;
    }
    let mut records = existing.to_vec();
    for &(preferred, item) in items {
        let Some(record) = item.account.as_ref() else {
            return false;
        };
        records.push((preferred, record));
    }
    let mut preferred = records.iter().filter(|(selected, _)| *selected);
    let Some((_, preferred_record)) = preferred.next() else {
        return false;
    };
    if preferred.next().is_some() {
        return false;
    }
    let selected = if let Some(route) = previous {
        &route.selected_account_id
    } else if saved.is_some_and(|card| card.keep_selection) {
        &existing[0].1.account.id
    } else {
        &preferred_record.account.id
    };
    let mut identities = Vec::new();
    for &(_, record) in &records {
        if record.recovery.is_some() || (record.account.in_pool && &record.account.id != selected) {
            return false;
        }
        let Ok(grant) = credentials.require(&record.account.id) else {
            return false;
        };
        identities.push(route_identity(record, &grant));
    }
    if validate_account_route_principals(&identities.iter().collect::<Vec<_>>()).is_err() {
        return false;
    }
    let Ok(mut store) = state.store() else {
        return false;
    };
    let mut gateway = store.gateway().clone();
    let new = &records[existing.len()..];
    let changed = |record: &LocalAccountRecord, route| {
        store.account(&record.account.id) != Some(record)
            || gateway.account_route_group(&record.account.id) != route
    };
    if existing.iter().any(|(_, record)| changed(record, previous))
        || new.iter().any(|(_, record)| changed(record, None))
    {
        return false;
    }
    if let Some(previous) = previous {
        let Some(route) = gateway.account_routes.iter_mut().find(|r| *r == previous) else {
            return false;
        };
        route
            .account_ids
            .extend(new.iter().map(|(_, record)| record.account.id.clone()));
    } else {
        if let Some((_, source)) = existing.first() {
            gateway
                .account_cards
                .keep_source(&source.account.id, selected);
        }
        gateway.account_routes.push(AccountRouteGroup {
            account_ids: records
                .iter()
                .map(|(_, record)| record.account.id.clone())
                .collect(),
            notes_account_id: Some(selected.clone()),
            selected_account_id: selected.clone(),
        });
    }
    validate_account_route_groups(&gateway.account_routes).is_ok()
        && store.commit_import_routes(gateway).is_ok()
}
