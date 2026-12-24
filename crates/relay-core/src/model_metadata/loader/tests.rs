use super::source::valid_source_payload;
use super::*;
use crate::{
    catalog::refresh::{CatalogRefreshKind, RefreshSchedule},
    catalog_io,
};
use axum::{
    Router,
    extract::{Path as AxumPath, State},
    http::HeaderMap,
    response::IntoResponse,
    routing::get,
};
use reqwest::{StatusCode, header};
use serde_json::{Value, value::RawValue};
use std::sync::Mutex;

#[path = "tests/capacity.rs"]
mod capacity;
#[path = "tests/catalog_validation.rs"]
mod catalog_validation;
#[path = "tests/quality.rs"]
mod quality;
#[path = "tests/v2.rs"]
mod v2;

fn reference_payload_v2(model: &str, effort: &str) -> Value {
    serde_json::json!({"vendor":{"id":"vendor","models":{model:{
        "id":model, "type":"chat", "api":{"responses":{}},
        "capabilities":{"reasoning":{"supported":true,"effort":[effort]},"tools":{"supported":true}}
    }}}})
}

fn public_catalog_directory() -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("RELAY_MEMORY_CATALOG_DIR").expect("explicit public catalog directory"),
    );
    assert!(
        root.is_absolute(),
        "RELAY_MEMORY_CATALOG_DIR must be absolute"
    );
    root
}

#[test]
#[ignore = "read-only local public catalog probe; requires an absolute RELAY_MEMORY_CATALOG_DIR"]
fn profile_cached_metadata_stages() {
    use std::time::Instant;

    let root = public_catalog_directory();
    // Force the same freshness partition in every run, even across an expiry.
    let now = u64::MAX;
    let age = REFRESH_INTERVAL_MS;
    let started = Instant::now();
    let (states, parsed) = cache::read_states(&root.join("models-dev.json"), now, age);
    let read = started.elapsed();
    assert!(
        states.iter().all(|state| state.error.is_none()) && parsed.iter().any(Option::is_some),
        "expected a populated models-dev.json in RELAY_MEMORY_CATALOG_DIR"
    );
    let payload = merge_payloads(parsed, source::stale_sources(&states, now, age)).unwrap();
    let merged = started.elapsed();
    let revision = merged_metadata_payload_hash(&payload).unwrap();
    let hashed = started.elapsed();
    let catalog = catalog_from_payload(&states, payload, Some(revision), now, age);
    let built = started.elapsed();
    assert!(!catalog.entries.is_empty());
    let (snapshot_hash, _) = catalog_io::json_fingerprint(&(
        &catalog.entries,
        &catalog.leaf_matches,
        &catalog.ambiguous_leaves,
        &catalog.alias_matches,
        &catalog.family_providers,
    ))
    .unwrap();
    eprintln!(
        "{}",
        serde_json::json!({
            "readMillis": read.as_millis(),
            "mergeMillis": (merged - read).as_millis(),
            "hashMillis": (hashed - merged).as_millis(),
            "buildMillis": (built - hashed).as_millis(),
            "models": catalog.entries.len(),
            "revision": catalog.revision,
            "snapshotHash": snapshot_hash,
        })
    );
}

struct CacheDir(PathBuf);
impl CacheDir {
    fn new() -> Self {
        Self(crate::test_support::temp_root("metadata"))
    }
    fn path(&self) -> PathBuf {
        self.0.join("models-dev.json")
    }
}
impl Drop for CacheDir {
    fn drop(&mut self) {
        if let Ok(entries) = std::fs::read_dir(&self.0) {
            for directory_entry in entries.flatten() {
                let _ = std::fs::remove_file(directory_entry.path());
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[derive(Clone)]
struct Reply {
    status: StatusCode,
    body: String,
}
struct MockState {
    replies: [Reply; SOURCE_COUNT],
    requests: Vec<(usize, HeaderMap)>,
}
struct Server {
    state: Arc<Mutex<MockState>>,
    task: tokio::task::JoinHandle<()>,
    urls: [String; SOURCE_COUNT],
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    async fn start() -> Self {
        async fn handler(
            State(state): State<Arc<Mutex<MockState>>>,
            AxumPath(index): AxumPath<usize>,
            headers: HeaderMap,
        ) -> impl IntoResponse {
            let mut state = state.lock().unwrap();
            state.requests.push((index, headers));
            let reply = state.replies[index].clone();
            (
                reply.status,
                [
                    ("etag", "\"catalog-v1\""),
                    ("last-modified", "Mon, 07 Sep 2026 00:00:00 GMT"),
                ],
                reply.body,
            )
        }
        let payloads = [
            serde_json::json!({"vendor/model": {"reasoning": true}}),
            serde_json::json!({"vendor": {"models": {"model": {"id":"model", "reasoning":true, "reasoning_options":[{"type":"effort", "values":["low", "high"]}]}}}}),
            serde_json::json!({"data": [{"id":"vendor/model", "reasoning":{"supported_efforts":["high","low"]}}]}),
            serde_json::json!({"model": {"litellm_provider":"vendor", "supports_low_reasoning_effort":true}}),
            reference_payload_v2("v2-only", "high"),
            catalog_validation::reference_payload(5, "gateway-only", "high"),
            catalog_validation::reference_payload(6, "inference-only", "high"),
        ];
        let state = Arc::new(Mutex::new(MockState {
            replies: payloads.map(|p| Reply {
                status: StatusCode::OK,
                body: p.to_string(),
            }),
            requests: Vec::new(),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/{index}", get(handler))
            .with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            state,
            task,
            urls: std::array::from_fn(|i| format!("http://{address}/{i}")),
        }
    }
    fn loader(&self, cache: &CacheDir) -> ModelMetadataCatalogLoader {
        let mut loader = ModelMetadataCatalogLoader::open(cache.path()).unwrap();
        loader.urls = self.urls.clone();
        loader
    }
    fn reply(&self, index: usize, status: StatusCode, body: &str) {
        self.state.lock().unwrap().replies[index] = Reply {
            status,
            body: body.into(),
        };
    }
    fn requests(&self, index: usize) -> usize {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(i, _)| *i == index)
            .count()
    }
}

#[tokio::test]
async fn caches_validated_sources_and_reuses_model_trees_after_304() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    assert!(matches!(
        loader.refresh(false).await.unwrap(),
        CatalogRefreshOutcome::Updated { .. }
    ));
    // The complete same-provider enum survives LiteLLM's partial low-only flag.
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert_eq!(loader.status(), CatalogStatus::Current);
    let revision = loader.snapshot().revision.clone();
    let bundle: Value = catalog_io::read_json::<_, MAX_CACHE_BYTES>(&cache.path())
        .unwrap()
        .unwrap();
    assert_eq!(bundle["schemaVersion"], 2);
    assert_eq!(bundle["format"], CACHE_FORMAT);
    assert_eq!(bundle["mergedRevision"].as_str(), revision.as_deref());
    assert_eq!(bundle["sources"].as_object().unwrap().len(), SOURCE_COUNT);
    assert!(bundle.get("mergedPayload").is_none());
    for i in 0..SOURCE_COUNT {
        server.reply(i, StatusCode::NOT_MODIFIED, "");
    }
    let reopened = server.loader(&cache);
    let before_refresh = reopened.snapshot();
    assert!(matches!(
        reopened.refresh(false).await.unwrap(),
        CatalogRefreshOutcome::NotModified { .. }
    ));
    assert_eq!(reopened.snapshot().revision, revision);
    assert!(Arc::ptr_eq(
        &before_refresh.entries,
        &reopened.snapshot().entries
    ));
    assert!(Arc::ptr_eq(
        &before_refresh.alias_matches,
        &reopened.snapshot().alias_matches
    ));
    assert_eq!(*reopened.snapshot(), *server.loader(&cache).snapshot());
    for (index, headers) in server
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .skip(SOURCE_COUNT)
    {
        assert_eq!(
            headers.get(header::IF_NONE_MATCH).unwrap(),
            "\"catalog-v1\""
        );
        assert!(
            headers.contains_key(header::IF_MODIFIED_SINCE),
            "source {index}"
        );
    }
    assert_eq!(
        reopened.refresh(false).await.unwrap(),
        CatalogRefreshOutcome::Skipped
    );
}

#[tokio::test]
async fn identical_http_200_and_failed_refresh_share_catalog_trees() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    let previous = loader.snapshot();
    assert!(matches!(
        loader.refresh(true).await.unwrap(),
        CatalogRefreshOutcome::NotModified { .. }
    ));
    let unchanged = loader.snapshot();
    assert!(Arc::ptr_eq(&previous.entries, &unchanged.entries));
    assert!(Arc::ptr_eq(
        &previous.alias_matches,
        &unchanged.alias_matches
    ));
    assert_eq!(unchanged.sources.len(), SOURCE_COUNT);
    for index in 0..SOURCE_COUNT {
        server.reply(
            index,
            StatusCode::SERVICE_UNAVAILABLE,
            "synthetic unavailable",
        );
    }
    assert!(loader.refresh(true).await.is_err());
    let failed = loader.snapshot();
    assert!(Arc::ptr_eq(&previous.entries, &failed.entries));
    assert!(failed.stale);
    assert!(failed.sources.values().all(|source| source.stale));
    assert_eq!(
        failed.reasoning_levels_for("vendor/model"),
        previous.reasoning_levels_for("vendor/model")
    );
}

#[tokio::test]
async fn refresh_shares_unchanged_payloads_and_preserves_previous_snapshots() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    let before = loader.state.read().unwrap().clone();
    let snapshot = loader.snapshot();
    let prepared = PreparedCatalog::new(&before, crate::unix_time_ms(), u64::MAX).unwrap();
    assert_eq!(
        snapshot.revision.as_deref(),
        Some(prepared.revision.as_str())
    );

    for i in 0..2 {
        server.reply(i, StatusCode::NOT_MODIFIED, "");
    }
    server.reply(
        2,
        StatusCode::OK,
        r#"{"data":[{"id":"vendor/model","reasoning":{"supported_efforts":["max"]}}]}"#,
    );
    server.reply(3, StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    for i in 4..SOURCE_COUNT {
        server.reply(i, StatusCode::NOT_MODIFIED, "");
    }
    loader.refresh(true).await.unwrap();
    let after = loader.state.read().unwrap().clone();
    for i in 0..SOURCE_COUNT {
        assert_eq!(
            Arc::ptr_eq(
                &before[i].envelope.as_ref().unwrap().payload,
                &after[i].envelope.as_ref().unwrap().payload
            ),
            i != 2,
            "only the changed source should allocate a new payload"
        );
    }
    assert!(!before[3].envelope.as_ref().unwrap().stale);
    assert!(after[3].envelope.as_ref().unwrap().stale);
    assert_eq!(
        snapshot.reasoning_levels_for("openrouter/vendor/model"),
        ["low", "high"]
    );
    assert_eq!(
        loader
            .snapshot()
            .reasoning_levels_for("openrouter/vendor/model"),
        ["max"]
    );
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert_eq!(*loader.snapshot(), *server.loader(&cache).snapshot());
}

#[test]
fn compact_source_preserves_json_contract_and_validates_canonical_content() {
    let payload = serde_json::json!({
        "vendor/model": {
            "reasoning": true,
            "limit": {"context": 1_234_567},
            "future_metadata": {"ratio": 0.125, "values": [null, false, "С‚РµРєСЃС‚"]}
        }
    });
    let mut envelope = SourceEnvelope::new(0, payload.clone(), 1).unwrap();
    assert_eq!(envelope.payload.get().len(), payload.to_string().len());
    let encoded = serde_json::to_value(&envelope).unwrap();
    assert_eq!(encoded["payload"], payload);
    let decoded: SourceEnvelope = serde_json::from_value(encoded).unwrap();
    decoded.validate(0).unwrap();
    assert_eq!(decoded.parse_source_payload().unwrap(), payload);

    // Stored whitespace is not part of the content hash. Old and new cache
    // writers remain compatible without trusting unchecked raw JSON.
    envelope.payload =
        Arc::from(RawValue::from_string(serde_json::to_string_pretty(&payload).unwrap()).unwrap());
    envelope.validate(0).unwrap();
    envelope.payload =
        Arc::from(RawValue::from_string(r#"{"vendor/model":false}"#.into()).unwrap());
    assert_eq!(envelope.validate(0), Err(ModelMetadataError::InvalidCache));
    envelope.revision = metadata_payload_hash(&envelope.parse_source_payload().unwrap()).unwrap();
    assert_eq!(envelope.validate(0), Err(ModelMetadataError::InvalidCache));
}

#[tokio::test]
async fn malformed_compact_source_does_not_discard_other_cached_models() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    let expected = loader
        .snapshot()
        .reasoning_levels_for("openrouter/vendor/model");
    let mut bundle: Value = catalog_io::read_json::<_, MAX_CACHE_BYTES>(&cache.path())
        .unwrap()
        .unwrap();
    bundle["sources"]["models_dev_details"] = serde_json::json!({"payload": "invalid"});
    bundle["mergedPayload"] = serde_json::json!({"untrusted/injected-only": {"reasoning": true}});
    catalog_io::write_json_if_changed(&cache.path(), &bundle, MAX_CACHE_BYTES).unwrap();

    let reopened = server.loader(&cache);
    assert_eq!(
        reopened.auxiliary_status("models_dev_details"),
        CatalogStatus::Error
    );
    assert_eq!(
        reopened
            .snapshot()
            .reasoning_levels_for("openrouter/vendor/model"),
        expected
    );
    assert!(
        reopened
            .snapshot()
            .resolve("untrusted/injected-only")
            .is_none()
    );
}

#[tokio::test]
async fn partial_failure_preserves_stale_levels_and_refreshes_other_sources() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    server.reply(
        2,
        StatusCode::SERVICE_UNAVAILABLE,
        "private upstream body must not enter diagnostics",
    );
    server.reply(
        3,
        StatusCode::OK,
        r#"{"model":{"supports_low_reasoning_effort":true},"other":{"supportsReasoning":true}}"#,
    );
    loader.refresh(true).await.unwrap();
    assert_eq!(loader.auxiliary_status("openrouter"), CatalogStatus::Stale);
    assert_eq!(loader.auxiliary_status("litellm"), CatalogStatus::Current);
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert!(loader.snapshot().resolve("other").is_none());
    assert!(loader.snapshot().sources["openrouter"].stale);
    let reopened = server.loader(&cache);
    assert_eq!(
        reopened.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert_eq!(
        reopened.auxiliary_status("openrouter"),
        CatalogStatus::Stale
    );
    assert_eq!(
        loader.refresh(false).await.unwrap(),
        CatalogRefreshOutcome::Skipped
    );
}

#[tokio::test]
async fn auxiliary_catalog_works_when_models_dev_never_loaded() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    server.reply(0, StatusCode::BAD_GATEWAY, "bad");
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert_eq!(
        server
            .loader(&cache)
            .snapshot()
            .reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert_eq!(
        loader
            .snapshot()
            .reasoning_levels_for("openrouter/vendor/model"),
        ["low", "high"]
    );
    assert_eq!(loader.auxiliary_status("models_dev"), CatalogStatus::Error);
}

#[tokio::test]
async fn auxiliary_only_refresh_does_not_fetch_fresh_sources_or_change_primary_error() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    {
        let mut state = loader.state.write().unwrap();
        state[0].fail(ModelMetadataError::Network, crate::unix_time_ms());
        state[2].envelope.as_mut().unwrap().fetched_at_ms = 1;
    }
    server.reply(
        2,
        StatusCode::OK,
        r#"{"data":[{"id":"vendor/model","reasoning":{"supported_efforts":["max"]}}]}"#,
    );
    let deadline = loader.next_refresh_deadline(crate::unix_time_ms());
    assert_eq!(deadline.kind, CatalogRefreshKind::Scheduled);
    loader.refresh(false).await.unwrap();
    assert_eq!(
        [
            server.requests(0),
            server.requests(1),
            server.requests(2),
            server.requests(3),
        ],
        [1, 1, 2, 1]
    );
    assert_eq!(loader.auxiliary_status("models_dev"), CatalogStatus::Stale);
    assert_eq!(
        loader
            .snapshot()
            .reasoning_levels_for("openrouter/vendor/model"),
        ["max"]
    );
}

#[tokio::test]
async fn malformed_source_preserves_cache_and_backoff_recovers_independently() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    server.reply(2, StatusCode::OK, r#"{"data":[{"id":42}]}"#);
    loader.refresh(true).await.unwrap();
    assert_eq!(
        loader.state.read().unwrap()[2].error,
        Some(ModelMetadataError::InvalidCatalog)
    );
    assert_eq!(
        loader
            .snapshot()
            .reasoning_levels_for("openrouter/vendor/model"),
        ["low", "high"]
    );
    loader.state.write().unwrap()[2].schedule = RefreshSchedule::Retry {
        delay_index: 0,
        at_ms: 1,
    };
    server.reply(2, StatusCode::NOT_MODIFIED, "");
    loader.refresh(false).await.unwrap();
    assert_eq!(
        loader.auxiliary_status("openrouter"),
        CatalogStatus::Current
    );
    assert_eq!(
        loader.state.read().unwrap()[2].schedule,
        RefreshSchedule::Scheduled
    );
    assert_eq!(
        [
            server.requests(0),
            server.requests(1),
            server.requests(2),
            server.requests(3),
        ],
        [2, 2, 3, 2]
    );
}

#[tokio::test]
async fn cold_304_is_rejected_and_cache_write_failure_keeps_previous_snapshot() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    server.reply(2, StatusCode::NOT_MODIFIED, "");
    let mut loader = server.loader(&cache);
    loader.refresh(false).await.unwrap();
    assert_eq!(
        loader.state.read().unwrap()[2].error,
        Some(ModelMetadataError::InvalidCache)
    );
    let before = loader.snapshot();
    // Existing regular file as a parent makes the cache destination unwritable.
    loader.path = cache.path().join("impossible.json");
    assert_eq!(loader.refresh(true).await, Err(ModelMetadataError::Io));
    assert_eq!(
        loader.snapshot().reasoning_levels_for("model"),
        before.reasoning_levels_for("model")
    );
    assert_ne!(loader.status(), CatalogStatus::Updating);
}

#[tokio::test]
async fn unsupported_and_corrupt_caches_rebuild_without_reading_retired_sidecars() {
    let primary = SourceEnvelope::new(
        0,
        serde_json::json!({"retired/cache-only": {"reasoning": true}}),
        1,
    )
    .unwrap();
    let mut retired = serde_json::to_value(&primary).unwrap();
    retired["format"] = "zenith-relay-model-metadata-cache".into();
    retired["schemaVersion"] = 1.into();
    retired["payloadSha256"] = primary.revision.clone().into();
    let unsupported = serde_json::json!({
        "format": CACHE_FORMAT, "schemaVersion": 1,
        "sources": { "models_dev": primary },
    });
    for content in [
        retired.to_string(),
        unsupported.to_string(),
        "broken".into(),
    ] {
        let cache = CacheDir::new();
        std::fs::write(cache.path(), content).unwrap();
        for (index, file, payload) in [
            (
                2,
                "openrouter-models.json",
                serde_json::json!({"data": [{"id": "retired/sidecar"}]}),
            ),
            (
                3,
                "litellm-models.json",
                serde_json::json!({"retired-sidecar": {"litellm_provider": "vendor"}}),
            ),
        ] {
            let envelope = SourceEnvelope::new(index, payload, 1).unwrap();
            catalog_io::write_json_if_changed(
                &cache.path().with_file_name(file),
                &envelope,
                MAX_CACHE_BYTES,
            )
            .unwrap();
        }
        let server = Server::start().await;
        let loader = server.loader(&cache);
        assert_eq!(loader.status(), CatalogStatus::Error);
        assert!(loader.snapshot().entries.is_empty());
        loader.refresh(false).await.unwrap();
        assert_eq!(loader.status(), CatalogStatus::Current);
        assert_eq!(
            loader.snapshot().reasoning_levels_for("vendor/model"),
            ["low", "high"]
        );
        assert!(loader.snapshot().resolve("retired/cache-only").is_none());
        assert!(loader.snapshot().resolve("retired/sidecar").is_none());
        assert!(loader.snapshot().resolve("retired-sidecar").is_none());
        assert_eq!(
            std::array::from_fn::<_, SOURCE_COUNT, _>(|i| server.requests(i)),
            [1; SOURCE_COUNT]
        );
        assert_eq!(*loader.snapshot(), *server.loader(&cache).snapshot());
    }
}

#[test]
fn source_cache_hash_rejects_modified_payload() {
    let mut envelope = SourceEnvelope::new(
        0,
        serde_json::json!({"openai/test": {"name": "Test", "family": "gpt"}}),
        1,
    )
    .unwrap();
    envelope.payload = serde_json::value::to_raw_value(
        &serde_json::json!({"openai/other": {"name": "Other", "family": "gpt"}}),
    )
    .unwrap()
    .into();
    assert_eq!(envelope.validate(0), Err(ModelMetadataError::InvalidCache));
}

#[tokio::test]
async fn corrupted_source_hash_does_not_discard_other_sources() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    server.loader(&cache).refresh(false).await.unwrap();
    let mut bundle: Value = catalog_io::read_json::<_, MAX_CACHE_BYTES>(&cache.path())
        .unwrap()
        .unwrap();
    bundle["sources"]["openrouter"]["revision"] = Value::String("tampered".into());
    bundle["mergedPayload"] = serde_json::json!({"malicious":{"reasoning":true}});
    catalog_io::write_json_if_changed(&cache.path(), &bundle, MAX_CACHE_BYTES).unwrap();
    let loader = server.loader(&cache);
    assert_eq!(loader.auxiliary_status("openrouter"), CatalogStatus::Error);
    assert!(loader.snapshot().resolve("vendor/model").is_some());
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    assert!(loader.snapshot().resolve("malicious").is_none());
}

#[test]
fn reference_payload_shapes_are_validated() {
    assert!(!valid_source_payload(
        1,
        &serde_json::json!({"vendor": {"models": {}}})
    ));
    assert!(!valid_source_payload(2, &serde_json::json!({"data": []})));
    assert!(!valid_source_payload(
        3,
        &serde_json::json!({"sample_spec": {}})
    ));
    assert!(!valid_source_payload(
        3,
        &serde_json::json!({"model": "invalid"})
    ));
}
