use super::super::MAX_PROXY_POOL_ENTRIES;
use super::{ProxyPool, StoredProxy};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use std::collections::{HashMap, HashSet};

impl ProxyPool {
    pub(crate) fn import(&mut self, proxy_urls: &[String], now_ms: u64) -> Result<(usize, usize)> {
        if proxy_urls.is_empty() || proxy_urls.len() > MAX_PROXY_POOL_ENTRIES {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "proxy import must contain between 1 and 1000 entries",
            ));
        }
        let mut known = self
            .entries
            .iter()
            .map(|stored_proxy| stored_proxy.url.clone())
            .collect::<HashSet<_>>();
        let mut added = 0;
        let mut duplicates = 0;
        for proxy_url_text in proxy_urls {
            let url = zenith_relay_core::normalize_proxy_url(proxy_url_text)
                .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
            if !known.insert(url.clone()) {
                duplicates += 1;
                continue;
            }
            self.add_proxy(url, now_ms).ok_or_else(pool_full)?;
            added += 1;
        }
        Ok((added, duplicates))
    }

    /// Account routes were normalized when their credentials were loaded.
    pub(crate) fn reconcile(
        &mut self,
        account_proxies: &[(String, Option<String>)],
        now_ms: u64,
    ) -> bool {
        let mut remaining = account_proxies
            .iter()
            .map(|(account_id, proxy)| (account_id.as_str(), proxy.as_deref()))
            .collect::<HashMap<_, _>>();
        let mut changed = false;
        for stored_proxy in &mut self.entries {
            let previous_count = stored_proxy.assigned_account_ids.len();
            stored_proxy.assigned_account_ids.retain(|account_id| {
                let keep = remaining.get(account_id.as_str()).copied().flatten()
                    == Some(stored_proxy.url.as_str());
                if keep {
                    remaining.remove(account_id.as_str());
                }
                keep
            });
            changed |= previous_count != stored_proxy.assigned_account_ids.len();
        }
        for (account_id, proxy_url) in account_proxies {
            let Some(proxy_url) = proxy_url else { continue };
            if !remaining.contains_key(account_id.as_str()) {
                continue;
            }
            if let Some(index) = self
                .index_for_canonical_url(proxy_url)
                .or_else(|| self.add_proxy(proxy_url.as_str(), now_ms))
            {
                self.entries[index]
                    .assigned_account_ids
                    .push(account_id.clone());
                remaining.remove(account_id.as_str());
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn assign_automatic(&mut self, account_id: &str) -> Option<String> {
        if let Some(stored_proxy) = self.entries.iter().find(|stored_proxy| {
            stored_proxy
                .assigned_account_ids
                .iter()
                .any(|assigned_account_id| assigned_account_id == account_id)
        }) {
            return Some(stored_proxy.url.clone());
        }
        let index = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, stored_proxy)| stored_proxy.assigned_account_ids.len())?
            .0;
        self.assign_index(index, account_id)
    }

    pub(crate) fn assign_id(&mut self, proxy_id: &str, account_id: &str) -> Result<String> {
        let index = self
            .entries
            .iter()
            .position(|stored_proxy| stored_proxy.id == proxy_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "stored proxy not found"))?;
        self.assign_index(index, account_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::InvalidState, "stored proxy is invalid"))
    }

    pub(crate) fn assign_url(
        &mut self,
        proxy_url_text: &str,
        account_id: &str,
        now_ms: u64,
    ) -> Result<String> {
        let url = zenith_relay_core::normalize_proxy_url(proxy_url_text)
            .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
        let index = self
            .index_for_canonical_url(&url)
            .or_else(|| self.add_proxy(url, now_ms))
            .ok_or_else(pool_full)?;
        Ok(self
            .assign_index(index, account_id)
            .expect("stored proxy URL was validated"))
    }

    pub(crate) fn release(&mut self, account_id: &str) {
        for stored_proxy in &mut self.entries {
            stored_proxy
                .assigned_account_ids
                .retain(|assigned_account_id| assigned_account_id != account_id);
        }
    }

    pub(crate) fn delete_many(&mut self, proxy_ids: &[String]) -> Result<()> {
        let proxy_id_set = proxy_ids.iter().map(String::as_str).collect::<HashSet<_>>();
        if proxy_id_set.len() != proxy_ids.len()
            || proxy_id_set.iter().any(|proxy_id| {
                !self
                    .entries
                    .iter()
                    .any(|stored_proxy| stored_proxy.id == *proxy_id)
            })
        {
            return Err(LocalPoolError::new(
                ErrorCode::NotFound,
                "stored proxy not found",
            ));
        }
        if self.entries.iter().any(|stored_proxy| {
            proxy_id_set.contains(stored_proxy.id.as_str())
                && !stored_proxy.assigned_account_ids.is_empty()
        }) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "release the proxy from its accounts before deleting it",
            ));
        }
        self.entries
            .retain(|stored_proxy| !proxy_id_set.contains(stored_proxy.id.as_str()));
        Ok(())
    }

    fn add_proxy(&mut self, canonical_url: impl Into<String>, now_ms: u64) -> Option<usize> {
        let index = self.entries.len();
        if index >= MAX_PROXY_POOL_ENTRIES {
            return None;
        }
        self.entries.push(StoredProxy {
            id: format!("proxy_{}", uuid::Uuid::new_v4().simple()),
            url: canonical_url.into(),
            assigned_account_ids: Vec::new(),
            created_at_ms: now_ms,
            label: None,
            timezone: None,
            timezone_observed_at_ms: None,
            last_check: None,
        });
        Some(index)
    }

    fn assign_index(&mut self, index: usize, account_id: &str) -> Option<String> {
        let url = self.entries.get(index)?.url.clone();
        self.release(account_id);
        self.entries[index]
            .assigned_account_ids
            .push(account_id.to_string());
        Some(url)
    }
}

fn pool_full() -> LocalPoolError {
    LocalPoolError::invalid_state(format!(
        "proxy pool limit of {MAX_PROXY_POOL_ENTRIES} entries is reached"
    ))
}
