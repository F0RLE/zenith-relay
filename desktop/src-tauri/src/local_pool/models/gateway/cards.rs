use super::{AccountRouteGroup, GatewaySettings, LocalAccountRecord, TrashedLocalAccount};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Local metadata only. A card ID is neither an OAuth identity nor proof that
/// two connections belong together. Only validated routes establish membership.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountCard {
    card_id: String,
    device_profile_id: String,
}

impl AccountCard {
    fn new(device_profile_id: &str) -> Self {
        Self {
            card_id: Uuid::new_v4().to_string(),
            device_profile_id: device_profile_id.to_owned(),
        }
    }
}

/// Indexed by connection, including singletons. Gateway snapshots share the
/// index; only inventory and route changes rebuild it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(transparent)]
pub(in crate::local_pool) struct AccountCards(Arc<BTreeMap<String, AccountCard>>);

impl AccountCards {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::local_pool) fn id(&self, account_id: &str) -> Option<&str> {
        self.0.get(account_id).map(|card| card.card_id.as_str())
    }

    /// The user initiated the attachment from `source`, even when the newly
    /// attached connection becomes selected in the same transaction.
    pub(in crate::local_pool) fn keep_source(&mut self, source: &str, selected: &str) {
        if let Some(card) = self.0.get(source)
            && self.0.get(selected) != Some(card)
        {
            let card = card.clone();
            Arc::make_mut(&mut self.0).insert(selected.to_owned(), card);
        }
    }
}

impl GatewaySettings {
    pub(in crate::local_pool) fn account_device_profile_id<'a>(
        &'a self,
        account_id: &'a str,
    ) -> &'a str {
        self.account_cards.0.get(account_id).map_or_else(
            || self.account_route_scope(account_id).device_profile_id(),
            |card| card.device_profile_id.as_str(),
        )
    }

    pub(in crate::local_pool) fn migrate_account_cards(
        &mut self,
        accounts: &[LocalAccountRecord],
        trash: &[TrashedLocalAccount],
    ) -> bool {
        let previous = self.account_cards.clone();
        // Only legacy profiles derive their device key from the first member.
        // Freeze that key once without changing the grant or browser directory.
        for group in &self.account_routes {
            if self.account_cards.id(&group.selected_account_id).is_none() {
                let legacy = self
                    .account_route_scope(&group.selected_account_id)
                    .device_profile_id();
                let card = AccountCard::new(legacy);
                Arc::make_mut(&mut self.account_cards.0)
                    .insert(group.selected_account_id.clone(), card);
            }
        }
        self.sync_account_cards(accounts, trash, &[]);
        self.account_cards != previous
    }

    pub(in crate::local_pool) fn sync_account_cards(
        &mut self,
        accounts: &[LocalAccountRecord],
        trash: &[TrashedLocalAccount],
        previous_routes: &[AccountRouteGroup],
    ) {
        let active: BTreeSet<_> = accounts.iter().map(|a| a.account.id.as_str()).collect();
        let mut cards = BTreeMap::new();
        let mut claimed = BTreeSet::new();
        let mut profiles = BTreeSet::new();
        let mut assign = |id: &str| {
            let mut card = self
                .account_cards
                .0
                .get(id)
                .filter(|card| !claimed.contains(&card.card_id))
                .cloned()
                .unwrap_or_else(|| AccountCard::new(id));
            // A detached connection may itself have been the legacy profile
            // owner. Never give two independent cards the same device key.
            if !profiles.insert(card.device_profile_id.clone()) {
                card.device_profile_id = format!("account_{}", Uuid::new_v4().simple());
                profiles.insert(card.device_profile_id.clone());
            }
            claimed.insert(card.card_id.clone());
            card
        };
        for group in &self.account_routes {
            let card = assign(&group.selected_account_id);
            for id in &group.account_ids {
                if active.contains(id.as_str()) {
                    cards.insert(id.clone(), card.clone());
                }
            }
        }
        // A group of two disappears on detach. Give the still-selected
        // connection priority over its former peer, regardless of row order.
        let survivors = previous_routes
            .iter()
            .map(|group| group.selected_account_id.as_str())
            .filter(|id| active.contains(id));
        for id in survivors
            .chain(active.iter().copied())
            .chain(trash.iter().map(|entry| entry.record.account.id.as_str()))
        {
            if !cards.contains_key(id) {
                cards.insert(id.to_owned(), assign(id));
            }
        }
        self.account_cards = AccountCards(Arc::new(cards));
    }
}
