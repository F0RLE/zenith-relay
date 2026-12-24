use super::super::super::support::document;
use super::diagnostic_rows;
use serde_json::{Value, json};

#[test]
fn diagnostic_report_preserves_cache_affinity_without_owner_identifiers() {
    let mut row = diagnostic_rows().pop().unwrap();
    let member = json!({"quotaRemainingBasisPoints":null,"providerCreditsMicroUnits":null,
        "providerCreditsUnlimited":false,"inFlight":0,"effectiveCapacity":4});
    let mut evidence = json!({"selection":"warm_alternative","reason":"owner_unavailable",
        "ownerBlockReason":"capacity_busy","preferred":member,"selected":member,
        "bestQuotaRemainingBasisPoints":null,"bestProviderCreditsMicroUnits":null,
        "bestProviderCreditsUnlimited":false,"quotaSwitchMarginBasisPoints":500,
        "providerCreditSwitchMarginMicroUnits":15000000,"loadAllowanceRequests":1,
        "candidateId":"private-candidate","promptCacheKey":"private-key"});
    row.routing.as_mut().unwrap().cache_affinity =
        Some(serde_json::from_value(evidence.clone()).unwrap());
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let affinity = &report["attempts"][0]["routing"]["cacheAffinity"];
    assert_eq!(affinity["reason"], "owner_unavailable");
    assert_eq!(affinity["ownerBlockReason"], "capacity_busy");
    assert!(affinity.get("latencyMargin").is_none());
    assert!(affinity.get("latencyOverride").is_none());
    assert!(affinity.get("warmRanking").is_none());
    assert_eq!(affinity["quotaSwitchMarginBasisPoints"], 500);
    assert!(affinity["preferred"]["quotaRemainingBasisPoints"].is_null());
    assert!(!report.to_string().contains("private-candidate"));
    assert!(!report.to_string().contains("private-key"));

    evidence.as_object_mut().unwrap().remove("ownerBlockReason");
    evidence["reason"] = json!("health");
    evidence["healthFilter"] = json!("first_output_latency");
    evidence["loadAllowanceRequests"] = json!(2);
    evidence["latencyMargin"] = json!({"readUnits":4,"bestMs":4000,"preferredMs":5500,
        "extraMs":500,"passed":false,"candidateId":"private-candidate"});
    evidence["warmRanking"] = json!({"measured":1,"removedByFailure":0,"removedByLatency":1,
        "passedWithMargin":1,"removedByLoad":1,"removedByResources":0,
        "candidateId":"private-candidate","promptCacheKey":"private-key"});
    row.routing.as_mut().unwrap().cache_affinity =
        Some(serde_json::from_value(evidence.clone()).unwrap());
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let affinity = &report["attempts"][0]["routing"]["cacheAffinity"];
    assert_eq!(affinity["healthFilter"], "first_output_latency");
    assert_eq!(affinity["latencyMargin"]["extraMs"], 500);
    assert_eq!(affinity["latencyMargin"]["passed"], false);
    assert_eq!(affinity["warmRanking"]["passedWithMargin"], 1);
    assert!(affinity["warmRanking"].get("latencyOverrides").is_none());
    assert_eq!(affinity["warmRanking"]["removedByLoad"], 1);
    assert!(!report.to_string().contains("private-candidate"));
    assert!(!report.to_string().contains("private-key"));

    evidence.as_object_mut().unwrap().remove("latencyMargin");
    evidence.as_object_mut().unwrap().remove("healthFilter");
    evidence["selection"] = json!("preferred");
    evidence["reason"] = json!("retained");
    evidence["latencyOverride"] = json!({"readUnits":4,"bestMs":4000,"preferredMs":9000,
        "candidateId":"private-candidate"});
    evidence["warmRanking"]["passedWithMargin"] = json!(0);
    evidence["warmRanking"]["latencyOverrides"] = json!(1);
    row.routing.as_mut().unwrap().cache_affinity = Some(serde_json::from_value(evidence).unwrap());
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let affinity = &report["attempts"][0]["routing"]["cacheAffinity"];
    assert!(affinity.get("latencyMargin").is_none());
    assert_eq!(
        affinity["latencyOverride"],
        json!({"readUnits":4,"bestMs":4000,"preferredMs":9000})
    );
    assert_eq!(affinity["warmRanking"]["latencyOverrides"], 1);
    assert!(!report.to_string().contains("private-candidate"));
    assert!(!report.to_string().contains("private-key"));
}

#[test]
fn diagnostic_report_separates_post_policy_catalog_from_prompt_embedded_contracts() {
    let mut row = diagnostic_rows().pop().unwrap();
    row.tool_use = Some(serde_json::from_value(json!({
        "clientToolCount": 312, "forwardedToolCount": 312, "forwardedSchemaBytes": 389861,
        "toolCallCount": 0, "textOutput": true, "policyMode": "pass_through",
        "upstreamContext": {"bodyBytes": 8000, "instructionBytes": 6000, "conversationBytes": 1000, "toolCatalogBytes": 0,
            "instructionPlacement":{"leadingBytes":5600,"trailingBytes":400},
            "conversation": {"messageBytes":400,"toolCallBytes":200,"toolResultBytes":250,
                "reasoningBytes":100,"attachmentBytes":40,"otherBytes":10,"itemCount":5,"attachmentCount":1}},
        "basisPointsCatalog": {"mode": "discovery", "fullSchemaBytes": 300000,
            "selectionReason":"automatic_discovery", "relayToolInstructionBytes":5500,
            "renderedSchemaBytes": 2075, "catalogPromptBytes": 4500, "loadedToolCount": 4, "discoveryRounds": 1}
    })).unwrap());
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let tools = &report["attempts"][0]["tools"];
    assert_eq!(tools["policyCatalog"]["toolCount"], 312);
    assert_eq!(tools["policyCatalog"]["schemaBytes"], 389861);
    assert!(tools.get("forwardedToolCount").is_none());
    assert!(tools.get("forwardedSchemaBytes").is_none());
    assert_eq!(tools["upstreamContext"]["toolCatalogBytes"], 0);
    assert_eq!(
        tools["upstreamContext"]["instructionPlacement"],
        json!({"leadingBytes":5600,"trailingBytes":400})
    );
    assert_eq!(tools["catalog"]["loadedToolCount"], 4);
    assert_eq!(tools["catalog"]["renderedSchemaBytes"], 2075);
    assert_eq!(tools["catalog"]["selectionReason"], "automatic_discovery");
    assert_eq!(tools["catalog"]["relayToolInstructionBytes"], 5500);
    assert_eq!(
        tools["upstreamContext"]["conversation"]["toolResultBytes"],
        250
    );
    assert_eq!(
        tools["upstreamContext"]["conversation"]["attachmentCount"],
        1
    );
    assert_eq!(
        tools["catalog"]["representation"],
        "prompt_text_not_native_tools_array"
    );
    assert!(tools["catalog"]["lookup"].is_null());
}

#[test]
fn diagnostic_report_keeps_native_catalog_and_lookup_counts_distinct_from_client_calls() {
    let mut row = diagnostic_rows().remove(0);
    row.tool_use = Some(
        serde_json::from_value(json!({
            "clientToolCount": 181, "forwardedToolCount": 7,
            "upstreamToolCallCount": 1, "toolCallCount": 0, "textOutput": false,
            "basisPointsCatalog": {
                "mode": "discovery", "representation": "native_additional_tools",
                "fullSchemaBytes": 182500, "renderedSchemaBytes": 1710,
                "catalogPromptBytes": 780, "loadedToolCount": 4, "discoveryRounds": 1,
                "lookup": {"exactCalls": 1, "searchCalls": 0, "invalidCalls": 1, "noMatchCalls": 0,
                    "invalidReasons": {"unknown_name":1},
                    "alreadyAvailableCalls": 0, "newlyLoadedTools": 2, "name": "private-tool"}
            }
        }))
        .unwrap(),
    );
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let tools = &report["attempts"][0]["tools"];
    assert_eq!(
        tools["catalog"]["representation"],
        "native_additional_tools"
    );
    assert_eq!(
        tools["catalog"]["lookup"],
        json!({"exactCalls": 1, "searchCalls": 0, "invalidCalls": 1, "noMatchCalls": 0,
            "invalidReasons": {"unknown_name":1},
            "alreadyAvailableCalls": 0, "newlyLoadedTools": 2})
    );
    assert_eq!(tools["upstreamToolCallCount"], 1);
    assert_eq!(tools["toolCallCount"], 0);
    assert!(!report.to_string().contains("private-tool"));

    let legacy = row
        .tool_use
        .as_mut()
        .unwrap()
        .basis_points_catalog
        .as_mut()
        .unwrap();
    legacy.representation = None;
    legacy.lookup = None;
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let catalog = &report["attempts"][0]["tools"]["catalog"];
    assert_eq!(catalog.get("representation"), Some(&Value::Null));
    assert_eq!(catalog.get("lookup"), Some(&Value::Null));
}

#[test]
fn diagnostic_report_preserves_final_encoded_payload_without_private_content() {
    let mut row = diagnostic_rows().pop().unwrap();
    row.routing.as_mut().unwrap().transport = Some(
        serde_json::from_value(json!({
            "upstream":"http","mode":"native","requestPayload":{
                "mode":"full","fullRequestReason":"no_previous_response_id",
                "jsonBytes":100000,"bodyBytes":2000,"contentEncoding":"zstd","compressionMs":0,
                "compressionUs":420,"authorizationMs":748,
                "httpDispatchPreparationMs":0,"httpSendToHeadersMs":12
            }
        }))
        .unwrap(),
    );
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let transport = &report["attempts"][0]["routing"]["transport"];
    let payload = &transport["requestPayload"];
    assert_eq!(
        transport["codexServerTimingAvailability"],
        "unsupported_for_transport"
    );
    assert_eq!(payload["jsonBytes"], 100000);
    assert_eq!(payload["bodyBytes"], 2000);
    assert_eq!(payload["compressionMs"], 0);
    assert_eq!(payload["compressionUs"], 420);
    assert_eq!(payload["authorizationMs"], 748);
    assert_eq!(payload["httpDispatchPreparationMs"], 0);
    assert_eq!(payload["httpSendToHeadersMs"], 12);
    assert_eq!(payload["contentEncoding"], "zstd");
    assert_eq!(payload["fullRequestReason"], "no_previous_response_id");
    assert!(
        report["semantics"]["payload"]
            .as_str()
            .unwrap()
            .contains("not an acknowledgement")
    );
}

#[test]
fn diagnostic_report_distinguishes_missing_from_explicitly_unavailable_cache() {
    for (provider, availability) in [
        (Value::Null, "not_observed"),
        (json!({"type":"unavailable"}), "reported_unavailable"),
        (json!({"type":"cache_hit"}), "reported"),
    ] {
        let mut row = diagnostic_rows().pop().unwrap();
        row.routing.as_mut().unwrap().cache_context = Some(
            serde_json::from_value(json!({
                "baseline":"first_observation","scope":"unavailable",
                "clientChanges":[],"upstreamChanges":[],"relayChanges":[],
                "clientHistory":{"comparison":"not_compared"},
                "upstreamHistory":{"comparison":"not_compared"},
                "relayHistory":{"comparison":"not_compared"},
                "provider":provider
            }))
            .unwrap(),
        );
        let report = document(Some(&row), std::slice::from_ref(&row), false);
        let context = &report["attempts"][0]["routing"]["cacheContext"];
        assert_eq!(context["providerAvailability"], availability);
        assert_eq!(context["provider"], provider);
    }
}

fn preparation_report(total: Option<u64>, phases: Value) -> Value {
    let mut row = diagnostic_rows().pop().unwrap();
    row.routing.as_mut().unwrap().transport = Some(
        serde_json::from_value(json!({
            "upstream": "http", "mode": "basis_points",
            "requestPreparationMs": total, "requestPreparation": phases
        }))
        .unwrap(),
    );
    document(Some(&row), std::slice::from_ref(&row), false)
}

#[test]
fn diagnostic_report_explains_preparation_remainder_without_adding_nested_validation() {
    for (phases, phase_count) in [
        (
            json!({"bodyMs":139,"schemaValidationMs":22,"catalogMs":71,"attachmentsMs":2175}),
            3,
        ),
        (
            json!({"bodyMs":139,"schemaValidationMs":22,"catalogMs":31,"serializationMs":40,"attachmentsMs":2175}),
            4,
        ),
        (
            json!({"bodyMs":139,"schemaValidationMs":22,"catalogMs":21,"serializationMs":40,"attachmentsMs":2175,"contextAccountingMs":10}),
            5,
        ),
        (
            json!({"bodyMs":139,"schemaValidationMs":22,"catalogMs":17,"cacheContextMs":4,"serializationMs":40,"attachmentsMs":2175,"contextAccountingMs":10}),
            6,
        ),
        (
            json!({"bodyMs":139,"schemaValidationMs":22,"catalogMs":21,"serializationMs":40,"attachmentsMs":2175,"contextAccountingMs":10,
                "attachments":{"credentialMs":100,"stagingMs":25,"resolveMs":2050,"imageCount":3,"fileReferences":1,"uploadedImages":1,"uploadedBytes":1024,"reusedImages":1,
                    "fileId":"private-attachment-sentinel"}}),
            5,
        ),
    ] {
        let report = preparation_report(Some(2408), phases);
        let transport = &report["attempts"][0]["routing"]["transport"];
        assert_eq!(transport["requestPreparationMs"], 2408);
        assert_eq!(transport["requestPreparation"]["schemaValidationMs"], 22);
        let accounting = &transport["preparationAccounting"];
        assert_eq!(accounting["measuredNonOverlappingPhasesMs"], 2385);
        assert_eq!(accounting["unattributedMs"], 23);
        assert_eq!(accounting["observedPhaseCount"], phase_count);
        assert_eq!(accounting["status"], "consistent");
        assert!(!report.to_string().contains("private-attachment-sentinel"));
    }
}

#[test]
fn diagnostic_report_does_not_turn_missing_or_conflicting_timing_into_zero() {
    for (total, phases, status) in [
        (Some(1), json!({"bodyMs": 2}), "inconsistent"),
        (
            Some(u64::MAX),
            json!({"bodyMs": u64::MAX, "catalogMs": 1}),
            "inconsistent",
        ),
        (None, json!({"bodyMs": 2}), "not_observed"),
        (Some(22), json!({"schemaValidationMs": 22}), "not_observed"),
        (Some(22), Value::Null, "not_observed"),
    ] {
        let report = preparation_report(total, phases);
        let accounting = &report["attempts"][0]["routing"]["transport"]["preparationAccounting"];
        assert_eq!(accounting["status"], status);
        assert!(accounting["unattributedMs"].is_null());
    }
    let report = preparation_report(Some(0), json!({"bodyMs": 0}));
    let accounting = &report["attempts"][0]["routing"]["transport"]["preparationAccounting"];
    assert_eq!(accounting["status"], "consistent");
    assert_eq!(accounting["unattributedMs"], 0);
    assert_eq!(accounting["observedPhaseCount"], 1);
}
