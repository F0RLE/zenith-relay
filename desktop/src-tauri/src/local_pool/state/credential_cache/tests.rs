use super::*;
use std::cell::Cell;

fn credential(id: &str, generation: u64) -> StoredCodexCredentials {
    credential_with_tokens(id, generation, None, None)
}

fn credential_with_tokens(
    id: &str,
    generation: u64,
    refresh: Option<String>,
    identity: Option<String>,
) -> StoredCodexCredentials {
    StoredCodexCredentials::new(
        id,
        "synthetic-access".into(),
        refresh,
        identity,
        Some(generation * 60_000),
        generation,
        1,
        None,
        Some(format!("synthetic-provider-{id}")),
        None,
        None,
        None,
        false,
    )
    .unwrap()
}

#[test]
fn gateway_binding_requires_both_tokens_on_a_native_login() {
    for refresh in [false, true] {
        for identity in [false, true] {
            let grant = credential_with_tokens(
                "account",
                1,
                refresh.then(|| "synthetic-refresh".into()),
                identity.then(|| "synthetic-id".into()),
            );
            let facts = AccountCredentialFacts::from_stored(&grant);
            assert_eq!(facts.gateway_binding_available, refresh && identity);
            let excel = grant.with_oauth_client_kind(OAuthClientKind::ExcelBps);
            assert!(!AccountCredentialFacts::from_stored(&excel).gateway_binding_available);
        }
    }
}

#[test]
fn plan_use_requires_registration_only_for_siwc() {
    let codex = credential("account", 1);
    assert!(AccountCredentialFacts::from_stored(&codex).plan_use_enabled);
    let unregistered_siwc = codex.with_oauth_client_kind(OAuthClientKind::Siwc);
    assert!(!AccountCredentialFacts::from_stored(&unregistered_siwc).plan_use_enabled);
}

#[test]
fn scoped_reads_reuse_inventory_entries_without_evicting_other_accounts() {
    let mut cache = CredentialCache::default();
    let reads = Cell::new(0);
    let load = |id: &str| {
        reads.set(reads.get() + 1);
        Ok((id != "missing").then(|| credential(id, 1)))
    };
    let inventory = ["linked", "unrelated", "missing"];
    let cache_row = |row: Option<&Arc<CachedAccountCredential>>| row.cloned();
    let first = cache
        .project(inventory, CacheRead::Inventory, || 1, load, cache_row)
        .unwrap();
    let facts = cache
        .project(
            ["linked", "missing"],
            CacheRead::Scoped,
            || 1,
            load,
            |row| row.map(|row| row.facts),
        )
        .unwrap();
    assert_eq!(
        facts,
        HashMap::from([
            (
                "linked".to_owned(),
                first["linked"].as_ref().map(|row| row.facts),
            ),
            ("missing".to_owned(), None),
        ])
    );
    let second = cache
        .project(inventory, CacheRead::Inventory, || 1, load, cache_row)
        .unwrap();
    for id in ["linked", "unrelated"] {
        assert!(Arc::ptr_eq(
            first[id].as_ref().unwrap(),
            second[id].as_ref().unwrap()
        ));
    }
    assert_eq!(reads.get(), inventory.len());

    cache
        .project(["linked"], CacheRead::Inventory, || 1, load, |_| ())
        .unwrap();
    assert_eq!(cache.by_id.len(), 1);
    assert!(cache.by_id.contains_key("linked"));
    assert_eq!(reads.get(), inventory.len());
}

#[test]
fn a_new_secret_generation_invalidates_positive_and_negative_entries() {
    let mut cache = CredentialCache::default();
    let generation = Cell::new(1);
    let load = |id: &str| Ok((generation.get() == 2).then(|| credential(id, 2)));
    let facts = |row: Option<&Arc<CachedAccountCredential>>| row.map(|row| row.facts);
    let read = |cache: &mut CredentialCache| {
        cache
            .project(
                ["account"],
                CacheRead::Scoped,
                || generation.get(),
                load,
                facts,
            )
            .unwrap()["account"]
    };
    assert!(read(&mut cache).is_none());

    generation.set(2);
    assert_eq!(read(&mut cache).unwrap().expires_at_ms, Some(120_000));

    generation.set(3);
    assert!(read(&mut cache).is_none());
}

#[test]
fn a_secret_write_during_projection_discards_pre_write_cache_entries() {
    let mut cache = CredentialCache::default();
    let generation = Cell::new(1);
    cache
        .project(
            ["account", "changed"],
            CacheRead::Scoped,
            || generation.get(),
            |id| {
                if id == "changed" {
                    generation.set(2);
                }
                Ok(Some(credential(id, 1)))
            },
            |_| (),
        )
        .unwrap();
    assert!(cache.by_id.is_empty());
    let fresh = cache
        .project(
            ["account"],
            CacheRead::Scoped,
            || generation.get(),
            |id| Ok(Some(credential(id, 2))),
            |row| row.map(|row| row.facts),
        )
        .unwrap();
    assert_eq!(fresh["account"].unwrap().expires_at_ms, Some(120_000));
}

#[test]
#[ignore = "synthetic SQLite loader; no native secrets or user data"]
fn inventory_storage_comparison() {
    use std::time::Instant;
    for size in [1_000, 10_000] {
        if std::env::var("RELAY_TEST_POOL_SIZE").is_ok_and(|s| s != size.to_string()) {
            continue;
        }
        let ids: Vec<_> = (0..size).map(|i| format!("member-{i:05}")).collect();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE fixture (id TEXT PRIMARY KEY, generation INTEGER)")
            .unwrap();
        for id in &ids {
            db.execute("INSERT INTO fixture VALUES (?, 1)", [id])
                .unwrap();
        }
        let reads = Cell::new(0);
        let load = |id: &str| {
            reads.set(reads.get() + 1);
            let version: u32 = db
                .prepare_cached("SELECT generation FROM fixture WHERE id=?")
                .unwrap()
                .query_row([id], |row| row.get(0))
                .unwrap();
            Ok(Some(credential(id, u64::from(version))))
        };
        let facts = |row: Option<&Arc<CachedAccountCredential>>| row.unwrap().facts;
        let mut cache = CredentialCache::default();
        let start = Instant::now();
        let first = cache
            .project(
                ids.iter().map(String::as_str),
                CacheRead::Inventory,
                || 1,
                load,
                facts,
            )
            .unwrap();
        let cold = start.elapsed();
        assert_eq!(first.len(), size);
        assert_eq!(reads.replace(0), size);
        let start = Instant::now();
        for turn in 0..600 {
            let id = &ids[(turn * 137) % size];
            let scoped = cache
                .project([id.as_str()], CacheRead::Scoped, || 1, load, facts)
                .unwrap();
            assert_eq!(scoped[id], first[id]);
        }
        let warm = start.elapsed();
        assert_eq!(reads.replace(0), 0);
        let start = Instant::now();
        for turn in 0..600 {
            let id = &ids[(turn * 137) % size];
            assert_eq!(
                AccountCredentialFacts::from_stored(&load(id).unwrap().unwrap()),
                first[id]
            );
        }
        let uncached = start.elapsed();
        assert_eq!(reads.replace(0), 600);
        db.execute("UPDATE fixture SET generation=2 WHERE id=?", [&ids[0]])
            .unwrap();
        let changed = cache
            .project([ids[0].as_str()], CacheRead::Scoped, || 2, load, facts)
            .unwrap();
        assert_ne!(changed[&ids[0]], first[&ids[0]]);
        assert_eq!(reads.get(), 1);
        eprintln!(
            "members={size} cold={cold:?}/{size} reads; 600 scoped cached={warm:?}/0 reads; uncached={uncached:?}/600 reads; revision change=1 read"
        );
    }
}
