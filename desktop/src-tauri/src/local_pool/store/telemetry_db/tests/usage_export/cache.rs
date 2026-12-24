use super::*;

mod transitions;

fn siwc(id: &str, input: u64, cached: Option<u64>, marker: Option<&str>) -> UsageEvent {
    let mut event = aggregate_test_event(id, 1, input, 0, None, 1);
    event.cached_input_tokens = cached;
    event.error_category = marker.map(str::to_owned);
    event.routing = Some(
        serde_json::from_value(json!({
            "reason":"only_eligible", "eligibleCandidates":1, "inFlightBefore":0,
            "dispatchesBefore":0, "endpointKind":"chatgpt_siwc",
            "transport":{"mode":"native", "upstream":"websocket",
                "requestPayload":{"mode":"full","fullRequestReason":"socket_settings_changed",
                    "socketSettingsChanges":["catalog_removed","parallel_tool_calls"],
                    "jsonBytes":123,"bodyBytes":123,"contentEncoding":"identity"}}
        }))
        .unwrap(),
    );
    event
}

#[test]
fn siwc_exports_distinguish_client_age_from_upstream_reuse_and_eviction() {
    for (reset, upstream_age) in [(None, Some(27_000)), (Some("session_evicted"), None)] {
        let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
        let mut event = siwc("PRIVATE_WS", 100, Some(20), None);
        event.transport = UsageTransport::Websocket;
        let route = event.routing.as_mut().unwrap();
        route.cache_context = Some(cache_context("completed_request", Some(false)));
        route.transport = Some(
            serde_json::from_value(json!({
                "mode":"native", "upstream":"websocket", "clientWebsocketAgeMs":3_485_000,
                "connectionResetReason":reset, "connectionReused":reset.is_none(),
                "requestPayload":{"mode":"full","jsonBytes":85,"bodyBytes":85,
                    "contentEncoding":"identity", "socketAgeMs":upstream_age}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
        let export = exported(&database, &UsageQuery::default());
        let single = database.request_diagnostics(&event.request_id).unwrap();
        for report in [&export["requests"][0]["diagnostics"], &single] {
            let transport = &report["attempts"][0]["routing"]["transport"];
            assert_eq!(transport["clientWebsocketAgeMs"], 3_485_000);
            assert_eq!(
                transport["requestPayload"]["socketAgeMs"],
                json!(upstream_age)
            );
            assert_eq!(transport["connectionResetReason"], json!(reset));
            assert!(!report.to_string().contains("PRIVATE_"));
        }
        if let Some(reason) = reset {
            let chat = &export["cacheBreakdown"]["byWorkload"]["conversation"];
            let group = &chat["physicalFullByRoute"]["same_candidate"]["reset"];
            assert_eq!(group[reason]["sends"], 1);
            assert!(group.get("new_session").is_none());
        }
    }
}

#[test]
fn physical_full_sends_have_one_bucket_even_with_a_reset_and_planner_reason() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, baseline, changed, reset) in [
        ("new", "first_observation", None, Some("new_session")),
        (
            "switch",
            "completed_request",
            Some(true),
            Some("new_session"),
        ),
        ("same", "completed_request", Some(false), None),
        ("overlap", "overlapping_requests", Some(true), None),
        ("projected", "completed_request", Some(false), None),
    ] {
        let mut event = siwc(id, 100, Some(20), None);
        let route = event.routing.as_mut().unwrap();
        route.cache_context = Some(cache_context(baseline, changed));
        route.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionResetReason":reset,
                "requestPayload":{"mode":"full","jsonBytes":85,"bodyBytes":85,
                    "contentEncoding":"identity","fullRequestReason":if reset.is_some() {
                        "socket_checkpoint_unavailable"
                    } else { "socket_history_changed" }}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
    }
    database
        .lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id = 'projected'",
            [],
        )
        .unwrap();
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let groups = &chat["physicalFullByRoute"];
    for group in ["first_observation", "changed_candidate"] {
        assert_eq!(
            groups[group]["reset"]["new_session"]["uncachedInputTokens"],
            80
        );
        assert_eq!(groups[group]["withoutReset"], json!({}));
    }
    for group in ["same_candidate", "unobserved"] {
        assert_eq!(groups[group]["reset"], json!({}));
        assert_eq!(
            groups[group]["withoutReset"]["socket_history_changed"]["sends"],
            1
        );
    }
    assert_eq!(chat["total"]["sends"], 5);
    assert_eq!(chat["total"]["fromFinalProjection"], 1);
}

fn cache_context(
    baseline: &str,
    changed: Option<bool>,
) -> zenith_relay_core::usage::CacheContextDiagnostics {
    serde_json::from_value(json!({
        "baseline":baseline,"scope":"client_session","candidateChanged":changed,
        "clientChanges":[],"upstreamChanges":[],"relayChanges":[],
        "clientHistory":{"comparison":"not_compared"},
        "upstreamHistory":{"comparison":"not_compared"},
        "relayHistory":{"comparison":"not_compared"}
    }))
    .unwrap()
}

#[test]
fn cold_and_catalog_evidence_is_optional_and_counted_once_per_send() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut cold = siwc("PRIVATE_COLD", 90, Some(10), None);
    let routing = cold.routing.as_mut().unwrap();
    routing.reason = zenith_relay_core::SelectionReason::RecoveryProbe;
    routing.recovery_probe = Some(zenith_relay_core::RecoveryProbe::SiwcInternalClose);
    routing.transport = Some(
        serde_json::from_value(json!({
            "mode":"native","upstream":"websocket","connectionResetReason":"new_session",
            "requestPayload":{"mode":"full","fullRequestReason":"socket_checkpoint_unavailable",
                "socketRuntime":{"start":"runtime_replacement","generation":2,"ageMs":50,
                    "priorSessionGeneration":1,"priorTurnParked":true},
                "authorizationMs":11,"socketDispatchPreparationMs":48,
                "socketFrameBytes":{"input":32,"tools":20,"instructions":10,"other":43},
                "jsonBytes":105,"bodyBytes":105,"contentEncoding":"identity"}
        }))
        .unwrap(),
    );
    database.record(&cold).unwrap();
    let mut changed = siwc("PRIVATE_CHANGED", 100, Some(0), None);
    let transport = changed
        .routing
        .as_mut()
        .unwrap()
        .transport
        .as_mut()
        .unwrap();
    let payload = transport.request_payload.as_mut().unwrap();
    payload.socket_input_comparison = Some(
        serde_json::from_value(json!({
            "previousItems":10,"currentItems":9,"sharedItems":0,"previousCatalogHeaderItems":2,
            "currentCatalogHeaderItems":0,"sharedAfterCatalogHeaders":3,
            "boundary":"item_changed","matchingAfterBoundary":4
        }))
        .unwrap(),
    );
    database.record(&changed).unwrap();
    database
        .record(&siwc("PRIVATE_OLD", 10, Some(0), None))
        .unwrap();
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let cold = &chat["newSessionRuntime"]["runtime_replacement"];
    assert_eq!(cold["sends"], 1);
    assert_eq!(cold["uncachedInputTokens"], 80);
    assert_eq!(chat["newSessionEvidence"]["earlier_graph"]["sends"], 1);
    let single = database.request_diagnostics("PRIVATE_COLD").unwrap();
    let route = &single["attempts"][0]["routing"];
    assert_eq!(route["reason"], "recovery_probe");
    assert_eq!(route["recoveryProbe"], "siwc_internal_close");
    assert!(route["attemptTransition"].is_null());
    let payload = &route["transport"]["requestPayload"];
    assert_eq!(
        payload["socketFrameBytes"],
        json!({"input":32,"tools":20,"instructions":10,"other":43})
    );
    assert_eq!(payload["socketRuntime"]["priorSessionGeneration"], 1);
    assert_eq!(payload["socketRuntime"]["priorTurnParked"], true);
    assert!(payload.get("socketRepeatedToolsBytes").is_none());
    assert_eq!(payload["authorizationMs"], 11);
    assert_eq!(payload["socketDispatchPreparationMs"], 48);
    assert_eq!(chat["catalogChanges"]["removed"]["sends"], 2);
    assert_eq!(chat["catalogRemovalHistory"]["item_changed"]["sends"], 1);
    assert_eq!(chat["catalogRemovalRejections"], json!({}));
    assert_eq!(chat["catalogRemovalFirstItems"], json!({}));
    assert_eq!(chat["catalogRemovalBlockers"], json!({}));
    assert_eq!(chat["catalogRemovalPatterns"], json!({}));
    assert_eq!(chat["total"]["uncachedInputTokens"], 190);
    assert!(!report.to_string().contains("PRIVATE_"));
}

#[test]
fn public_history_groups_the_actual_rejection_without_inventing_or_duplicating_usage() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, stage, current, differences, input) in [
        ("PRIVATE_MARKERS", "prior_input", 7, 0, 100),
        ("PRIVATE_MIXED", "prior_input", 8, 1, 200),
        ("PRIVATE_SHORT", "prior_input", 3, 1, 300),
        ("PRIVATE_LIMIT", "tool_limit", 7, 0, 400),
    ] {
        let mut event = siwc(id, input, Some(10), None);
        event.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket",
                "requestPayload":{"mode":"full","fullRequestReason":"socket_history_changed",
                    "socketSettingsChanges":["catalog_removed","tools"],
                    "socketPriorTurnOmissions":if stage == "prior_input" && current >= 6 { json!(differences) } else { Value::Null },
                    "socketInputComparison":{
                        "previousItems":9,"currentItems":current,"sharedItems":0,
                        "previousCatalogHeaderItems":2,"currentCatalogHeaderItems":0,
                        "sharedAfterCatalogHeaders":1,"boundary":"item_changed",
                        "historyRejection":stage,
                        "publicInput":{
                            "previousItems":6,"currentItems":current,"sharedItems":1,
                            "previousGenerated":1,"currentGenerated":0,
                            "markerOnlyDifferences":1,"contentDifferences":differences,
                            "firstDifference":{
                                "previousIndex":4,"currentIndex":1,
                                "previousKind":"assistant_message","currentKind":"assistant_message",
                                "boundary":"markers_changed","turnId":"removed",
                                "PRIVATE_EXTRA":"PRIVATE_MARKER_VALUE"
                            },
                            "firstUnverifiedDifference": if current == 8 {
                                json!({"previousIndex":5,"currentIndex":2,"boundary":"item_changed",
                                    "previousKind":"function_call_output","currentKind":"function_call_output",
                                    "PRIVATE_EXTRA":"PRIVATE_VALUE"})
                            } else { Value::Null },
                            "laterContentDifference": if differences > 0 {
                                json!({"previousIndex":5,"currentIndex":2,"boundary":"item_changed",
                                    "previousKind":"function_call_output","currentKind":"function_call_output"})
                            } else {
                                Value::Null
                            }
                        }
                    },"jsonBytes":120,"bodyBytes":120,"contentEncoding":"identity"}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
    }
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    assert_eq!(chat["total"]["sends"], 4);
    assert_eq!(chat["total"]["uncachedInputTokens"], 960);
    assert_eq!(chat["catalogRemovalHistory"]["item_changed"]["sends"], 4);
    assert_eq!(chat["catalogRemovalRejections"]["prior_input"]["sends"], 3);
    assert_eq!(chat["catalogRemovalRejections"]["tool_limit"]["sends"], 1);
    assert_eq!(
        chat["catalogRemovalFirstItems"]["assistant_message"]["uncachedInputTokens"],
        570
    );
    let blockers = &chat["catalogRemovalBlockers"];
    assert_eq!(blockers["function_call_output"]["uncachedInputTokens"], 190);
    assert!(blockers.get("assistant_message").is_none());
    let patterns = &chat["catalogRemovalPatterns"];
    assert_eq!(patterns["markers_only"]["uncachedInputTokens"], 90);
    assert_eq!(patterns["content"]["uncachedInputTokens"], 190);
    assert_eq!(patterns["shorter"]["uncachedInputTokens"], 290);
    let single = database.request_diagnostics("PRIVATE_MARKERS").unwrap();
    let payload = &single["attempts"][0]["routing"]["transport"]["requestPayload"];
    assert_eq!(payload["socketPriorTurnOmissions"], 0);
    let public = &payload["socketInputComparison"]["publicInput"];
    assert!(public.get("firstUnverifiedDifference").is_none());
    assert_eq!(public["previousGenerated"], 1);
    assert_eq!(public["firstDifference"]["turnId"], "removed");
    assert!(public.get("laterContentDifference").is_none());
    let mixed = database.request_diagnostics("PRIVATE_MIXED").unwrap();
    let payload = &mixed["attempts"][0]["routing"]["transport"]["requestPayload"];
    let later = &payload["socketInputComparison"]["publicInput"]["laterContentDifference"];
    assert_eq!(
        &payload["socketInputComparison"]["publicInput"]["firstUnverifiedDifference"],
        later
    );
    assert_eq!(later["previousKind"], "function_call_output");
    assert_eq!(later["currentIndex"], 2);
    assert!(!report.to_string().contains("PRIVATE_"));
    assert!(!single.to_string().contains("PRIVATE_"));
}

#[test]
fn cache_is_token_weighted_and_separates_workload_mode_and_observed_boundaries() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    database
        .record(&siwc("PRIVATE_FULL", 100, Some(0), None))
        .unwrap();
    let mut warm = siwc("PRIVATE_WARM", 900, Some(900), None);
    warm.routing.as_mut().unwrap().transport = Some(
        serde_json::from_value(json!({
            "mode":"native", "upstream":"websocket", "connectionReused":true,
            "requestPayload":{"mode":"continuation","jsonBytes":85,"bodyBytes":85,
                "socketCatalogDisabled":true,"socketSettingsChanges":["catalog_removed"],
                "socketPreviousWebSearchDeclared":true,"webSearchDeclared":false,
                "socketAgeMs":1720,"socketPriorIdleMs":36,
                "contentEncoding":"identity"}
        }))
        .unwrap(),
    );
    database.record(&warm).unwrap();
    let mut job = siwc(
        "PRIVATE_JOB",
        1000,
        Some(0),
        Some("codex_memory_extraction"),
    );
    job.routing.as_mut().unwrap().transport = Some(
        serde_json::from_value(json!({
            "mode":"native","upstream":"websocket","connectionResetReason":"parallel_extraction",
            "requestPayload":{"mode":"full","fullRequestReason":"socket_checkpoint_unavailable",
                "jsonBytes":85,"bodyBytes":85,"contentEncoding":"identity"}
        }))
        .unwrap(),
    );
    database.record(&job).unwrap();
    let mut merge = siwc(
        "PRIVATE_MERGE",
        100,
        None,
        Some("codex_memory_consolidation"),
    );
    merge.routing.as_mut().unwrap().transport = None;
    database.record(&merge).unwrap();
    let report = exported(&database, &UsageQuery::default());
    let cache = &report["cacheBreakdown"];
    assert_eq!(cache["siwc"]["sends"], 4);
    assert_eq!(cache["siwc"]["measuredSends"], 3);
    assert_eq!(cache["siwc"]["cacheHitBps"], 4500);
    let chat = &cache["byWorkload"]["conversation"];
    assert_eq!(chat["total"]["cacheHitBps"], 9000);
    assert_eq!(chat["byMode"]["continuation"]["cacheHitBps"], 10_000);
    assert_eq!(chat["catalogDisabledContinuations"]["sends"], 1);
    assert_eq!(chat["catalogDisabledContinuations"]["cacheHitBps"], 10_000);
    assert_eq!(chat["catalogChanges"]["removed"]["sends"], 1);
    let removals = &chat["catalogRemovalByMode"];
    assert_eq!(removals["full"]["zeroCachedSends"], 1);
    assert_eq!(removals["continuation"]["zeroCachedSends"], 0);
    assert_eq!(removals["continuation"]["bodyBytes"], 85);
    assert_eq!(
        chat["catalogRemovalSearch"]["removed"],
        removals["continuation"]
    );
    let single = database.request_diagnostics("PRIVATE_WARM").unwrap();
    let payload = &single["attempts"][0]["routing"]["transport"]["requestPayload"];
    assert_eq!(payload["socketCatalogDisabled"], true);
    assert_eq!(payload["socketPreviousWebSearchDeclared"], true);
    assert_eq!(payload["webSearchDeclared"], false);
    assert_eq!(payload["socketAgeMs"], 1720);
    assert_eq!(payload["socketPriorIdleMs"], 36);
    assert_eq!(chat["byMode"]["full"]["cacheHitBps"], 0);
    assert_eq!(
        chat["catalogChanges"]["removed"]["uncachedInputTokens"],
        100
    );
    assert_eq!(chat["fullReasons"]["socket_settings_changed"]["sends"], 1);
    let jobs = &cache["byWorkload"]["memory_extraction"];
    assert_eq!(jobs["connectionResets"]["parallel_extraction"]["sends"], 1);
    assert_eq!(jobs["total"]["uncachedInputTokens"], 1000);
    let merge = &cache["byWorkload"]["memory_consolidation"]["byMode"]["unobserved"];
    assert_eq!(merge["missingCounters"], 1);
    assert!(merge["inputTokens"].is_null() && merge["cacheHitBps"].is_null());
    assert!(!report.to_string().contains("PRIVATE_"));
}

#[test]
fn search_retention_compares_only_physical_removal_deltas_on_reused_sockets() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, input, cached) in [
        ("warm", 900, Some(800)),
        ("cold", 100, Some(0)),
        ("legacy", 100, None),
        ("absent", 100, Some(0)),
        ("later", 100, Some(0)),
        ("fresh", 100, Some(0)),
        ("projected", 100, Some(0)),
    ] {
        let mut event = siwc(id, input, cached, None);
        let mut context = cache_context("completed_request", Some(false));
        if id != "legacy" {
            context.reasoning_removals =
                Some(Box::new(zenith_relay_core::usage::ReasoningRemovals {
                    prefix_mismatch: u32::from(id == "cold"),
                    complete: id != "absent",
                    ..Default::default()
                }));
        }
        event.routing.as_mut().unwrap().cache_context = Some(context);
        event.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionReused":id != "fresh",
                "requestPayload":{"mode":"continuation","jsonBytes":85,"bodyBytes":85,
                    "contentEncoding":"identity","socketCatalogDisabled":true,
                    "socketCacheBaseline":{"previousInputTokens":900,
                        "previousCachedInputTokens":if id == "absent" { 901 } else { 800 },
                        "ageMs":2,"suffixItems":2,"firstSuffixKind":"function_call_output",
                        "lookupRound":false,"previousLookupRound":false},
                    "socketSettingsChanges":if id == "later" { vec![] } else { vec!["catalog_removed"] },
                    "socketPreviousWebSearchDeclared":(id != "legacy").then_some(id != "absent"),
                    "webSearchDeclared":id != "absent"}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
    }
    database
        .lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id = 'projected'",
            [],
        )
        .unwrap();
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let groups = &chat["catalogRemovalSearch"];
    assert_eq!(groups["retained"]["sends"], 2);
    assert_eq!(groups["retained"]["cacheHitBps"], 8000);
    assert_eq!(groups["retained"]["zeroCachedSends"], 1);
    assert_eq!(groups["absent"]["sends"], 1);
    assert_eq!(groups["unobserved"]["missingCounters"], 1);
    assert!(groups["unobserved"]["cacheHitBps"].is_null());
    let sizes = &chat["catalogRemovalInput"];
    assert_eq!(sizes["smaller"]["sends"], 1);
    assert_eq!(sizes["smaller"]["uncachedInputTokens"], 100);
    assert_eq!(sizes["not_smaller"]["sends"], 1);
    assert_eq!(sizes["not_smaller"]["cachedInputTokens"], 800);
    let reasons = &chat["catalogRemovalTransformations"];
    assert_eq!(reasons["prefix_mismatch"]["sends"], 1);
    assert_eq!(reasons["reported_empty"]["sends"], 1);
    assert_eq!(reasons["inconclusive"]["sends"], 1);
    assert_eq!(reasons["unobserved"]["missingCounters"], 1);
    // Legacy rows have neither wire flags nor the physical parent's count.
    let unknown = &chat["catalogRemovalControls"]["unobserved"]["unobserved"];
    assert_eq!(unknown["sends"], 4);
    assert_eq!(unknown["fromFinalProjection"], 0);
    let pair = &chat["continuationPairs"]["unobserved"]["unobserved"]["below_90pct"];
    assert_eq!(pair["current"]["sends"], 2);
    assert_eq!(pair["current"]["fromFinalProjection"], 0);
    assert_eq!(pair["parent"]["inputTokens"], 1800);
    assert_eq!(pair["current"]["inputTokens"], 1000);
    assert_eq!(chat["ordinaryPrefixMismatch"], json!({}));
    let single = database.request_diagnostics("cold").unwrap();
    let context = &single["attempts"][0]["routing"]["cacheContext"];
    assert_eq!(context["reasoningRemovals"]["prefixMismatch"], 1);
    assert_eq!(chat["total"]["sends"], 7);
}

#[test]
fn removal_controls_distinguish_wire_changes_from_parent_mismatch_counts() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, choice, parallel, before, after) in [
        ("both", true, true, Some(0), 3),
        ("choice", true, false, Some(1), 2),
        ("parallel", false, true, Some(2), 0),
        ("same", false, false, Some(3), 3),
        ("tools", true, true, Some(0), 1),
        ("partial", true, true, Some(0), 5),
        ("unknown", true, false, None, 8),
        ("ordinary", false, false, Some(0), 0),
        ("lookup", false, false, Some(0), 9),
    ] {
        let mut event = siwc(id, 200, Some(50), None);
        let route = event.routing.as_mut().unwrap();
        let mut context = cache_context("completed_request", Some(false));
        context.reasoning_removals = Some(Box::new(zenith_relay_core::usage::ReasoningRemovals {
            prefix_mismatch: after,
            complete: id != "partial",
            ..Default::default()
        }));
        route.cache_context = Some(context);
        let removal = !matches!(id, "ordinary" | "lookup");
        route.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionReused":true,
                "requestPayload":{"mode":"continuation","jsonBytes":85,"bodyBytes":85,
                    "contentEncoding":"identity","socketCatalogDisabled":removal,
                    "socketSettingsChanges":if removal { vec!["catalog_removed"] } else { vec![] },
                    "socketCacheBaseline":{"previousInputTokens":500,"previousCachedInputTokens":400,
                        "previousPrefixMismatchCount":before,"ageMs":2,
                        "suffixItems":if id == "tools" { 40 } else if parallel { 2 } else { 1 },
                        "secondSuffixKind":(id != "partial").then_some("user_message"),
                        "firstSuffixKind":"function_call_output","lookupRound":false,
                        "previousLookupRound":id == "lookup",
                        "catalogWireChanges":removal.then(|| json!({"tools":id == "tools",
                            "toolChoice":choice,"parallelToolCalls":parallel}))}}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
    }
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let controls = &chat["catalogRemovalControls"];
    let suffix = &chat["catalogRemovalSuffix"];
    let second = &chat["catalogResultPlusOne"];
    assert_eq!(second["choice_and_parallel"]["user_message"]["sends"], 1);
    assert_eq!(second["parallel_only"]["user_message"]["sends"], 1);
    assert!(second["choice_only"].is_null() && second["tools_changed"].is_null());
    assert_eq!(suffix["choice_and_parallel"]["result_plus_one"]["sends"], 2);
    assert_eq!(suffix["choice_only"]["result_only"]["sends"], 2);
    assert_eq!(
        suffix["tools_changed"]["longer_result_suffix"]["uncachedInputTokens"],
        150
    );
    assert!(suffix["ordinary"].is_null());
    for (group, trend) in [
        ("choice_and_parallel", "from_zero"),
        ("choice_and_parallel", "unobserved"),
        ("choice_only", "increased"),
        ("choice_only", "unobserved"),
        ("parallel_only", "decreased"),
        ("unchanged", "same_count"),
        ("tools_changed", "from_zero"),
    ] {
        let bucket = &controls[group][trend];
        assert_eq!(bucket["sends"], 1, "{group}/{trend}");
        assert_eq!(bucket["uncachedInputTokens"], 150);
    }
    let ordinary = &chat["ordinaryPrefixMismatch"];
    assert_eq!(ordinary["same_count"]["sends"], 1);
    assert!(ordinary["from_zero"].is_null());
    assert_eq!(chat["total"]["inputTokens"], 1800);
}

#[test]
fn catalog_addition_distinguishes_shortened_history_from_a_matching_input_prefix() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, current, shared, edits, markers) in [
        ("compact", 4, 1, 3, 0),
        ("short", 4, 4, 0, 0),
        ("changed", 9, 6, 2, 0),
        ("markers", 9, 7, 0, 1),
        ("prefix", 9, 8, 0, 0),
        ("old", 9, 8, 0, 0),
    ] {
        let mut event = siwc(id, 100, Some(20), None);
        let route = event.routing.as_mut().unwrap();
        let payload = route
            .transport
            .as_mut()
            .unwrap()
            .request_payload
            .as_mut()
            .unwrap();
        payload.socket_settings_changes =
            vec![zenith_relay_core::usage::SocketSettingsChange::CatalogAdded];
        if id != "old" {
            payload.socket_input_comparison = Some(
                serde_json::from_value(json!({
                    "previousItems":8,"currentItems":current+2,"sharedItems":0,
                    "previousCatalogHeaderItems":0,"currentCatalogHeaderItems":2,
                    "sharedAfterCatalogHeaders":shared,
                    "publicInput":{"previousItems":8,"currentItems":current,
                        "previousGenerated":0,"currentGenerated":0,"sharedItems":shared,
                        "markerOnlyDifferences":markers,"contentDifferences":edits}
                }))
                .unwrap(),
            );
        }
        database.record(&event).unwrap();
    }
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let history = &chat["catalogAdditionHistory"];
    for label in [
        "shorter_and_changed",
        "shorter",
        "content_changed",
        "markers_only",
        "prior_input_prefix",
        "unobserved",
    ] {
        assert_eq!(history[label]["sends"], 1, "{label}");
    }
    assert_eq!(chat["catalogChanges"]["added"]["sends"], 6);
}

#[test]
fn socket_cache_trends_use_only_measured_physical_pairs_and_never_add_parent_usage() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, input, cached) in [
        ("drop", 1100, Some(0)),
        ("grow", 1200, Some(1000)),
        ("flat", 1000, Some(900)),
        ("short", 800, Some(200)),
        ("disabled", 700, Some(0)),
        ("lookup", 1300, Some(300)),
        ("no_counters", 1000, None),
        ("invalid", 1000, Some(1001)),
        ("old", 1100, Some(0)),
        ("invalid_parent", 1100, Some(0)),
        ("projected", 1100, Some(0)),
    ] {
        let mut event = siwc(id, input, cached, None);
        let mut baseline = json!({
            "previousInputTokens":1000,
            "previousCachedInputTokens":if id == "invalid_parent" { 1001 } else { 900 },
            "ageMs":7, "suffixItems":1,"firstSuffixKind":"function_call_output",
            "lookupRound":false,"previousLookupRound":id == "lookup",
            "comparisonMatchesCheckpoint":true,"PRIVATE_UNKNOWN":"PRIVATE_PARENT_ID"
        });
        if id == "old" {
            baseline = Value::Null;
        }
        event.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","connectionReused":true,
                "requestPayload":{"mode":"continuation","jsonBytes":10000,"bodyBytes":4500,
                    "socketRepeatedToolsBytes":(id == "drop").then_some(6400),
                    "socketFrameBytes":match id {
                        "old" => Value::Null,
                        "invalid" => json!({"tools":u64::MAX,"input":1,"instructions":2,"other":3}),
                        _ => json!({"tools":7000,"input":2200,"instructions":500,"other":300}),
                    },
                    "contentEncoding":"permessage-deflate","socketCacheBaseline":baseline,
                    "socketCatalogDisabled":id == "disabled"}
            }))
            .unwrap(),
        );
        database.record(&event).unwrap();
    }
    database
        .lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id = 'projected'",
            [],
        )
        .unwrap();
    let report = exported(&database, &UsageQuery::default());
    let chat = &report["cacheBreakdown"]["byWorkload"]["conversation"];
    let trends = &chat["continuationCache"];
    assert_eq!(chat["catalogRemovalByMode"], json!({}));
    for label in [
        "cached_decreased",
        "cached_increased",
        "cached_unchanged",
        "smaller_input",
        "catalog_disabled",
        "lookup_transition",
    ] {
        assert_eq!(trends[label]["sends"], 1, "{label}");
    }
    assert_eq!(trends["cached_decreased"]["uncachedInputTokens"], 1100);
    assert_eq!(trends["cached_decreased"]["cachedInputTokens"], 0);
    assert_eq!(
        chat["cacheDropFirstItems"]["function_call_output"]["sends"],
        1
    );
    assert_eq!(chat["total"]["sends"], 11);
    assert_eq!(chat["total"]["measuredPayloads"], 10);
    assert_eq!(chat["total"]["jsonBytes"], 100_000);
    assert_eq!(chat["total"]["bodyBytes"], 45_000);
    let measured = json!({
        "measuredFrames":8,"tools":56000,"input":17600,"instructions":4000,"other":2400,
    });
    assert_eq!(chat["total"]["socketFrameBytes"], measured);
    assert_eq!(chat["byMode"]["continuation"]["socketFrameBytes"], measured);
    let single = database.request_diagnostics("drop").unwrap();
    let payload = &single["attempts"][0]["routing"]["transport"]["requestPayload"];
    assert_eq!(payload["socketRepeatedToolsBytes"], 6400);
    assert_eq!(
        payload["socketCacheBaseline"]["previousCachedInputTokens"],
        900
    );
    assert!(!single.to_string().contains("PRIVATE_"));
    assert!(!report.to_string().contains("PRIVATE_"));
}

#[test]
fn quota_refusals_use_the_matching_send_not_a_retry_number_or_final_projection() {
    use zenith_relay_core::{AttemptOutcome, error_codes, usage::BasisPointsCatalogDiagnostics};
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, attempt, outcome, rounds) in [
        ("retry", 1, AttemptOutcome::RetrySelection, 0),
        ("after", 2, AttemptOutcome::ReturnedFailure, 1),
        ("unknown", 2, AttemptOutcome::ReturnedFailure, 0),
        ("projected", 2, AttemptOutcome::ReturnedFailure, 1),
        ("other_429", 2, AttemptOutcome::ReturnedFailure, 1),
    ] {
        let mut event = siwc(id, 0, None, Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED));
        event.success = false;
        event.attempt = attempt;
        event.http_status = 429;
        if id == "other_429" {
            event.error_category = Some("upstream_rate_limited".into());
        }
        event.routing.as_mut().unwrap().attempt_outcome = Some(outcome);
        event.tool_use.client_tool_count = 34;
        event.tool_use.basis_points_catalog = Some(BasisPointsCatalogDiagnostics {
            mode: "discovery".into(),
            discovery_rounds: rounds,
            discovery_latency_ms: (rounds > 0).then_some(42),
            ..Default::default()
        });
        database.record(&event).unwrap();
    }
    database
        .lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id = 'projected'",
            [],
        )
        .unwrap();
    let report = exported(&database, &UsageQuery::default());
    assert_eq!(
        report["cacheBreakdown"]["quotaRefusals"],
        json!({"retry_selection":1,"returned_after_discovery":1,"other":1})
    );
    let successes = exported(
        &database,
        &UsageQuery {
            success: Some(true),
            ..Default::default()
        },
    );
    assert_eq!(successes["cacheBreakdown"]["quotaRefusals"], json!({}));
}

#[test]
fn successful_tool_discovery_is_not_a_failed_send_but_an_error_still_is() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut step = siwc("lookup", 1200, Some(900), None);
    step.success = false;
    step.routing.as_mut().unwrap().attempt_outcome =
        Some(zenith_relay_core::AttemptOutcome::ToolDiscovery);
    database.record(&step).unwrap();
    step.attempt = 2;
    step.http_status = 502;
    step.error_category = Some("upstream_stream".into());
    database.record(&step).unwrap();
    let report = exported(&database, &UsageQuery::default());
    let cache = &report["cacheBreakdown"];
    assert_eq!(cache["siwc"]["sends"], 2);
    assert_eq!(cache["siwc"]["failedSends"], 1);
    assert_eq!(
        cache["byWorkload"]["tool_discovery"]["total"]["failedSends"],
        0
    );
    assert_eq!(cache["byWorkload"]["unknown"]["total"]["failedSends"], 1);
}

#[test]
fn cache_respects_attempt_filters_and_excludes_retries_outside_the_filter() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut failure = siwc("retried", 3000, Some(3000), Some("PRIVATE_CAUSE"));
    failure.success = false;
    failure.http_status = 503;
    database.record(&failure).unwrap();
    let mut final_send = siwc("retried", 100, Some(25), None);
    final_send.attempt = 2;
    database.record(&final_send).unwrap();
    let query = UsageQuery {
        success: Some(true),
        ..Default::default()
    };
    for legacy in [false, true] {
        if legacy {
            database
                .lock_connection()
                .unwrap()
                .execute(
                    "DELETE FROM request_attempts WHERE request_id = 'retried' AND attempt = 2",
                    [],
                )
                .unwrap();
        }
        let report = exported(&database, &query);
        let cache = &report["cacheBreakdown"];
        assert_eq!(cache["matchedAttempts"], 1);
        assert_eq!(cache["siwc"]["fromFinalProjection"], u64::from(legacy));
        assert_eq!(cache["siwc"]["inputTokens"], 100);
        assert_eq!(cache["siwc"]["cacheHitBps"], 2500);
        let all = exported(&database, &UsageQuery::default());
        let cache = &all["cacheBreakdown"];
        assert_eq!(cache["siwc"]["sends"], 2);
        assert_eq!(cache["siwc"]["inputTokens"], 3100);
        assert_eq!(cache["byWorkload"]["unknown"]["total"]["failedSends"], 1);
        assert!(!cache.to_string().contains("PRIVATE_"));
    }
}

#[test]
fn missing_or_impossible_counts_and_local_rows_do_not_turn_into_cache_misses() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut blocked = failed_send("blocked");
    blocked.error_category = Some("codex_background_blocked_task_title".into());
    database.record(&blocked).unwrap();
    let local = super::super::send_usage::pre_dispatch_rejection("local");
    database.record(&local).unwrap();
    database.record(&failed_send("unknown")).unwrap();
    let mut other = siwc("other", 500, Some(10), None);
    other.routing.as_mut().unwrap().endpoint_kind = Some("PRIVATE_ROUTE".into());
    database.record(&other).unwrap();
    database.record(&siwc("zero", 0, Some(0), None)).unwrap();
    database
        .record(&siwc("invalid", 40, Some(41), None))
        .unwrap();
    database.record(&siwc("missing", 40, None, None)).unwrap();
    let report = exported(&database, &UsageQuery::default());
    let cache = &report["cacheBreakdown"];
    assert_eq!(cache["localOnly"], 2);
    assert_eq!(cache["unknownEndpoint"], 1);
    assert_eq!(cache["otherEndpoints"], 1);
    assert_eq!(cache["siwc"]["sends"], 3);
    assert_eq!(cache["siwc"]["measuredSends"], 1);
    assert_eq!(cache["siwc"]["missingCounters"], 1);
    assert_eq!(cache["siwc"]["inconsistentCounters"], 1);
    assert_eq!(cache["siwc"]["zeroCachedSends"], 0);
    assert_eq!(cache["siwc"]["inputTokens"], 0);
    assert!(cache["siwc"]["cacheHitBps"].is_null());
    assert!(!cache.to_string().contains("PRIVATE_"));
}
