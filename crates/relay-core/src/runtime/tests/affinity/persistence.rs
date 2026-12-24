use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::result::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

mod stream;

fn prompt_runtime(store: Arc<dyn ResponseAffinityStore>) -> Arc<GatewayRuntime> {
    Arc::new(
        GatewayRuntime::from_pool(
            vec![
                RuntimeSource::unrestricted(source("source-a", "secret-a", &["gpt-test"])),
                RuntimeSource::unrestricted(source("source-b", "secret-b", &["gpt-test"])),
            ],
            vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
            GatewayRuntimeOptions {
                response_affinity_store: Some(store),
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockedOperation {
    Find,
    Upsert,
}

struct BlockingPromptStore {
    bindings: Mutex<HashMap<String, ResponseAffinityBinding>>,
    blocked_key: String,
    operation: BlockedOperation,
    blocked_once: AtomicBool,
    entered: Sender<()>,
    release: Mutex<Receiver<()>>,
}

impl BlockingPromptStore {
    fn block_once(&self, key: &str, operation: BlockedOperation) -> Result<(), String> {
        if key != self.blocked_key
            || operation != self.operation
            || self.blocked_once.swap(true, Ordering::SeqCst)
        {
            return Ok(());
        }
        self.entered.send(()).map_err(|error| error.to_string())?;
        crate::poison::mutex(&self.release)
            .recv_timeout(Duration::from_secs(10))
            .map_err(|error| error.to_string())
    }
}

impl ResponseAffinityStore for BlockingPromptStore {
    fn load(&self, _now_ms: u64) -> Result<Vec<ResponseAffinityBinding>, String> {
        Ok(Vec::new())
    }

    fn find(&self, key: &str, _now_ms: u64) -> Result<Option<ResponseAffinityBinding>, String> {
        let binding = crate::poison::mutex(&self.bindings).get(key).cloned();
        self.block_once(key, BlockedOperation::Find)?;
        Ok(binding)
    }

    fn upsert(&self, binding: &ResponseAffinityBinding) -> Result<(), String> {
        self.block_once(&binding.key, BlockedOperation::Upsert)?;
        crate::poison::mutex(&self.bindings).insert(binding.key.clone(), binding.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        crate::poison::mutex(&self.bindings).remove(key);
        Ok(())
    }

    fn delete_candidate(&self, candidate_id: &str) -> Result<(), String> {
        crate::poison::mutex(&self.bindings)
            .retain(|_, binding| binding.candidate_id != candidate_id);
        Ok(())
    }
}

fn blocking_store(
    key: &str,
    operation: BlockedOperation,
) -> (Arc<BlockingPromptStore>, Receiver<()>, Sender<()>) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
        Arc::new(BlockingPromptStore {
            bindings: Mutex::new(HashMap::new()),
            blocked_key: key.to_owned(),
            operation,
            blocked_once: AtomicBool::new(false),
            entered: entered_tx,
            release: Mutex::new(release_rx),
        }),
        entered_rx,
        release_tx,
    )
}

#[test]
fn turn_batch_orders_invalidation_without_holding_scheduler_or_route_locks() {
    let mut runtime = prompt_runtime(Arc::new(RecordedResponseAffinityStore::default()));
    let key = runtime.response_affinity_key(Some("synthetic")).unwrap();
    let (store, entered, release) = blocking_store(&key, BlockedOperation::Upsert);
    Arc::get_mut(&mut runtime).unwrap().response_affinity_store = Some(store.clone());
    let route = runtime
        .executor_route(
            "source-a",
            "gpt-test",
            &Default::default(),
            &[WireApi::Responses],
            false,
        )
        .unwrap();
    let writer = runtime.clone();
    let write = std::thread::spawn(move || {
        writer.bind_turn_affinity(
            "key-1",
            ["call", "call", " call "],
            Some("synthetic"),
            &route,
            100,
            None,
        );
    });
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(runtime.scheduler.try_lock().is_ok());
    assert!(runtime.continuation_state.routes.try_lock().is_ok());
    let invalidator = runtime.clone();
    let (started, ready) = mpsc::channel();
    let (ended, done) = mpsc::channel();
    let invalidation = std::thread::spawn(move || {
        started.send(()).unwrap();
        let removed = invalidator.invalidate_response_affinity(Some(&key));
        ended.send(removed).unwrap();
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(done.recv_timeout(Duration::from_millis(100)).is_err());
    release.send(()).unwrap();
    write.join().unwrap();
    invalidation.join().unwrap();
    assert!(done.recv().unwrap());
    let bindings = crate::poison::mutex(&store.bindings);
    let call = runtime.tool_call_affinity_key("key-1", "call").unwrap();
    assert_eq!(bindings.len(), 2);
    assert!(bindings.contains_key(&call) && bindings.contains_key(&format!("route:{call}")));
}

#[test]
fn shared_admission_skips_paired_result_reads_but_rechecks_unpaired_ownership() {
    let store = Arc::new(RecordedResponseAffinityStore::default());
    let runtime = prompt_runtime(store.clone());
    let [a, b] = ["source-a", "source-b"].map(|id| {
        runtime
            .executor_route(
                id,
                "gpt-test",
                &Default::default(),
                &[WireApi::Responses],
                false,
            )
            .unwrap()
    });
    let request = serde_json::json!({"input":[
        {"type":"function_call","call_id":"paired","name":"read","arguments":"{}"},
        {"type":"function_call_output","call_id":"paired","output":"synthetic"},
        {"type":"function_call_output","call_id":"orphan","output":"synthetic"}
    ]});
    let mut validate = runtime.continuation_validator("key-1", &request, 105);
    assert!(validate(&a).is_ok());
    let tool_reads = || {
        crate::poison::mutex(&store.found)
            .iter()
            .filter(|key| key.starts_with("route:tool:"))
            .count()
    };
    assert_eq!(tool_reads(), 1);
    runtime.bind_tool_call_route_affinity("key-1", "orphan", &a, 100);
    assert!(validate(&b).is_err());
    assert!(validate(&a).is_ok());
    assert_eq!(tool_reads(), 1);
}

#[test]
#[ignore = "local comparison of independent and request-scoped history validation"]
fn measure_route_history_reuse() {
    use serde_json::json;
    let runtime = prompt_runtime(Arc::new(RecordedResponseAffinityStore::default()));
    let routes = ["source-a", "source-b"].map(|id| {
        runtime
            .executor_route(
                id,
                "gpt-test",
                &Default::default(),
                &[WireApi::Responses],
                false,
            )
            .unwrap()
    });
    let mut items = vec![json!({"role":"user","content":"synthetic"})];
    for index in 0..128 {
        let id = format!("call_{index}");
        items.push(json!({"type":"function_call","call_id":id,"name":"read","arguments":"{}"}));
        items.push(json!({"type":"function_call_output","call_id":id,"output":"x".repeat(8192)}));
    }
    let request = json!({"input":items,"model":"gpt-test"});
    assert!(
        crate::protocol::portable_history_key(WireApi::Responses, &request, "gpt-test")
            .unwrap()
            .is_some()
    );
    let mut samples = [Vec::new(), Vec::new()];
    for round in 0..16 {
        for mode in [round % 2, 1 - round % 2] {
            let start = std::time::Instant::now();
            if mode == 0 {
                for route in &routes {
                    runtime
                        .validate_continuation_route(route, "key-1", &request, 100)
                        .unwrap();
                }
            } else {
                let mut check = runtime.continuation_validator("key-1", &request, 100);
                for route in &routes {
                    check(route).unwrap();
                }
            }
            if round > 0 {
                samples[mode].push(start.elapsed());
            }
        }
    }
    for (label, mut times) in ["independent", "shared"].into_iter().zip(samples) {
        times.sort_unstable();
        eprintln!("{label}: two routes, 128 pairs, median {:?}", times[7]);
    }
}

#[test]
fn prompt_affinity_orders_durable_mutations_without_holding_the_scheduler() {
    let key = "cache:ordered-persistence";
    let (store, entered, release) = blocking_store(key, BlockedOperation::Upsert);
    let runtime = prompt_runtime(store.clone());
    let replacement = prompt_runtime(store.clone());
    let first_runtime = runtime.clone();
    let first = std::thread::spawn(move || {
        first_runtime.bind_prompt_affinity(Some(key), "source-a", 100);
    });
    let first_entered = entered.recv_timeout(Duration::from_secs(5));
    let scheduler_available = runtime.scheduler.try_lock().is_ok();

    let warm_runtime = runtime.clone();
    let (warm_done_tx, warm_done_rx) = mpsc::channel();
    let warm = std::thread::spawn(move || {
        warm_runtime.restore_prompt_affinity_from_store(key, 100);
        warm_done_tx.send(()).unwrap();
    });
    let warm_progressed = warm_done_rx.recv_timeout(Duration::from_secs(5));

    let next_runtime = runtime.clone();
    let next_replacement = replacement.clone();
    let (next_started_tx, next_started_rx) = mpsc::channel();
    let (next_done_tx, next_done_rx) = mpsc::channel();
    let next = std::thread::spawn(move || {
        next_started_tx.send(()).unwrap();
        let invalidated = next_runtime.invalidate_prompt_affinity(Some(key), "source-a");
        next_replacement.bind_prompt_affinity(Some(key), "source-b", 200);
        next_done_tx.send(()).unwrap();
        invalidated
    });
    let next_started = next_started_rx.recv_timeout(Duration::from_secs(5));
    let next_waited = next_done_rx
        .recv_timeout(Duration::from_millis(100))
        .is_err();

    // Match the production stripe hash to choose an independent chat without
    // relying on timing or assuming that arbitrary keys cannot collide.
    let stripe = |key: &str| {
        let mut hash = DefaultHasher::new();
        key.hash(&mut hash);
        (hash.finish() as usize) % 64
    };
    let other_key = (0..128)
        .map(|index| format!("cache:independent-{index}"))
        .find(|other| stripe(other) != stripe(key))
        .unwrap();
    let other_runtime = runtime.clone();
    let (other_done_tx, other_done_rx) = mpsc::channel();
    let other = std::thread::spawn(move || {
        other_runtime.bind_prompt_affinity(Some(&other_key), "source-a", 200);
        other_done_tx.send(()).unwrap();
    });
    let other_progressed = other_done_rx.recv_timeout(Duration::from_secs(5));

    // Release every worker before assertions, including on a failed invariant.
    let released = release.send(());
    first.join().unwrap();
    warm.join().unwrap();
    let invalidated = next.join().unwrap();
    other.join().unwrap();
    assert!(first_entered.is_ok());
    assert!(next_started.is_ok());
    assert!(released.is_ok());
    assert!(
        scheduler_available,
        "SQLite must not hold the scheduler lock"
    );
    assert!(
        next_waited,
        "same-key persistence must not overtake a write"
    );
    assert!(other_progressed.is_ok(), "independent chats must progress");
    assert!(
        warm_progressed.is_ok(),
        "warm selection must not wait for disk"
    );
    assert!(invalidated);
    assert_eq!(
        replacement
            .lock_scheduler()
            .prompt_affinity_snapshot(key, 200),
        Some(("source-b".to_owned(), 200 + crate::PROMPT_AFFINITY_TTL_MS))
    );
    let bindings = crate::poison::mutex(&store.bindings);
    let binding = bindings.get(key).unwrap();
    assert_eq!(binding.candidate_id, "source-b");
    assert_eq!(binding.expires_at_ms, 200 + crate::PROMPT_AFFINITY_TTL_MS);
}

#[test]
fn prompt_affinity_orders_lazy_restoration_before_quota_based_owner_updates() {
    assert_ordered_affinity_completion(1_000, "source-b", 200);
    assert_ordered_affinity_completion(6_000, "source-a", 100);
}

fn assert_ordered_affinity_completion(owner_quota: u64, expected_owner: &str, bound_at_ms: u64) {
    let key = "cache:ordered-restore";
    let (store, entered, release) = blocking_store(key, BlockedOperation::Find);
    let runtime = prompt_runtime(store.clone());
    for (candidate, quota) in [("source-a", owner_quota), ("source-b", 9_000)] {
        assert!(runtime.update_candidate_availability_at(
            candidate,
            true,
            CandidateHealth::Healthy,
            CandidateQuota::Available(quota),
            Some(100),
        ));
    }
    // The completing request must have been admitted first. Admission projects
    // the current resource evidence into the rotation engine lazily.
    let completing = runtime
        .lock_scheduler()
        .select(crate::SelectionRequest {
            model: "gpt-test",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms: 100,
        })
        .unwrap();
    assert_eq!(completing.candidate_id, "source-b");
    crate::poison::mutex(&store.bindings).insert(
        key.to_owned(),
        ResponseAffinityBinding {
            key: key.to_owned(),
            candidate_id: "source-a".to_owned(),
            expires_at_ms: 100 + crate::PROMPT_AFFINITY_TTL_MS,
        },
    );
    let selecting_runtime = runtime.clone();
    let selecting = std::thread::spawn(move || {
        let authenticated = selecting_runtime
            .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (_, lease) = selecting_runtime
                    .select_and_reserve(
                        &authenticated,
                        "gpt-test",
                        &[WireApi::Responses],
                        &HashSet::new(),
                        (None, Some(key)),
                        100,
                    )
                    .await
                    .unwrap();
                drop(lease);
            });
    });
    let find_entered = entered.recv_timeout(Duration::from_secs(5));
    let scheduler_available = runtime.scheduler.try_lock().is_ok();
    let binding_runtime = runtime.clone();
    let (bind_started_tx, bind_started_rx) = mpsc::channel();
    let (bind_done_tx, bind_done_rx) = mpsc::channel();
    let binding = std::thread::spawn(move || {
        bind_started_tx.send(()).unwrap();
        binding_runtime.bind_prompt_affinity(Some(key), "source-b", 200);
        bind_done_tx.send(()).unwrap();
    });
    let bind_started = bind_started_rx.recv_timeout(Duration::from_secs(5));
    let bind_waited = bind_done_rx
        .recv_timeout(Duration::from_millis(100))
        .is_err();
    let released = release.send(());
    selecting.join().unwrap();
    binding.join().unwrap();

    assert!(find_entered.is_ok());
    assert!(bind_started.is_ok());
    assert!(released.is_ok());
    assert!(scheduler_available);
    assert!(
        bind_waited,
        "restoration and writes must share key ordering"
    );
    assert_eq!(
        runtime.lock_scheduler().prompt_affinity_snapshot(key, 200),
        Some((
            expected_owner.to_owned(),
            bound_at_ms + crate::PROMPT_AFFINITY_TTL_MS
        ))
    );
    assert_eq!(
        crate::poison::mutex(&store.bindings)
            .get(key)
            .unwrap()
            .candidate_id,
        expected_owner
    );
}

#[test]
fn prompt_affinity_restore_accepts_only_current_candidate_ids() {
    for candidate_id in [
        "source-a",
        "source-a::responses_to_chat_completions",
        "removed-source",
    ] {
        let store = Arc::new(RecordedResponseAffinityStore::default());
        let runtime = prompt_runtime(store.clone());
        let key = "cache:current-candidate";
        *crate::poison::mutex(&store.restored_binding) = Some(ResponseAffinityBinding {
            key: key.to_owned(),
            candidate_id: candidate_id.to_owned(),
            expires_at_ms: 100 + crate::PROMPT_AFFINITY_TTL_MS,
        });
        runtime.restore_prompt_affinity_from_store(key, 100);
        let restored = runtime.lock_scheduler().prompt_affinity_snapshot(key, 100);
        assert_eq!(
            restored,
            (candidate_id == "source-a")
                .then(|| ("source-a".to_owned(), 100 + crate::PROMPT_AFFINITY_TTL_MS)),
        );
        assert!(crate::poison::mutex(&store.upserts).is_empty());
    }
}

#[test]
fn prompt_affinity_persists_the_monotonic_scheduler_expiry() {
    let store = Arc::new(RecordedResponseAffinityStore::default());
    let runtime = prompt_runtime(store.clone());
    let key = "cache:monotonic-expiry";
    runtime.bind_prompt_affinity(Some(key), "source-a", 200);
    runtime.bind_prompt_affinity(Some(key), "source-a", 100);

    let expected = 200 + crate::PROMPT_AFFINITY_TTL_MS;
    assert_eq!(
        runtime.lock_scheduler().prompt_affinity_snapshot(key, 200),
        Some(("source-a".to_owned(), expected))
    );
    let upserts = crate::poison::mutex(&store.upserts);
    assert_eq!(upserts.len(), 2);
    assert!(
        upserts
            .iter()
            .all(|binding| binding.expires_at_ms == expected)
    );
}

#[test]
fn prompt_affinity_late_restore_preserves_a_live_owner() {
    let runtime = prompt_runtime(Arc::new(RecordedResponseAffinityStore::default()));
    let key = "cache:live-owner";
    runtime.bind_prompt_affinity(Some(key), "source-b", 200);
    let mut scheduler = runtime.lock_scheduler();
    assert!(!scheduler.restore_prompt_affinity(
        key,
        "source-a",
        100 + crate::PROMPT_AFFINITY_TTL_MS,
        200,
    ));
    assert_eq!(
        scheduler.prompt_affinity_snapshot(key, 200),
        Some(("source-b".to_owned(), 200 + crate::PROMPT_AFFINITY_TTL_MS))
    );
}

#[test]
fn retired_runtime_cannot_change_prompt_affinity_persistence() {
    let store = Arc::new(RecordedResponseAffinityStore::default());
    let runtime = prompt_runtime(store.clone());
    let key = "cache:retired-runtime";
    runtime.bind_prompt_affinity(Some(key), "source-a", 100);
    runtime.retire_for_replacement();
    let replacement = prompt_runtime(store.clone());
    replacement.bind_prompt_affinity(Some(key), "source-b", 200);

    runtime.bind_prompt_affinity(Some(key), "source-a", 300);
    assert!(!runtime.invalidate_prompt_affinity(Some(key), "source-a"));
    let mut scheduler = runtime.lock_scheduler();
    assert!(!scheduler.bind_prompt_affinity("cache:late-binding", "source-a", 300));
    assert!(!scheduler.restore_prompt_affinity(
        "cache:late-restore",
        "source-a",
        300 + crate::PROMPT_AFFINITY_TTL_MS,
        300,
    ));
    let upserts = crate::poison::mutex(&store.upserts);
    assert_eq!(upserts.len(), 2);
    assert_eq!(upserts[1].candidate_id, "source-b");
    assert_eq!(
        upserts[1].expires_at_ms,
        200 + crate::PROMPT_AFFINITY_TTL_MS
    );
    assert!(crate::poison::mutex(&store.deletes).is_empty());
}

#[test]
fn prompt_affinity_failure_only_invalidates_the_failing_owner() {
    let store = Arc::new(RecordedResponseAffinityStore::default());
    let runtime = prompt_runtime(store.clone());
    let key = "cache:owner-scoped-rejection";
    runtime.bind_prompt_affinity(Some(key), "source-a", 100);
    assert!(!runtime.invalidate_prompt_affinity(Some(key), "source-b"));
    assert_eq!(
        runtime.lock_scheduler().prompt_affinity_snapshot(key, 100),
        Some(("source-a".to_owned(), 100 + crate::PROMPT_AFFINITY_TTL_MS))
    );
    assert!(crate::poison::mutex(&store.deletes).is_empty());

    assert!(runtime.invalidate_prompt_affinity(Some(key), "source-a"));
    runtime.bind_prompt_affinity(Some(key), "source-b", 200);
    assert!(!runtime.invalidate_prompt_affinity(Some(key), "source-a"));
    assert_eq!(
        runtime.lock_scheduler().prompt_affinity_snapshot(key, 200),
        Some(("source-b".to_owned(), 200 + crate::PROMPT_AFFINITY_TTL_MS))
    );
    assert_eq!(*crate::poison::mutex(&store.deletes), vec![key.to_owned()]);
    assert!(runtime.invalidate_prompt_affinity(Some(key), "source-b"));
    assert!(!runtime.lock_scheduler().has_prompt_affinity(key, 200));
}
