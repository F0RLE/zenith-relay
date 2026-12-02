use super::*;
use std::sync::Arc;

#[test]
fn maintenance_skips_busy_and_uninitialized_caches() {
    let cache = ToolCache::new(2, 4, 6);
    cache.release_expired();
    assert_eq!(cache.diagnostics("test", "input_bytes").bytes, Some(0));
    assert!(cache.entries.get().is_none());
    assert_eq!(cache.remember([0; 32], "oversized", 5), "oversized");
    assert!(cache.entries.get().is_none());

    cache.remember([0; 32], "retained", 4);
    let guard = cache.entries.get().unwrap().lock().unwrap();
    assert_eq!(cache.diagnostics("test", "input_bytes").entries, None);
    cache.release_expired();
    drop(guard);
    let stats = cache.diagnostics("test", "input_bytes");
    assert_eq!(stats.entries, Some(1));
    assert_eq!(stats.bytes, Some(4));
    assert_eq!(stats.limit_bytes, Some(6));
}

#[test]
fn a_concurrent_result_reuses_the_retained_value_without_changing_accounting() {
    let cache = ToolCache::new(1, 4, 4);
    let original = cache.remember([0; 32], Arc::new("retained"), 2);
    let next = cache.remember([0; 32], Arc::new("built elsewhere"), 4);
    assert!(Arc::ptr_eq(&original, &next));
    assert!(Arc::ptr_eq(&original, &cache.get(&[0; 32]).unwrap()));
    assert_eq!(cache.diagnostics("test", "input_bytes").bytes, Some(2));
}

#[test]
fn idle_entries_expire_at_the_boundary_without_invalidating_live_values() {
    let now = Instant::now();
    let limits = Limits {
        entries: 2,
        entry_bytes: 4,
        bytes: 6,
    };
    let mut entries = Entries::new();
    let live = Arc::new("still usable");
    assert!(
        entries
            .insert([0; 32], Arc::clone(&live), 2, now, limits)
            .is_empty()
    );
    assert!(
        entries
            .insert([1; 32], Arc::new("recent"), 4, now, limits)
            .is_empty()
    );
    assert!(entries.get(&[1; 32], now + IDLE_TTL / 2).is_some());

    let later = now + IDLE_TTL;
    assert!(entries.get(&[0; 32], later).is_none());
    let expired = entries.take_expired(later);
    assert_eq!(expired.len(), 1);
    assert!(Arc::ptr_eq(&expired[0], &live));
    assert_eq!(entries.bytes, 4);
    drop(expired);
    assert_eq!(*live, "still usable");
    assert_eq!(Arc::strong_count(&live), 1);
    assert!(entries.get(&[1; 32], later).is_some());
    assert!(entries.take_expired(later + IDLE_TTL / 2).is_empty());
    assert_eq!(entries.take_expired(later + IDLE_TTL).len(), 1);
    assert_eq!(entries.bytes, 0);
}

#[test]
fn insertion_prunes_idle_and_evicts_least_recently_used_under_either_limit() {
    for limits in [
        Limits {
            entries: 2,
            entry_bytes: 4,
            bytes: 12,
        },
        Limits {
            entries: 8,
            entry_bytes: 4,
            bytes: 7,
        },
    ] {
        let now = Instant::now();
        let mut entries = Entries::new();
        assert!(entries.insert([0; 32], "first", 2, now, limits).is_empty());
        assert!(
            entries
                .insert([1; 32], "second", 3, now + Duration::from_secs(1), limits)
                .is_empty()
        );
        let later = now + Duration::from_secs(2);
        assert_eq!(entries.get(&[0; 32], later), Some(&"first"));
        assert_eq!(entries.insert([2; 32], "new", 4, later, limits), ["second"]);
        assert!(entries.values.contains_key(&[0; 32]));
        assert_eq!(entries.values.len(), 2);
        assert_eq!(entries.bytes, 6);

        assert_eq!(
            entries
                .insert([3; 32], "fresh", 3, later + IDLE_TTL, limits)
                .len(),
            2
        );
        assert_eq!(entries.values.len(), 1);
        assert_eq!(entries.bytes, 3);
    }
}
