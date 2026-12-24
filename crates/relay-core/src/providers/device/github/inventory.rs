//! Keep the selection and all rotating credentials in a single atomic vault
//! write. The original one-account payload remains readable without migration.
use super::*;
use crate::providers::connectors::{GrantCapacity, GrantClaim, LoginCandidates};
use std::collections::HashSet;

#[derive(Serialize)]
pub struct SavedProfile {
    #[serde(flatten)]
    pub profile: Profile,
    pub selected: bool,
}

impl Slot {
    fn id(&self) -> &str {
        self.profile_id.as_deref().unwrap_or("legacy")
    }

    fn claim(&self) -> GrantClaim {
        GrantClaim::principal(
            GrantCapacity::derive(
                GitHub.connector_id(),
                &[&self.client, &self.user.id.to_string()],
            ),
            None,
        )
    }

    pub(super) fn profile(&self) -> Profile {
        Profile {
            profile_id: self.id().to_owned(),
            login: self.user.login.clone(),
            expires_at_ms: self.tokens.expires,
            sign_in_required: self.renewing || crate::unix_time_ms() >= self.tokens.refresh_expires,
        }
    }
}

impl PersonalGrant {
    fn slots(&self) -> impl Iterator<Item = &Slot> {
        std::iter::once(&self.0).chain(&self.1)
    }

    fn decode(raw: &str) -> Result<Self, &'static str> {
        let saved = if raw.trim_start().starts_with('[') {
            let (selected, others) = serde_json::from_str(raw).map_err(|_| RECONNECT)?;
            Self(selected, others)
        } else {
            Self(serde_json::from_str(raw).map_err(|_| RECONNECT)?, vec![])
        };
        let mut owners = HashSet::new();
        let mut ids = HashSet::new();
        for slot in saved.slots() {
            if slot.client != saved.0.client
                || !Attempt::valid_client_id(&slot.client)
                || !slot.tokens.valid()
                || !slot.user.valid()
                || !crate::is_ascii_ref(slot.id(), 128)
                || !owners.insert(slot.user.id)
                || !ids.insert(slot.id())
            {
                return Err(MISMATCH);
            }
        }
        Ok(saved)
    }

    pub(super) fn read(client_id: &str, raw: &str) -> Result<Self, &'static str> {
        let saved = Self::decode(raw)?;
        if !GitHub.owns_grant(client_id, &saved) {
            return Err(MISMATCH);
        }
        Ok(saved)
    }

    pub(super) fn encode(&self) -> Result<Zeroizing<String>, &'static str> {
        if self.1.is_empty() {
            serde_json::to_string(&self.0)
        } else {
            serde_json::to_string(&(&self.0, &self.1))
        }
        .map(Zeroizing::new)
        .map_err(|_| FAILED)
    }

    fn select(&mut self, index: usize) {
        if index != 0 {
            std::mem::swap(&mut self.0, &mut self.1[index - 1]);
        }
    }
}

impl Connection {
    /// Retry only the exact interrupted write, never the token exchange.
    pub(super) fn recover(&mut self, store: &impl SecretBackend) -> Result<(), &'static str> {
        if let Some((marker, pending)) = &self.unsaved {
            let current = store.load(SLOT).map_err(|_| STORAGE)?.map(Zeroizing::new);
            if current.as_ref() == Some(marker) {
                store.save(SLOT, &pending.encode()?).map_err(|_| STORAGE)?;
            }
            self.unsaved = None;
        }
        Ok(())
    }

    pub fn profiles(
        store: &impl SecretBackend,
        app: &str,
    ) -> Result<Vec<SavedProfile>, &'static str> {
        let Some(saved) = Self::load(store, app)? else {
            return Ok(vec![]);
        };
        Ok(saved
            .slots()
            .enumerate()
            .map(|(index, slot)| SavedProfile {
                profile: slot.profile(),
                selected: index == 0,
            })
            .collect())
    }

    pub fn select(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        id: &str,
    ) -> Result<Profile, &'static str> {
        self.recover(store)?;
        let mut saved = Self::load(store, app)?.ok_or(RECONNECT)?;
        let index = saved
            .slots()
            .position(|slot| slot.id() == id)
            .ok_or(MISMATCH)?;
        saved.select(index);
        store.save(SLOT, &saved.encode()?).map_err(|_| STORAGE)?;
        Ok(saved.profile())
    }

    /// No configured application is needed to remove the selected local grant.
    pub fn disconnect_selected(
        &mut self,
        store: &impl SecretBackend,
        id: Option<&str>,
    ) -> Result<(), &'static str> {
        let Some(raw) = store.load(SLOT).map_err(|_| STORAGE)?.map(Zeroizing::new) else {
            self.unsaved = None;
            return Ok(());
        };
        let mut saved = PersonalGrant::decode(&raw)?;
        if id.is_some_and(|id| saved.0.id() != id) || (id.is_none() && !saved.1.is_empty()) {
            return Err(MISMATCH);
        }
        if let Some(next) = saved.1.pop() {
            saved.0 = next;
            store.save(SLOT, &saved.encode()?).map_err(|_| STORAGE)?;
        } else {
            store.delete(SLOT).map_err(|_| STORAGE)?;
        }
        self.unsaved = None;
        Ok(())
    }

    pub fn disconnect(&mut self, store: &impl SecretBackend) -> Result<(), &'static str> {
        self.disconnect_selected(store, None)
    }

    /// A generic login may select another *verified* account. A targeted
    /// reauthorization (`finish`) may only replace the current selection.
    pub fn enroll(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        binding: &Binding,
        proxy_id: Option<String>,
        mut grant: PersonalGrant,
    ) -> Result<Profile, &'static str> {
        self.recover(store)?;
        if Self::binding(store, app)? != *binding
            || proxy_id
                .as_deref()
                .is_some_and(|id| !crate::is_ascii_ref(id, 128))
        {
            return Err(MISMATCH);
        }
        grant.0.proxy_id = proxy_id;
        self.save_login(store, app, grant, false)
    }

    pub(super) fn save_login(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        mut grant: PersonalGrant,
        targeted: bool,
    ) -> Result<Profile, &'static str> {
        if !GitHub.owns_grant(app, &grant)
            || !grant.0.user.valid()
            || grant.0.renewing
            || grant.0.tokens.expires <= timestamp()?
            || !grant.1.is_empty()
        {
            return Err(MISMATCH);
        }
        if let Some(mut saved) = Self::load(store, app)? {
            let mut candidates = LoginCandidates::default();
            for (index, slot) in saved.slots().enumerate() {
                candidates.remember(slot.claim(), index);
            }
            match candidates.resolve(&grant.0.claim())? {
                Some(&index) if !targeted || index == 0 => {
                    saved.select(index);
                    if !grant.same_principal(&saved) || grant.0.proxy_id != saved.0.proxy_id {
                        return Err(MISMATCH);
                    }
                    grant.0.profile_id = saved.0.profile_id;
                }
                None if !targeted => {
                    saved.1.push(saved.0);
                }
                _ => return Err(MISMATCH),
            }
            grant.1 = saved.1;
        }
        store.save(SLOT, &grant.encode()?).map_err(|_| STORAGE)?;
        self.unsaved = None;
        Ok(grant.profile())
    }
}
