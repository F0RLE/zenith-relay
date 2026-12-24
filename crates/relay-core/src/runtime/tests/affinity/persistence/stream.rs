use super::*;
use crate::usage::StreamSettlementDiagnostics;

const KEY: &str = "cache:synthetic";

async fn complete(
    store: Arc<RecordedResponseAffinityStore>,
    prompt: &str,
    response: Option<&str>,
) -> StreamSettlementDiagnostics {
    let runtime = prompt_runtime(store);
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let (_, lease) = runtime
        .select_and_reserve(
            &authenticated,
            "gpt-test",
            &[WireApi::Responses],
            &HashSet::new(),
            (None, Some(KEY)),
            100,
        )
        .await
        .unwrap();
    let route = runtime
        .executor_route(
            lease.candidate_id(),
            "gpt-test",
            &Default::default(),
            &[WireApi::Responses],
            false,
        )
        .unwrap();
    let mut timing = StreamSettlementDiagnostics::default();
    let pending = runtime.prepare_stream_affinity(Some(prompt), &lease, 110, Some(&mut timing));
    assert!(runtime.scheduler.try_lock().is_ok());
    runtime.bind_turn_affinity(
        "key-1",
        response.into_iter().flat_map(|_| ["call", " call "]),
        response,
        &route,
        110,
        Some(pending),
    );
    timing
}

#[tokio::test]
async fn joint_write_or_rollback_preserves_each_owner_and_prompt_once() {
    for (atomic, rollback, sizes) in [
        (true, false, vec![5]),
        (true, true, vec![5, 4]),
        (false, false, vec![4]),
    ] {
        let store = Arc::new(RecordedResponseAffinityStore {
            atomic,
            fail_joint: rollback,
            ..Default::default()
        });
        let timing = complete(store.clone(), KEY, Some("response")).await;
        assert_eq!(*crate::poison::mutex(&store.batches), sizes);
        let writes = crate::poison::mutex(&store.upserts);
        assert_eq!(writes.len(), 5);
        let keys: HashSet<_> = writes.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys.len(), 5);
        assert!(keys.contains(KEY));
        assert_eq!(
            keys.iter().filter(|key| key.starts_with("route:")).count(),
            2
        );
        assert_eq!(timing.route_store_rows, Some(4));
        assert_eq!(timing.route_store_failed, Some(false));
        assert_eq!(timing.route_store_wait_ms, atomic.then_some(0));
        assert_eq!(timing.prompt_batch_failed, atomic.then_some(rollback));
        assert_eq!(
            timing.prompt_store.map(|t| t.failed),
            (!atomic || rollback).then_some(false)
        );
        let preparation = timing.prompt_affinity_ms.unwrap();
        assert!(timing.prompt_lock_wait_ms.unwrap() <= preparation);
        assert!(timing.prompt_scheduler_wait_ms.unwrap() <= preparation);
        assert!(timing.prompt_scheduler_ms.unwrap() <= preparation);
    }
}

#[tokio::test]
async fn prompt_without_route_persists_but_an_unleased_prompt_never_joins_a_turn() {
    let store = Arc::new(RecordedResponseAffinityStore {
        atomic: true,
        ..Default::default()
    });
    let timing = complete(store.clone(), KEY, None).await;
    assert_eq!(timing.prompt_batch_failed, None);
    assert!(!timing.prompt_store.unwrap().failed);
    assert_eq!(timing.route_store_rows, None);
    assert_eq!(crate::poison::mutex(&store.upserts)[0].key, KEY);
    let timing = complete(store.clone(), "cache:other", Some("response")).await;
    assert_eq!(timing.prompt_batch_failed, None);
    assert_eq!(timing.prompt_store, None);
    assert_eq!(*crate::poison::mutex(&store.batches), [4]);
    let writes = crate::poison::mutex(&store.upserts);
    assert_eq!(writes.len(), 5);
    assert!(!writes.iter().any(|row| row.key == "cache:other"));
}
