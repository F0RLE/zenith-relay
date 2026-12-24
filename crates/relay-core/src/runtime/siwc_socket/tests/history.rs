use super::*;
use crate::usage::{
    FullRequestReason, SocketHistoryRejection, SocketInputBoundary, SocketMarkerChange,
    SocketReplayItemKind,
};

const TRACE: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";

fn checkpoint(body: &Value, catalog: Option<&Catalog>) -> planner::Checkpoint {
    let mut saved = planner::parse(&serde_json::to_vec(body).unwrap())
        .unwrap()
        .with_diagnostics(true, None)
        .plan_catalog(None, catalog.map(|c| c as &dyn NativeCatalog), None)
        .state
        .complete(&json!({"id":"PRIVATE_RESPONSE","status":"completed",
            "output":[{"role":"assistant","content":"answer"}]}))
        .unwrap();
    if catalog.is_some() {
        let approval = CatalogCheckpointApproval::default();
        saved.catalog_approval = Some(approval.clone());
        approval.approve();
    }
    saved
}

fn changed(saved: &planner::Checkpoint, body: &Value) -> crate::usage::SocketInputComparison {
    let planned = plan(body, Some(saved));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    let wire: Value = serde_json::from_str(&planned.payload).unwrap();
    assert!(wire.get("previous_response_id").is_none());
    assert_eq!(wire["input"], body["input"]);
    let quiet = planner::parse_observed(&serde_json::to_vec(body).unwrap(), false)
        .unwrap()
        .plan(Some(saved));
    assert_eq!(quiet.payload, planned.payload);
    assert!(quiet.input_comparison.is_none());
    let comparison = planned.input_comparison.unwrap();
    let encoded = serde_json::to_string(&comparison).unwrap();
    for private in ["PRIVATE", TRACE, OTHER] {
        assert!(!encoded.contains(private));
    }
    comparison
}

#[test]
fn replay_distinguishes_generated_slots_from_the_first_changed_tool_result() {
    let declaration = json!({"type":"additional_tools","tools":[{"name":"PRIVATE_TOOL"}]});
    let mut prior = vec![
        declaration.clone(),
        json!({"role":"developer","content":"index"}),
    ];
    let mut current = vec![json!({"role":"user","content":"PRIVATE_INPUT"}); 210];
    prior.extend_from_slice(&current);
    let mut catalog = Catalog(CatalogReplay::new(&json!([])));
    for name in ["PRIVATE_A", "PRIVATE_B"] {
        catalog.0.generated_declaration(prior.len());
        prior.push(declaration.clone());
        let pair = [
            json!({"type":"function_call","name":name,"call_id":name,"arguments":"PRIVATE_ARGS"}),
            json!({"type":"function_call_output","call_id":name,"output":"PRIVATE_RESULT"}),
        ];
        prior.extend_from_slice(&pair);
        current.extend(pair);
    }
    let saved = checkpoint(&request(Value::Array(prior)), Some(&catalog));
    current[211]["output"] = json!("PRIVATE_EDIT");
    current.extend([
        json!({"role":"assistant","content":"answer"}),
        json!({"role":"user","content":"next"}),
    ]);
    let next = request(Value::Array(current));
    let evidence = changed(&saved, &next);
    assert_eq!(evidence.shared_after_catalog_headers, 210);
    assert_eq!(
        evidence.history_rejection,
        Some(SocketHistoryRejection::PriorInput)
    );
    let public = evidence.public_input.unwrap();
    assert_eq!(
        (public.previous_generated, public.current_generated),
        (2, 0)
    );
    assert_eq!((public.previous_items, public.current_items), (214, 216));
    assert_eq!(public.shared_items, 211);
    assert_eq!(public.marker_only_differences, 0);
    assert_eq!(public.content_differences, 1);
    assert!(public.later_content_difference.is_none());
    let first = public.first_difference.unwrap();
    assert_eq!(first.previous_index, 214);
    assert_eq!(first.current_index, Some(211));
    assert_eq!(
        first.previous_kind,
        SocketReplayItemKind::FunctionCallOutput
    );
    assert_eq!(first.current_kind, Some(first.previous_kind));
    assert_eq!(first.boundary, SocketInputBoundary::ItemChanged);
    let mut verified = next;
    verified["input"][211]["output"] = json!("PRIVATE_RESULT");
    let delta = plan(&verified, Some(&saved));
    assert!(delta.state.catalog_disabled);
    assert!(delta.input_comparison.is_none());
    let wire: Value = serde_json::from_str(&delta.payload).unwrap();
    assert_eq!(wire["input"], json!([verified["input"][215]]));
    assert_eq!(wire["tool_choice"], "none");
}

#[test]
fn marker_directions_are_redacted_and_a_later_content_edit_is_not_marker_only() {
    let bare = json!({"type":"message","id":"PRIVATE_ID","role":"assistant","content":[]});
    let mut marked = bare.clone();
    marked["agent"] = json!({"agent_name":"/root"});
    marked["status"] = json!("completed");
    marked["metadata"] = json!({"turn_id":TRACE});
    let mut changed_turn = marked.clone();
    changed_turn["metadata"]["turn_id"] = json!(OTHER);
    for (before, after, direction, turn) in [
        (
            &marked,
            &bare,
            Some(SocketMarkerChange::Removed),
            SocketMarkerChange::Removed,
        ),
        (
            &bare,
            &marked,
            Some(SocketMarkerChange::Added),
            SocketMarkerChange::Added,
        ),
        (&marked, &changed_turn, None, SocketMarkerChange::Changed),
    ] {
        let old = request(json!([before,before,{"role":"user","content":"PRIVATE_TEXT"}]));
        let saved = checkpoint(&old, None);
        let mut next = request(json!([after, after, old["input"][2]]));
        let public = changed(&saved, &next).public_input.unwrap();
        let first = public.first_difference.unwrap();
        assert_eq!(first.previous_kind, SocketReplayItemKind::AssistantMessage);
        assert_eq!(first.boundary, SocketInputBoundary::MarkersChanged);
        assert_eq!(first.root_agent, direction);
        assert_eq!(first.completed_status, direction);
        assert_eq!(first.turn_id, Some(turn));
        assert!(public.later_content_difference.is_none());
        assert_eq!(
            (public.marker_only_differences, public.content_differences),
            (2, 0)
        );
        next["input"][2]["content"] = json!("PRIVATE_EDIT");
        let mixed = changed(&saved, &next).public_input.unwrap();
        assert_eq!(mixed.first_difference, Some(first));
        let later = mixed.later_content_difference.unwrap();
        assert_eq!(later.previous_index, 2);
        assert_eq!(later.previous_kind, SocketReplayItemKind::UserMessage);
        assert_eq!(later.boundary, SocketInputBoundary::ItemChanged);
        assert_eq!(
            (mixed.marker_only_differences, mixed.content_differences),
            (2, 1)
        );
    }
}

#[test]
fn shorter_or_unknown_client_items_are_not_generated_declarations() {
    let client = json!({"type":"additional_tools","role":"developer","tools":[]});
    let body = request(json!([client, {"type":"PRIVATE_KIND","PRIVATE_FIELD":"PRIVATE_VALUE"}]));
    let saved = checkpoint(&body, None);
    let short = changed(&saved, &request(json!([client])))
        .public_input
        .unwrap();
    assert_eq!(short.previous_generated, 0);
    assert_eq!(short.shared_items, 1);
    let first = short.first_difference.unwrap();
    assert_eq!(first.boundary, SocketInputBoundary::Shorter);
    assert_eq!(first.previous_kind, SocketReplayItemKind::Other);
    assert!(first.current_kind.is_none() && first.current_index.is_none());
    assert_eq!(
        (short.marker_only_differences, short.content_differences),
        (0, 0)
    );
    let edited = changed(
        &saved,
        &request(json!([{"role":"developer","content":"index"}])),
    );
    let first = edited.public_input.unwrap().first_difference.unwrap();
    assert_eq!(first.previous_kind, SocketReplayItemKind::AdditionalTools);
    assert_eq!(
        first.current_kind,
        Some(SocketReplayItemKind::DeveloperMessage)
    );
}

#[test]
fn invalid_generated_positions_never_authorize_a_delta_or_claim_public_alignment() {
    let declaration = json!({"type":"additional_tools","tools":[]});
    let body = request(json!([declaration, {"role":"developer","content":"index"},
        declaration, declaration, {"role":"user","content":"PRIVATE_TEXT"}]));
    let next = request(
        json!([body["input"][4],{"role":"assistant","content":"answer"},
        {"role":"user","content":"next"}]),
    );
    for slots in [[2, 2], [3, 2], [1, 2], [2, 5]] {
        let mut catalog = Catalog(CatalogReplay::new(&json!([])));
        for index in slots {
            catalog.0.generated_declaration(index);
        }
        let evidence = changed(&checkpoint(&body, Some(&catalog)), &next);
        assert_eq!(
            evidence.history_rejection,
            Some(SocketHistoryRejection::GeneratedDeclaration)
        );
        assert!(evidence.public_input.is_none());
    }
}
