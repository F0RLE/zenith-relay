use super::*;
use zenith_relay_core::{AttemptOutcome, error_codes};

#[test]
fn opening_and_restored_tools_only_count_physical_full_socket_sends() {
    let db = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, reset, refreshed) in [
        ("fresh", Some("new_session"), Some(true)),
        ("changed", Some("credential_changed"), Some(false)),
        ("legacy", Some("credential_changed"), None),
        ("revision", Some("authorization_changed"), Some(true)),
        ("restored", None, None),
        ("projection", Some("new_session"), Some(true)),
    ] {
        let mut event = siwc(id, 200, Some(10), None);
        event.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionReused":reset.is_none(),
                "connectionResetReason":reset,
                "requestPayload":{"mode":"full","jsonBytes":120,"bodyBytes":120,
                    "contentEncoding":"identity","socketPreparationRefreshed":refreshed,
                    "socketRestoredTools":matches!(id, "fresh" | "restored" | "projection").then_some(2)},
                "streamSettlement":{"rotationMs":1,"nativeReplayPressure":{
                    "excessBytes":90,"packedHeads":1,"reclaimedBytes":200,
                    "incomingSavedBytes":130,"byteBudgetEvictions":0,"private":"PRIVATE"
                }}
            }))
            .unwrap(),
        );
        db.record(&event).unwrap();
    }
    db.lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id='projection'",
            [],
        )
        .unwrap();
    let report = exported(&db, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let openings = &chat["openingPreparation"];
    assert_eq!(openings["new_session"]["refreshed"]["sends"], 1);
    assert_eq!(openings["credential_changed"]["ready"]["sends"], 1);
    assert_eq!(openings["credential_changed"]["unobserved"]["sends"], 1);
    assert_eq!(openings["authorization_changed"]["refreshed"]["sends"], 1);
    assert_eq!(chat["restoredCatalog"]["reused"]["sends"], 1);
    assert_eq!(
        chat["restoredCatalog"]["opened"]["uncachedInputTokens"],
        190
    );
    let details = db.request_diagnostics("fresh").unwrap();
    let transport = &details["attempts"][0]["routing"]["transport"];
    assert_eq!(transport["requestPayload"]["socketRestoredTools"], 2);
    let stats = &transport["streamSettlement"]["nativeReplayPressure"];
    assert_eq!(stats["reclaimedBytes"], 200);
    assert_eq!(stats["incomingSavedBytes"], 130);
    assert_eq!(stats["byteBudgetEvictions"], 0);
    assert!(stats.get("private").is_none());
}

#[test]
fn new_sessions_require_a_matching_adjacent_physical_refusal() {
    let db = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for id in [
        "quota",
        "first",
        "lookup",
        "gap",
        "other",
        "different",
        "projection",
        "missing",
    ] {
        if !matches!(id, "first" | "missing") {
            let mut before = siwc(id, 0, None, Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED));
            before.success = false;
            before.http_status = 429;
            let route = before.routing.as_mut().unwrap();
            route.attempt_outcome = Some(AttemptOutcome::RetrySelection);
            match id {
                "lookup" => {
                    before.http_status = 200;
                    before.error_category = None;
                    route.attempt_outcome = Some(AttemptOutcome::ToolDiscovery);
                }
                "other" => before.error_category = Some("upstream_rate_limited".into()),
                "different" => route.endpoint_kind = Some("other".into()),
                _ => {}
            }
            db.record(&before).unwrap();
        }
        let mut event = siwc(id, 500, Some(50), None);
        event.attempt = match id {
            "first" => 1,
            "gap" => 3,
            _ => 2,
        };
        let route = event.routing.as_mut().unwrap();
        route.cache_context = Some(cache_context("completed_request", Some(true)));
        if matches!(id, "first" | "quota" | "missing") {
            route.cache_affinity = Some(
                serde_json::from_value(json!({
                    "selection":"other","reason":if id == "quota" { "owner_unavailable" } else { "health" },
                    "healthFilter":(id != "missing").then_some("first_output_latency"),
                    "warmRanking":(id == "first").then(|| json!({
                        "measured":2,"removedByFailure":0,"removedByLatency":1,
                        "passedWithMargin":1,"removedByLoad":1,"removedByResources":0
                    })),
                    "selected":{"providerCreditsUnlimited":false,"inFlight":0,"effectiveCapacity":1},
                    "bestProviderCreditsUnlimited":false,"quotaSwitchMarginBasisPoints":1000,
                    "providerCreditSwitchMarginMicroUnits":0,"loadAllowanceRequests":1
                }))
                .unwrap(),
            );
        }
        route.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionResetReason":"new_session",
                "requestPayload":{"mode":"full","jsonBytes":120,"bodyBytes":120,
                    "contentEncoding":"identity","fullRequestReason":"socket_checkpoint_unavailable"}
            }))
            .unwrap(),
        );
        db.record(&event).unwrap();
    }
    db.lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id='projection' AND attempt=2",
            [],
        )
        .unwrap();
    for success in [None, Some(true)] {
        let report = exported(
            &db,
            &UsageQuery {
                success,
                ..Default::default()
            },
        );
        let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
        let sessions = &chat["newSessionTransitions"]["changed_candidate"];
        assert_eq!(sessions["first_attempt"]["sends"], 1);
        assert_eq!(sessions["first_attempt"]["affinityReasons"]["health"], 1);
        assert_eq!(
            sessions["first_attempt"]["warmRanking"],
            json!({"observedSends":1,"measured":2,"removedByFailure":0,
                "removedByLatency":1,"passedWithMargin":1,"removedByLoad":1,"removedByResources":0})
        );
        assert!(sessions["unobserved"].get("warmRanking").is_none());
        assert_eq!(
            sessions["first_attempt"]["healthFilters"]["first_output_latency"],
            1
        );
        assert_eq!(sessions["unobserved"]["affinityReasons"]["health"], 1);
        assert_eq!(sessions["unobserved"]["healthFilters"], json!({}));
        assert_eq!(chat["total"]["fromFinalProjection"], 1);
        if success.is_none() {
            assert_eq!(sessions["after_quota_refusal"]["uncachedInputTokens"], 450);
            assert_eq!(sessions["after_quota_refusal"]["healthFilters"], json!({}));
            assert_eq!(sessions["after_discovery"]["sends"], 1);
            assert_eq!(sessions["after_other"]["sends"], 1);
            assert_eq!(sessions["unobserved"]["sends"], 3);
        } else {
            assert_eq!(sessions["unobserved"]["sends"], 6);
            assert!(sessions["after_quota_refusal"].is_null());
            assert!(sessions["after_discovery"].is_null());
        }
    }
}

#[test]
fn new_sessions_keep_cache_priority_separate_from_legacy_latency_margins() {
    use zenith_relay_core::usage::ConnectionResetReason;

    let db = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, overrides) in [("legacy", None), ("single", Some(1)), ("pair", Some(2))] {
        let mut event = siwc(id, 500, Some(50), None);
        let route = event.routing.as_mut().unwrap();
        route.cache_context = Some(cache_context("completed_request", Some(true)));
        route.transport.as_mut().unwrap().connection_reset_reason =
            Some(ConnectionResetReason::NewSession);
        let mut ranking = json!({
            "measured":2,"removedByFailure":0,"removedByLatency":0,
            "passedWithMargin":u8::from(overrides.is_none()),"removedByLoad":2,"removedByResources":0
        });
        if let Some(count) = overrides {
            ranking["latencyOverrides"] = json!(count);
        }
        route.cache_affinity = Some(
            serde_json::from_value(json!({
                "selection":"other","reason":"parallel_load","warmRanking":ranking,
                "selected":{"providerCreditsUnlimited":false,"inFlight":0,"effectiveCapacity":1},
                "bestProviderCreditsUnlimited":false,"quotaSwitchMarginBasisPoints":1000,
                "providerCreditSwitchMarginMicroUnits":0,"loadAllowanceRequests":1
            }))
            .unwrap(),
        );
        db.record(&event).unwrap();
    }
    let report = exported(&db, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let sessions = &chat["newSessionTransitions"]["changed_candidate"]["first_attempt"];
    let ranking = &sessions["warmRanking"];
    assert_eq!(ranking["observedSends"], 3);
    assert_eq!(ranking["measured"], 6);
    assert_eq!(ranking["passedWithMargin"], 1);
    assert_eq!(ranking["latencyOverrides"], 3);
}

#[test]
fn paired_cache_is_weighted_by_each_side_and_keeps_old_and_output_traces_separate() {
    let db = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, prior, output, input, cached, before, hits) in [
        ("boundary", Some(4), Some(1), 100, 0, 1000, 900),
        ("warm", Some(2), Some(3), 300, 300, 2000, 2000),
        ("cold", Some(2), Some(3), 100, 10, 1000, 899),
        ("prior", Some(1), Some(0), 100, 10, 100, 90),
        ("output", Some(0), Some(1), 100, 10, 100, 90),
        ("exact", Some(0), Some(0), 100, 10, 100, 90),
        ("old", Some(1), None, 100, 10, 100, 90),
        ("ordinary", None, None, 100, 10, 100, 90),
        ("lookup", Some(4), Some(1), 100, 10, 100, 90),
        ("zero_parent", Some(4), Some(1), 100, 10, 0, 0),
        ("zero", Some(4), Some(1), 0, 0, 100, 90),
        ("invalid", Some(4), Some(1), 100, 101, 100, 90),
        ("invalid_parent", Some(4), Some(1), 100, 10, 100, 101),
    ] {
        let mut event = siwc(id, input, Some(cached), None);
        let route = event.routing.as_mut().unwrap();
        let mut context = cache_context("completed_request", Some(false));
        context.reasoning_removals = Some(Box::new(zenith_relay_core::usage::ReasoningRemovals {
            prefix_mismatch: 2,
            complete: id != "boundary",
            ..Default::default()
        }));
        route.cache_context = Some(context);
        let removal = id != "ordinary";
        route.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionReused":true,
                "requestPayload":{"mode":"continuation","jsonBytes":80,"bodyBytes":80,
                    "contentEncoding":"identity","socketCatalogDisabled":removal,
                    "socketSettingsChanges":if removal { vec!["catalog_removed"] } else { vec![] },
                    "socketPriorTurnOmissions":prior,
                    "socketCacheBaseline":{"previousInputTokens":before,"previousCachedInputTokens":hits,
                        "previousPrefixMismatchCount":0,"ageMs":7,"suffixItems":2,
                        "firstSuffixKind":"function_call_output","lookupRound":false,
                        "previousLookupRound":id == "lookup","outputTurnOmissions":output,
                        "catalogWireChanges":removal.then(|| json!({"tools":false,
                            "toolChoice":true,"parallelToolCalls":true})),
                        "catalogFrameRewrites":removal.then(|| json!({"tools":true,
                            "toolChoice":true,"parallelToolCalls":false,"PRIVATE":true}))}}
            }))
            .unwrap(),
        );
        db.record(&event).unwrap();
    }
    let report = exported(&db, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let pairs = &chat["continuationPairs"];
    let removal = &pairs["choice_and_parallel"];
    let warm = &removal["both"]["at_least_90pct"];
    assert_eq!(warm["parent"]["inputTokens"], 3000);
    assert_eq!(warm["parent"]["cacheHitBps"], 9666);
    assert_eq!(warm["current"]["sends"], 2);
    assert_eq!(warm["current"]["inputTokens"], 400);
    assert_eq!(warm["current"]["cacheHitBps"], 7500);
    assert_eq!(
        warm["prefixMismatch"],
        json!({"unobserved":1,"from_zero":1})
    );
    assert_eq!(removal["both"]["below_90pct"]["current"]["sends"], 1);
    for markers in [
        "none",
        "prior_only",
        "output_only",
        "prior_omissions_output_unknown",
    ] {
        assert_eq!(removal[markers]["at_least_90pct"]["current"]["sends"], 1);
    }
    let ordinary = &pairs["ordinary"]["unobserved"]["at_least_90pct"];
    assert_eq!(ordinary["current"]["sends"], 1);
    assert_eq!(chat["total"]["inputTokens"], 1300);
    let single = db.request_diagnostics("boundary").unwrap();
    let payload = &single["attempts"][0]["routing"]["transport"]["requestPayload"];
    assert_eq!(payload["socketCacheBaseline"]["outputTurnOmissions"], 1);
    let rewrite = &payload["socketCacheBaseline"]["catalogFrameRewrites"];
    assert_eq!(rewrite["tools"], true);
    assert_eq!(rewrite["parallelToolCalls"], false);
    assert!(!report.to_string().contains("PRIVATE"));
}
