#[cfg(test)]
use super::credentials::StoredCodexCredentials;
#[cfg(test)]
use crate::local_pool::{error::ErrorCode, models::GatewaySettings};
#[cfg(test)]
use zenith_relay_core::protocol::ProxyMode;

pub(crate) mod check;
pub(crate) mod diagnose;
pub(crate) mod speed;

pub const COMMON_PROXY_SECRET_REF: &str = "proxy:common";
pub const PROXY_POOL_SECRET_REF: &str = "proxy:pool";
const PROXY_POOL_VERSION: u32 = 2;
const MAX_PROXY_POOL_ENTRIES: usize = 1_000;

pub(crate) fn is_proxy_id(proxy_id: &str) -> bool {
    let bytes = proxy_id.as_bytes();
    (1..=80).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'-'))
}

pub(crate) mod observations;
mod pool;
mod refresh;
mod selection;

pub use pool::ProxyPoolSummary;
pub(crate) use pool::{ProxyPool, ProxyRefreshScope};
pub use refresh::ProxyRefreshClient;
#[cfg(test)]
use selection::choose_proxy_url;
#[cfg(test)]
pub use selection::proxy_status;
pub use selection::{
    ProxyRoute, common_proxy_config, common_proxy_url, effective_proxy_config, effective_proxy_url,
    ensure_account_proxy, proxy_route_is_usable, proxy_route_status,
};
pub(crate) use selection::{
    common_proxy_summary, resolve_effective_proxy, saved_account_proxy_url,
};

#[cfg(test)]
mod tests {
    use super::selection::account_proxy_pool_id;
    use super::*;

    #[test]
    fn proxy_export_round_trips_addresses_and_credentials_without_assignments() {
        let urls = [
            "http://demo-user:p%40ss@[2001:db8::1]:8080/",
            "https://backup.example.test:4443/",
        ];
        let mut pool = ProxyPool::default();
        pool.import(&urls.map(str::to_owned), 1).unwrap();
        let ids = pool
            .summary()
            .entries
            .into_iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>();
        pool.assign_id(&ids[0], "synthetic-account").unwrap();
        pool.rename(&ids[0], "Work proxy").unwrap();
        let before = pool.summary();

        let content = pool.export_text(&ids).unwrap();
        assert_eq!(content, format!("{}\n", urls.join("\n")));
        assert_eq!(
            pool.export_text(&ids[1..]).unwrap(),
            format!("{}\n", urls[1])
        );
        assert_eq!(pool.summary(), before);

        let mut restored = ProxyPool::default();
        let lines = content.lines().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(restored.import(&lines, 2).unwrap(), (2, 0));
        for (entry, url) in restored.summary().entries.iter().zip(urls) {
            assert_eq!(restored.stored_url(&entry.id).unwrap(), url);
            assert!(entry.assigned_account_ids.is_empty());
            assert!(entry.label.is_none());
        }
        assert_eq!(pool.import(&lines, 3).unwrap(), (0, 2));
    }

    #[test]
    fn proxy_export_rejects_empty_duplicate_oversized_and_stale_selections() {
        let mut pool = ProxyPool::default();
        assert_eq!(
            pool.export_text(&[]).unwrap_err().code,
            ErrorCode::InvalidState
        );
        pool.import(&["proxy.example.test:8080".into()], 1).unwrap();
        let id = &pool.summary().entries[0].id;
        for ids in [
            vec![id.clone(), id.clone()],
            vec![id.clone(); MAX_PROXY_POOL_ENTRIES + 1],
        ] {
            assert_eq!(
                pool.export_text(&ids).unwrap_err().code,
                ErrorCode::InvalidState
            );
        }
        assert_eq!(
            pool.export_text(&[id.clone(), "proxy_removed".into()])
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn proxy_names_round_trip_without_changing_routes_and_can_be_cleared() {
        let mut pool = ProxyPool::default();
        pool.import(&["http://proxy.example.test:8080".into()], 1)
            .unwrap();
        let id = pool.summary().entries[0].id.clone();
        pool.assign_id(&id, "synthetic-account").unwrap();
        let before = pool.summary();
        pool.rename(&id, "  Рабочий прокси  ").unwrap();
        let named = pool.summary();
        assert_eq!(named.entries[0].label.as_deref(), Some("Рабочий прокси"));
        assert_eq!(named.entries[0].endpoint, before.entries[0].endpoint);
        assert_eq!(
            named.entries[0].assigned_account_ids,
            before.entries[0].assigned_account_ids
        );
        assert_eq!(named.entries[0].id, id);
        assert_eq!(named.entries[0].created_at_ms, 1);
        let restored = ProxyPool::from_json(&serde_json::to_string(&pool).unwrap()).unwrap();
        assert_eq!(restored.summary(), named);
        for invalid in ["x".repeat(81), "line\nbreak".into(), "control\0name".into()] {
            assert!(pool.rename(&id, &invalid).is_err());
            assert_eq!(pool.summary(), named);
        }
        assert!(pool.rename("missing", "name").is_err());
        pool.rename(&id, " ").unwrap();
        assert_eq!(pool.summary(), before);
        let document = serde_json::to_value(&pool).unwrap();
        assert!(document["entries"][0].get("label").is_none());
        assert_eq!(
            ProxyPool::from_json(&document.to_string())
                .unwrap()
                .summary(),
            before
        );
    }

    #[test]
    fn source_proxy_resolves_only_a_stored_valid_proxy() {
        let mut pool = ProxyPool::default();
        pool.import(&["http://user:secret@host.example:8080".to_string()], 1)
            .unwrap();
        let proxy_id = pool.summary().entries[0].id.clone();

        assert_eq!(pool.source_url(None).unwrap(), None);
        assert_eq!(
            pool.source_url(Some(&proxy_id)).unwrap().as_deref(),
            Some("http://user:secret@host.example:8080/")
        );
        assert!(
            pool.source_url(Some("proxy_missing")).is_err(),
            "a missing proxy must not fall back to a direct connection"
        );
    }

    #[test]
    fn stored_proxy_is_found_by_its_normalized_url() {
        let mut pool = ProxyPool::default();
        pool.import(&["http://user:secret@host.example:8080".to_string()], 1)
            .unwrap();
        let proxy_id = pool.summary().entries[0].id.clone();
        let stored_url = pool.stored_url(&proxy_id).unwrap();

        assert_eq!(pool.id_for_url(&stored_url), Some(proxy_id.clone()));
        assert_eq!(
            pool.id_for_url("http://user:secret@host.example:8080"),
            Some(proxy_id)
        );
        assert_eq!(pool.id_for_url("http://other.example:8080/"), None);
    }

    #[test]
    fn account_proxy_identity_follows_credentials_including_inherited_and_direct_routes() {
        let mut pool = ProxyPool::default();
        pool.import(
            &[
                "http://old.example:8080".into(),
                "http://new.example:8080".into(),
            ],
            1,
        )
        .unwrap();
        let old_id = pool.summary().entries[0].id.clone();
        let new_id = pool.summary().entries[1].id.clone();
        pool.assign_id(&old_id, "account").unwrap();
        let inherited = credentials_without_proxy();
        let explicit = inherited
            .clone()
            .with_proxy_url(Some("http://new.example:8080".into()))
            .unwrap();
        assert_eq!(pool.proxy_id_for_account("account"), Some(old_id.clone()));
        assert_eq!(
            account_proxy_pool_id(&pool, &explicit, Some(&old_id)),
            Some(new_id)
        );
        assert_eq!(
            account_proxy_pool_id(&pool, &inherited, Some(&old_id)),
            Some(old_id.clone())
        );
        assert_eq!(account_proxy_pool_id(&pool, &inherited, None), None);
        let direct = inherited.with_proxy_route(None, true).unwrap();
        assert_eq!(account_proxy_pool_id(&pool, &direct, Some(&old_id)), None);
    }

    #[test]
    fn account_proxy_overrides_common_and_missing_common_fails_closed() {
        let account = choose_proxy_url(Some("http://account.example:8080/"), false, true, || {
            panic!("common proxy must not be loaded for an account override")
        })
        .unwrap();
        assert_eq!(account.as_deref(), Some("http://account.example:8080/"));

        assert_eq!(
            choose_proxy_url(None, true, true, || panic!("common proxy must be bypassed")).unwrap(),
            None
        );
        let error = choose_proxy_url(None, false, true, || Ok(None)).unwrap_err();
        assert!(matches!(error.code, ErrorCode::SecretStoreUnavailable));
        assert_eq!(
            choose_proxy_url(None, false, false, || Ok(None)).unwrap(),
            None
        );
    }

    #[test]
    fn required_proxy_blocks_direct_account_egress() {
        let settings = GatewaySettings {
            account_proxy_required: true,
            ..Default::default()
        };
        assert!(ensure_account_proxy(&settings, None::<()>).is_err());
        assert!(ensure_account_proxy(&settings, Some(())).is_ok());
        assert_eq!(
            proxy_status(&settings, &credentials_without_proxy(), false),
            (ProxyMode::Direct, false)
        );
    }

    #[test]
    fn stored_proxy_is_deduplicated_redacted_and_automatically_shared() {
        let mut pool = ProxyPool::default();
        let proxy_inputs = vec![
            "host.example:8080:user:secret".to_string(),
            "http://user:secret@host.example:8080".to_string(),
        ];
        assert_eq!(pool.import(&proxy_inputs, 1).unwrap(), (1, 1));

        assert!(pool.assign_automatic("account-a").is_some());
        assert!(pool.assign_automatic("account-b").is_some());
        let summary = pool.summary();
        assert_eq!(summary.assigned, 1);
        assert_eq!(summary.entries[0].assigned_account_ids.len(), 2);
        assert_eq!(summary.entries[0].endpoint, "http://host.example:8080");
        assert!(!summary.entries[0].endpoint.contains("secret"));

        pool.release("account-a");
        assert_eq!(
            pool.summary().entries[0].assigned_account_ids,
            ["account-b"]
        );
    }

    #[test]
    fn reconciliation_keeps_proxy_identity_and_reports_only_assignment_changes() {
        let mut pool = ProxyPool::default();
        let first = pool
            .assign_url("first.example.test:8080", "kept", 1)
            .unwrap();
        pool.assign_url(&first, "moved", 1).unwrap();
        pool.assign_url(&first, "released", 1).unwrap();
        let id = pool.id_for_url(&first).unwrap();
        pool.rename(&id, "Original").unwrap();
        let initial = pool.summary();
        let mut routes = [
            ("kept".into(), Some(first.clone())),
            ("moved".into(), Some(first)),
            ("released".into(), None),
        ];

        assert!(pool.reconcile(&routes, 2));
        let after_release = pool.summary();
        assert_eq!(
            after_release.entries[0].assigned_account_ids,
            ["kept", "moved"]
        );
        assert!(!pool.reconcile(&routes, 3));
        assert_eq!(pool.summary(), after_release);

        let new_proxy = "http://new.example.test:8080/";
        routes[1].1 = Some(new_proxy.into());
        routes[2].1 = Some(new_proxy.into());
        assert!(pool.reconcile(&routes, 4));
        assert!(!pool.reconcile(&routes, 5));
        let updated = pool.summary();
        assert_eq!(updated.entries.len(), 2);
        let original = &updated.entries[0];
        let added = &updated.entries[1];
        assert_eq!(original.id, initial.entries[0].id);
        assert_eq!(original.label.as_deref(), Some("Original"));
        assert_eq!(original.created_at_ms, 1);
        assert_eq!(original.assigned_account_ids, ["kept"]);
        assert_eq!(added.created_at_ms, 4);
        assert_eq!(added.assigned_account_ids, ["moved", "released"]);
        assert_eq!(pool.assign_url(new_proxy, "moved", 6).unwrap(), new_proxy);
        assert_eq!(pool.summary().total, 2);
    }

    #[test]
    fn a_full_pool_can_reconcile_a_saved_route_but_cannot_add_another_proxy() {
        let mut pool = ProxyPool::default();
        let urls = (0..MAX_PROXY_POOL_ENTRIES)
            .map(|index| format!("http://proxy.example.test:{}/", 8_000 + index))
            .collect::<Vec<_>>();
        assert_eq!(pool.import(&urls, 1).unwrap(), (MAX_PROXY_POOL_ENTRIES, 0));
        let existing = urls.last().unwrap();
        let missing = "http://missing.example.test:8080/";
        let routes = [
            ("unregistered".into(), Some(missing.into())),
            ("saved".into(), Some(existing.clone())),
        ];

        assert!(pool.reconcile(&routes, 2));
        assert!(!pool.reconcile(&routes, 3));
        assert_eq!(
            pool.proxy_id_for_account("saved"),
            pool.id_for_url(existing)
        );
        assert!(pool.proxy_id_for_account("unregistered").is_none());
        assert_eq!(
            pool.assign_url(missing, "unregistered", 4)
                .unwrap_err()
                .code,
            ErrorCode::InvalidState
        );
        assert_eq!(pool.summary().total, MAX_PROXY_POOL_ENTRIES);
    }

    #[test]
    fn legacy_proxy_pool_and_declared_location_are_preserved() {
        let legacy = r#"{
            "version": 1,
            "entries": [{
                "id": "proxy_old",
                "url": "http://user__cr.us%3Bregion.ca:secret@host.example:8080/",
                "assignedAccountId": "account-a",
                "createdAtMs": 1
            }]
        }"#;
        let pool = ProxyPool::from_json(legacy).unwrap();
        assert_eq!(pool.version, PROXY_POOL_VERSION);
        let summary = pool.summary();
        assert_eq!(summary.entries[0].assigned_account_ids, ["account-a"]);
        assert_eq!(summary.entries[0].country_code.as_deref(), Some("US"));
        assert_eq!(summary.entries[0].region.as_deref(), Some("ca"));
    }

    #[test]
    fn restored_proxy_timezones_are_normalized_and_validated() {
        let document = serde_json::json!({
            "version": PROXY_POOL_VERSION,
            "entries": [{
                "id": "proxy_test",
                "url": "http://host.example:8080/",
                "assignedAccountIds": [],
                "createdAtMs": 1,
                "timezone": " Etc/UTC "
                ,"timezoneObservedAtMs": 100
            }]
        });
        let pool = ProxyPool::from_json(&document.to_string()).unwrap();
        assert_eq!(
            pool.timezone_observation("proxy_test")
                .unwrap()
                .as_ref()
                .map(|evidence| evidence.timezone.as_str()),
            Some("Etc/UTC")
        );
        let restored = ProxyPool::from_json(&serde_json::to_string(&pool).unwrap()).unwrap();
        assert_eq!(restored.summary(), pool.summary());

        let mut document = document;
        document["entries"][0]["timezone"] = serde_json::json!(" ");
        assert!(
            ProxyPool::from_json(&document.to_string())
                .unwrap()
                .timezone_observation("proxy_test")
                .unwrap()
                .is_none()
        );
        document["entries"][0]["timezone"] = serde_json::json!("Invalid/Timezone");
        assert!(ProxyPool::from_json(&document.to_string()).is_err());
    }

    fn credentials_without_proxy() -> StoredCodexCredentials {
        StoredCodexCredentials::new(
            "account",
            "access".into(),
            Some("refresh".into()),
            None,
            None,
            0,
            0,
            None,
            Some("provider-account".into()),
            None,
            None,
            None,
            false,
        )
        .unwrap()
    }
}
