use super::*;
use std::cell::Cell;

fn credential(id: &str, generation: u64) -> StoredCodexCredentials {
    StoredCodexCredentials::new(
        id,
        "synthetic-access".into(),
        None,
        None,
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
