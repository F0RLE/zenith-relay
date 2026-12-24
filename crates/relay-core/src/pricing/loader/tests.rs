use super::*;
use crate::pricing::CatalogRefreshKind;
use reqwest::header::{ETAG, HeaderMap, HeaderValue, LAST_MODIFIED};
use serde_json::json;
use std::fs;
use std::time::Duration;

#[tokio::test]
#[ignore = "contacts the public LiteLLM catalog; run explicitly"]
async fn public_pricing_catalog_passes_atomic_refresh_validation() {
    let directory = crate::test_support::temp_root("pricing-public");
    let path = directory.join("litellm.json");
    let loader = PricingCatalogLoader::open(&path).unwrap();
    let started = std::time::Instant::now();
    let outcome = loader.refresh(false).await.unwrap();
    let elapsed = started.elapsed();
    assert!(matches!(outcome, CatalogRefreshOutcome::Updated { .. }));
    assert_eq!(loader.status(), CatalogStatus::Current);
    let snapshot = loader.snapshot();
    assert!(!snapshot.entries.is_empty());
    assert!(!snapshot.stale);

    let reloaded = PricingCatalogLoader::open(&path).unwrap();
    assert_eq!(reloaded.status(), CatalogStatus::Current);
    assert!(
        *reloaded.snapshot() == *snapshot,
        "published catalog must survive reload"
    );
    eprintln!(
        "pricing_records={}; refresh_ms={}; cache_reload=unchanged",
        snapshot.entries.len(),
        elapsed.as_millis(),
    );
    fs::remove_file(path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn unchanged_and_failed_refreshes_share_data_without_changing_old_snapshots() {
    let directory = crate::test_support::temp_root("pricing-shared");
    let store = PricingCacheStore::new(directory.join("catalog.json"));
    let envelope = PricingCacheEnvelope::new(json!({"openai/synthetic":{"litellm_provider":"openai","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}), "revision".into(), 1).unwrap();
    store.write(&envelope).unwrap();
    let loader = PricingCatalogLoader::open(store.path()).unwrap();
    let original = loader.snapshot();
    let source = loader.cached_envelope().unwrap().payload;
    let same = loader.catalog_for_envelope(&envelope).unwrap();
    assert!(Arc::ptr_eq(&same.entries, &original.entries));
    assert_eq!(
        loader.refresh_failed::<()>(PricingError::Network),
        Err(PricingError::Network)
    );
    assert!(!original.stale);
    let stale = loader.snapshot();
    assert!(stale.stale);
    assert!(Arc::ptr_eq(&stale.entries, &original.entries));
    assert!(Arc::ptr_eq(
        &source,
        &loader.cached_envelope().unwrap().payload
    ));
    let mut headers = HeaderMap::new();
    headers.insert(ETAG, HeaderValue::from_static("synthetic-v2"));
    assert!(matches!(
        loader.accept_not_modified(&headers).unwrap(),
        CatalogRefreshOutcome::NotModified { .. }
    ));
    let refreshed = loader.snapshot();
    assert!(!refreshed.stale);
    assert!(stale.stale);
    assert!(Arc::ptr_eq(&refreshed.entries, &original.entries));
    assert!(Arc::ptr_eq(&refreshed.unique, &original.unique));
    assert!(Arc::ptr_eq(&refreshed.lookup, &original.lookup));
    assert_eq!(
        store.read().unwrap().unwrap().etag.as_deref(),
        Some("synthetic-v2")
    );
    let mut changed = envelope.clone();
    changed.payload["openai/synthetic"]["input_cost_per_token"] = json!(0.000003);
    changed.payload_sha256 = super::super::payload_hash(&changed.payload).unwrap();
    changed.validate().unwrap();
    let updated = loader.catalog_for_envelope(&changed).unwrap();
    assert!(!Arc::ptr_eq(&updated.entries, &original.entries));
    assert_ne!(
        updated.resolve_account("synthetic", Some("openai")).quote,
        original.resolve_account("synthetic", Some("openai")).quote
    );
    headers.insert(ETAG, HeaderValue::from_bytes(&[b'x'; 2048]).unwrap());
    assert_eq!(
        loader.accept_not_modified(&headers),
        Err(PricingError::InvalidCache)
    );
    assert_eq!(
        store.read().unwrap().unwrap().etag.as_deref(),
        Some("synthetic-v2")
    );
    let cold = PricingCatalogLoader::open(directory.join("missing.json")).unwrap();
    assert_eq!(
        cold.accept_not_modified(&HeaderMap::new()),
        Err(PricingError::InvalidCache)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn fresh_download_keeps_content_revision_and_only_publishes_after_persistence() {
    let directory = crate::test_support::temp_root("pricing-download");
    let store = PricingCacheStore::new(directory.join("catalog.json"));
    let loader = PricingCatalogLoader::open(store.path()).unwrap();
    let payload = json!({
        "synthetic": {"input_cost_per_token": "0.000001", "output_cost_per_token": "0.000002"}
    });
    let revision = super::super::payload_hash(&payload).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(ETAG, HeaderValue::from_static("synthetic-v1"));
    headers.insert(
        LAST_MODIFIED,
        HeaderValue::from_static("Fri, 01 Jan 2021 00:00:00 GMT"),
    );
    assert_eq!(
        loader.accept_download(payload.clone(), &headers),
        Ok(CatalogRefreshOutcome::Updated {
            revision: revision.clone(),
        })
    );
    let published = loader.snapshot();
    let (saved, reopened) = store.read_catalog().unwrap().unwrap();
    assert_eq!(saved.revision, revision);
    assert_eq!(saved.payload_sha256, revision);
    assert_eq!(saved.payload, payload);
    assert_eq!(saved.etag.as_deref(), Some("synthetic-v1"));
    assert_eq!(
        saved.last_modified.as_deref(),
        Some("Fri, 01 Jan 2021 00:00:00 GMT")
    );
    assert_eq!(reopened, *published);

    headers.remove(LAST_MODIFIED);
    assert_eq!(
        loader.accept_not_modified(&headers),
        Ok(CatalogRefreshOutcome::NotModified {
            revision: revision.clone(),
        })
    );
    assert_eq!(
        store.read().unwrap().unwrap().last_modified,
        saved.last_modified
    );

    headers.insert(ETAG, HeaderValue::from_bytes(&[b'x'; 2048]).unwrap());
    let mut changed_payload = payload;
    changed_payload["synthetic"]["input_cost_per_token"] = json!("0.000003");
    assert_eq!(
        loader.accept_download(changed_payload, &headers),
        Err(PricingError::InvalidCache)
    );
    let saved_after_failure = store.read().unwrap().unwrap();
    assert_eq!(saved_after_failure.revision, revision);
    assert_eq!(saved_after_failure.etag, saved.etag);
    assert!(saved_after_failure.stale);
    assert_eq!(loader.status(), CatalogStatus::Stale);
    assert!(Arc::ptr_eq(&loader.snapshot().entries, &published.entries));
    assert!(!published.stale);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn cache_store_round_trips_and_rejects_corrupt_data() {
    let directory = crate::test_support::temp_root("pricing-test");
    let store = PricingCacheStore::new(directory.join("litellm.json"));
    let envelope = PricingCacheEnvelope::new(
        json!({"gpt-test": {"input_cost_per_token": "0.000001", "output_cost_per_token": "0.000002"}}),
        "sha256:test".into(),
        1,
    )
    .unwrap();
    store.write(&envelope).unwrap();
    assert_eq!(store.read().unwrap(), Some(envelope));
    fs::write(store.path(), b"{}").unwrap();
    assert_eq!(store.read(), Err(PricingError::InvalidCache));
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn cache_store_skips_an_identical_envelope() {
    let directory = crate::test_support::temp_root("pricing-unchanged");
    let store = PricingCacheStore::new(directory.join("litellm.json"));
    let envelope = PricingCacheEnvelope::new(
        json!({
            "gpt-test": {
                "input_cost_per_token": "0.000001",
                "output_cost_per_token": "0.000002"
            }
        }),
        "sha256:test".into(),
        now_ms(),
    )
    .unwrap();
    assert!(store.write_if_changed(&envelope).unwrap());
    let modified = fs::metadata(store.path()).unwrap().modified().unwrap();
    assert!(!store.write_if_changed(&envelope).unwrap());
    assert_eq!(
        fs::metadata(store.path()).unwrap().modified().unwrap(),
        modified
    );
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn explicit_stale_marker_forces_refresh_even_with_a_fresh_timestamp() {
    let payload = json!({
        "gpt-test": {
            "input_cost_per_token": "0.000001",
            "output_cost_per_token": "0.000002"
        }
    });
    let mut envelope = PricingCacheEnvelope::new(payload, "sha256:test".into(), now_ms()).unwrap();
    envelope.stale = true;
    assert!(envelope_is_stale(
        &envelope,
        now_ms(),
        DEFAULT_CATALOG_MAX_AGE_MS
    ));
}

#[test]
fn refresh_failure_persists_stale_marker_for_the_next_startup() {
    let directory = crate::test_support::temp_root("pricing-stale-test");
    let path = directory.join("litellm.json");
    let store = PricingCacheStore::new(&path);
    let envelope = PricingCacheEnvelope::new(
        json!({
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": "0.000001",
                "output_cost_per_token": "0.000002"
            }
        }),
        "sha256:test".into(),
        now_ms(),
    )
    .unwrap();
    store.write(&envelope).unwrap();

    let loader =
        PricingCatalogLoader::open_with_max_age(&path, DEFAULT_CATALOG_MAX_AGE_MS).unwrap();
    assert_eq!(loader.status(), CatalogStatus::Current);
    assert_eq!(
        loader.refresh_failed::<()>(PricingError::Network),
        Err(PricingError::Network)
    );
    assert_eq!(loader.status(), CatalogStatus::Stale);
    assert_eq!(loader.last_error(), Some(PricingError::Network));

    let persisted = store.read().unwrap().unwrap();
    assert!(persisted.stale);
    assert!(!loader.refresh_due(now_ms()));
    assert_eq!(
        loader
            .snapshot()
            .resolve_account("gpt-test", Some("openai"))
            .quote
            .map(|price| price.input),
        Some(1_000_000)
    );

    let reopened =
        PricingCatalogLoader::open_with_max_age(&path, DEFAULT_CATALOG_MAX_AGE_MS).unwrap();
    assert_eq!(reopened.status(), CatalogStatus::Stale);
    assert!(reopened.refresh_due(now_ms()));
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn retry_deadline_precedes_the_daily_schedule_and_is_not_jittered() {
    let directory = crate::test_support::temp_root("pricing-retry-deadline");
    let loader = PricingCatalogLoader::open(directory.join("litellm.json")).unwrap();
    assert_eq!(
        loader.refresh_failed::<()>(PricingError::Network),
        Err(PricingError::Network)
    );
    let now = now_ms();
    let deadline = loader.next_refresh_deadline(now);
    assert_eq!(deadline.kind, CatalogRefreshKind::Retry);
    assert!(deadline.at_ms > now);
    assert!(!loader.refresh_due(deadline.at_ms - 1));
    assert!(loader.refresh_due(deadline.at_ms));
    let _ = fs::remove_dir_all(directory);
}

fn loader_with_fresh_test_cache(
    prefix: &str,
) -> (std::path::PathBuf, std::sync::Arc<PricingCatalogLoader>) {
    let directory = crate::test_support::temp_root(&format!("pricing-{prefix}"));
    let path = directory.join("litellm.json");
    let envelope = PricingCacheEnvelope::new(
        json!({
            "gpt-test": {
                "input_cost_per_token": "0.000001",
                "output_cost_per_token": "0.000002"
            }
        }),
        "sha256:test".into(),
        now_ms(),
    )
    .unwrap();
    PricingCacheStore::new(&path).write(&envelope).unwrap();
    (
        directory,
        std::sync::Arc::new(PricingCatalogLoader::open(&path).unwrap()),
    )
}

#[tokio::test]
async fn successful_manual_refresh_wakes_schedule_waiters() {
    let (directory, loader) = loader_with_fresh_test_cache("success-notify");
    let waiter_loader = std::sync::Arc::clone(&loader);
    let waiter = tokio::spawn(async move {
        waiter_loader.wait_for_schedule_change().await;
        (
            waiter_loader.status(),
            waiter_loader.next_refresh_deadline(now_ms()),
        )
    });
    tokio::task::yield_now().await;

    loader.accept_not_modified(&HeaderMap::new()).unwrap();

    let (status, deadline) = tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("successful refresh should wake the scheduler")
        .expect("schedule waiter should not panic");
    assert_eq!(status, CatalogStatus::Current);
    assert_eq!(deadline.kind, CatalogRefreshKind::Scheduled);
    assert!(deadline.at_ms > now_ms());
    let _ = fs::remove_dir_all(directory);
}

#[tokio::test]
async fn failed_manual_refresh_wakes_waiters_after_retry_state_is_recorded() {
    let (directory, loader) = loader_with_fresh_test_cache("failure-notify");
    let waiter_loader = std::sync::Arc::clone(&loader);
    let waiter = tokio::spawn(async move {
        waiter_loader.wait_for_schedule_change().await;
        (
            waiter_loader.status(),
            waiter_loader.next_refresh_deadline(now_ms()),
        )
    });
    tokio::task::yield_now().await;

    assert_eq!(
        loader.refresh_failed::<()>(PricingError::Network),
        Err(PricingError::Network)
    );

    let (status, deadline) = tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("failed refresh should wake the scheduler")
        .expect("schedule waiter should not panic");
    assert_eq!(deadline.kind, CatalogRefreshKind::Retry);
    assert!(deadline.at_ms > now_ms());
    assert_eq!(status, CatalogStatus::Stale);
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn startup_check_precedes_ttl_and_then_daily_schedule_controls_refresh() {
    let directory = crate::test_support::temp_root("pricing-due");
    let path = directory.join("litellm.json");
    let payload = json!({
        "gpt-test": {
            "input_cost_per_token": "0.000001",
            "output_cost_per_token": "0.000002"
        }
    });
    let now = now_ms();
    let fresh = PricingCacheEnvelope::new(payload.clone(), "sha256:fresh".into(), now).unwrap();
    let store = PricingCacheStore::new(&path);
    store.write(&fresh).unwrap();
    let loader = PricingCatalogLoader::open_with_max_age(&path, 60_000).unwrap();
    assert!(loader.refresh_due(now));
    assert_eq!(
        loader.next_refresh_deadline(now),
        CatalogRefreshDeadline {
            at_ms: now,
            kind: CatalogRefreshKind::Startup,
        }
    );
    loader.accept_not_modified(&HeaderMap::new()).unwrap();
    let refreshed_at = loader.snapshot().fetched_at_ms.unwrap();
    assert!(!loader.refresh_due(refreshed_at));
    assert_eq!(
        loader.next_refresh_deadline(refreshed_at),
        CatalogRefreshDeadline {
            at_ms: refreshed_at + 60_000,
            kind: CatalogRefreshKind::Scheduled,
        }
    );

    let stale =
        PricingCacheEnvelope::new(payload, "sha256:stale".into(), now.saturating_sub(61_000))
            .unwrap();
    store.write(&stale).unwrap();
    let stale_loader = PricingCatalogLoader::open_with_max_age(&path, 60_000).unwrap();
    assert!(stale_loader.refresh_due(now));
    let _ = fs::remove_dir_all(directory);
}
