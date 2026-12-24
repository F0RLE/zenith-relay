use super::*;

fn policy(priority: i32) -> RuntimeCandidatePolicy {
    RuntimeCandidatePolicy {
        priority,
        ..Default::default()
    }
}

#[test]
fn startup_and_live_source_policies_produce_the_same_candidate() {
    let policy = RuntimeCandidatePolicy {
        enabled: false,
        draining: true,
        weight: 3,
        allowed_models: vec![" MODEL-A ".into(), "model-a".into()],
        excluded_models: vec![" model-b ".into()],
        ..policy(7)
    };
    let delay = crate::MAX_SOURCE_RECOVERY_DELAY_SECONDS;
    let original = RuntimeSource::unrestricted(source(
        "source-1",
        "synthetic-upstream",
        &["model-a", "model-b"],
    ));
    let build = |candidate| {
        GatewayRuntime::from_pool(
            vec![
                candidate,
                RuntimeSource::unrestricted(source("fallback", "synthetic-fallback", &["model-a"])),
            ],
            vec![RuntimeLocalKey::unrestricted(key(
                "key-1",
                "synthetic-local",
            ))],
            GatewayRuntimeOptions::default(),
            Arc::new(|_| {}),
        )
        .unwrap()
    };
    let startup = build(RuntimeSource {
        policy: policy.clone(),
        recovery_delay_seconds: delay,
        ..original.clone()
    });
    let live = build(original);
    assert!(live.update_source_policy("source-1", policy.clone(), delay));

    let snapshot = |runtime: &GatewayRuntime| {
        runtime
            .lock_scheduler()
            .candidate("source-1")
            .unwrap()
            .clone()
    };
    let candidate = snapshot(&startup);
    assert_eq!(snapshot(&live), candidate);
    assert!(!candidate.enabled && candidate.draining);
    assert_eq!((candidate.priority, candidate.weight), (7, 3));
    assert!(candidate.model_rules.allows("model-a"));
    assert!(!candidate.model_rules.allows("MODEL-B"));
    for runtime in [&startup, &live] {
        assert_eq!(
            runtime.source_recovery_delay_ms("source-1"),
            Some(86_400_000)
        );
    }
    assert!(live.update_source_policy("source-1", policy, 0));
    assert_eq!(live.source_recovery_delay_ms("source-1"), None);
}

#[test]
fn source_configuration_checks_provider_fields_before_member_weight_and_delay() {
    let mut invalid =
        RuntimeSource::unrestricted(source("source-1", "synthetic-key", &["model-a"]));
    invalid.source.name.clear();
    invalid.policy.weight = 0;
    invalid.recovery_delay_seconds = u64::MAX;
    let error_is = |source: RuntimeSource, expected| {
        assert!(matches!(
            source.prepare(None),
            Err(RuntimeSourcePrepareError::Configuration(Error::Validation(message)))
                if message == expected
        ));
    };
    error_is(invalid.clone(), "source name must not be empty");
    invalid.source.name = "source-1".into();
    error_is(invalid.clone(), "source weight must be at least one");
    invalid.policy.weight = 1;
    error_is(invalid, "source recovery delay must not exceed 24 hours");
}

#[test]
fn concurrent_source_edits_keep_routing_and_recovery_configuration_from_the_same_update() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "synthetic-key",
            &["model-a"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local-key",
        ))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let barrier = std::sync::Barrier::new(3);
    const ROUNDS: usize = 128;
    let mut first_mismatch = None;
    std::thread::scope(|scope| {
        let workers = [1, 2].map(|priority| {
            let runtime = &runtime;
            let barrier = &barrier;
            scope.spawn(move || {
                let mut succeeded = true;
                for _ in 0..ROUNDS {
                    barrier.wait();
                    succeeded &= runtime.update_source_policy(
                        "source-1",
                        policy(priority),
                        u64::try_from(priority).unwrap(),
                    );
                    barrier.wait();
                }
                succeeded
            })
        });
        for _ in 0..ROUNDS {
            let delays = crate::poison::mutex(&runtime.source_state.recovery_delays_ms);
            barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(1));
            drop(delays);
            barrier.wait();
            let priority = runtime
                .lock_scheduler()
                .candidate("source-1")
                .unwrap()
                .priority;
            let recovery_delay = runtime.source_recovery_delay_ms("source-1");
            if recovery_delay != Some(u64::try_from(priority).unwrap() * 1_000) {
                first_mismatch.get_or_insert((priority, recovery_delay));
            }
        }
        for worker in workers {
            assert!(worker.join().unwrap());
        }
    });
    assert!(
        first_mismatch.is_none(),
        "a later routing policy adopted another update's recovery delay: {first_mismatch:?}"
    );
}

#[test]
fn rejected_source_batch_preserves_routing_and_recovery_configuration() {
    let runtime = GatewayRuntime::from_pool(
        ["source-1", "removed-source"]
            .into_iter()
            .map(|id| RuntimeSource::unrestricted(source(id, "synthetic-key", &["model-a"])))
            .collect(),
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local-key",
        ))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert!(runtime.update_source_policy("source-1", policy(1), 1));
    let first = RuntimeSourcePolicyUpdate {
        source_id: "source-1".into(),
        policy: policy(2),
        recovery_delay_seconds: 2,
    };
    let second = RuntimeSourcePolicyUpdate {
        source_id: "removed-source".into(),
        policy: policy(3),
        recovery_delay_seconds: 3,
    };
    let assert_batch_rejected = |invalid| {
        assert!(!runtime.update_source_policies(&[first.clone(), invalid]));
        assert_eq!(
            runtime
                .lock_scheduler()
                .candidate("source-1")
                .unwrap()
                .priority,
            1
        );
        assert_eq!(runtime.source_recovery_delay_ms("source-1"), Some(1_000));
    };
    assert_batch_rejected(RuntimeSourcePolicyUpdate {
        policy: RuntimeCandidatePolicy {
            weight: 0,
            ..policy(3)
        },
        ..second.clone()
    });
    assert_batch_rejected(RuntimeSourcePolicyUpdate {
        recovery_delay_seconds: crate::MAX_SOURCE_RECOVERY_DELAY_SECONDS + 1,
        ..second.clone()
    });
    assert_batch_rejected(first.clone());
    assert!(runtime.remove_candidate("removed-source"));
    assert_batch_rejected(second);
}
