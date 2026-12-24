use super::*;

fn catalog_plan(
    public: &[Value],
    previous: Option<&planner::Checkpoint>,
    observe: bool,
) -> planner::Plan {
    let mut items = vec![
        json!({"type":"additional_tools","tools":[]}),
        json!({"role":"developer","content":"index"}),
    ];
    items.extend_from_slice(public);
    let body = request(Value::Array(items));
    let catalog = Catalog(CatalogReplay::new(&json!([])));
    planner::parse_observed(&serde_json::to_vec(&body).unwrap(), observe)
        .unwrap()
        .with_diagnostics(observe, None)
        .plan_catalog(previous, Some(&catalog), None)
}

fn approved(plan: planner::Plan, id: &str, output: &Value) -> planner::Checkpoint {
    let mut saved = plan
        .state
        .complete(&json!({"id":id,"status":"completed","output":[output],
            "usage":{"input_tokens":1000,"input_tokens_details":{"cached_tokens":950}}}))
        .unwrap();
    let approval = CatalogCheckpointApproval::default();
    saved.catalog_approval = Some(approval.clone());
    approval.approve();
    saved
}

fn reply() -> Value {
    json!({"type":"message","role":"assistant","id":"last","content":[]})
}

fn text_only(mut public: Vec<Value>) -> Value {
    public.extend([reply(), json!({"role":"user","content":"text only"})]);
    request(Value::Array(public))
}

#[test]
fn delta_positions_require_the_exact_public_input_and_exclude_client_duplicates() {
    let item = traced(&json!({"type":"reasoning","id":"rs_one","summary":[]}));
    let user = json!({"role":"user","content":"start"});
    let prior = approved(
        catalog_plan(std::slice::from_ref(&user), None, false),
        "one",
        &item,
    );
    let public = json!([user, item, item]);
    let delta = catalog_plan(public.as_array().unwrap(), Some(&prior), false);
    let proof = delta.public_input.unwrap();
    assert_eq!(
        proof.verified_slots("synthetic-model", &public),
        Some(&[1][..])
    );
    assert!(proof.verified_slots("other", &public).is_none());
    for i in 0..3 {
        let mut changed = public.clone();
        changed[i]["extra"] = json!(true);
        assert!(proof.verified_slots("synthetic-model", &changed).is_none());
    }
    let fresh = catalog_plan(public.as_array().unwrap(), None, true);
    assert!(fresh.public_input.is_none());
}

#[test]
fn disabled_turns_retain_only_unconsumed_projected_witnesses() {
    let item = traced(&json!({"type":"reasoning","id":"rs_one","summary":[]}));
    let forged = traced(&json!({"type":"reasoning","id":"client","summary":[]}));
    let start = approved(
        catalog_plan(std::slice::from_ref(&forged), None, true),
        "first",
        &item,
    );
    let public = vec![forged, item, json!({"role":"user","content":"more"})];
    let saved = approved(catalog_plan(&public, Some(&start), true), "next", &reply());
    let mut disabled = text_only(public);
    disabled["parallel_tool_calls"] = json!(false);
    let after = plan(&disabled, Some(&saved));
    assert!(after.state.catalog_disabled);
    assert!(after.public_input.is_none());
    let complete = |state: planner::RequestState, id: &str| {
        state
            .complete(&json!({"id":id,"status":"completed","output":[reply()]}))
            .unwrap()
    };
    let checkpoint = complete(after.state, "disabled");
    let mut follow = text_only(disabled["input"].as_array().unwrap().clone());
    follow["parallel_tool_calls"] = json!(false);
    follow["input"][1]
        .as_object_mut()
        .unwrap()
        .remove("metadata");
    let delta = plan(&follow, Some(&checkpoint));
    assert_eq!(delta.prior_turn_omissions, Some(1));
    let wire: Value = serde_json::from_str(&delta.payload).unwrap();
    assert_eq!(wire["previous_response_id"], "disabled");
    assert_eq!(
        wire["input"],
        json!([follow["input"].as_array().unwrap().last().unwrap()])
    );
    assert_eq!(wire["tools"], json!([]));
    assert_eq!(wire["tool_choice"], "none");
    assert_eq!(wire["parallel_tool_calls"], false);
    let mut changed = follow.clone();
    changed["input"][0]
        .as_object_mut()
        .unwrap()
        .remove("metadata");
    assert_full(&changed, &checkpoint, 1);
    changed = follow.clone();
    changed["input"][1][NATIVE]["turn_id"] = json!(OTHER);
    assert_full(&changed, &checkpoint, 0);
    let next = complete(delta.state, "restricted");
    let mut reintroduced = text_only(follow["input"].as_array().unwrap().clone());
    reintroduced["parallel_tool_calls"] = json!(false);
    reintroduced["input"][1] = disabled["input"][1].clone();
    assert_full(&reintroduced, &next, 0);
}

fn assert_full(body: &Value, saved: &planner::Checkpoint, omissions: u32) {
    let planned = plan(body, Some(saved));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    assert_eq!(planned.prior_turn_omissions, Some(omissions));
    assert!(planned.output_reconciled.is_none());
    assert!(!planned.state.catalog_disabled);
    let wire: Value = serde_json::from_str(&planned.payload).unwrap();
    assert!(wire.get("previous_response_id").is_none());
    assert_eq!(wire["input"], body["input"]);
}

#[test]
fn visible_lookup_traces_need_an_unbroken_chain_and_exact_public_replay() {
    for reset in [None, Some(0), Some(1)] {
        let mut catalog = Catalog(CatalogReplay::new(&json!([])));
        let item = traced(&json!({"type":"reasoning","id":"rs_prior","summary":[]}));
        let prior = approved(catalog_plan(&[], None, true), "prior", &item);
        let prefix = vec![item, json!({"role":"user","content":"start"})];
        let mut current = catalog_plan(&prefix, Some(&prior), true);
        let proof = current.public_input.clone().unwrap();
        let wire: Value = serde_json::from_str(&catalog_plan(&prefix, None, true).payload).unwrap();
        let mut input = wire["input"].as_array().unwrap().clone();
        let mut visible = Vec::new();
        for i in 0..2 {
            let id = format!("hidden_{i}");
            let item = traced(&json!({"type":"reasoning","id":format!("rs_{i}"),"summary":[]}));
            let lookup = traced(&json!({"type":"function_call","id":format!("fc_{i}"),
                "name":"relay_catalog","call_id":id,"arguments":"{}"}));
            let mut saved = current
                .state
                .complete(&json!({
                    "id":id,"status":"completed","output":[item,lookup]
                }))
                .unwrap();
            let approval = CatalogCheckpointApproval {
                public_input: current.public_input,
                ..Default::default()
            };
            saved.catalog_approval = Some(approval.clone());
            approval.approve_lookup();
            catalog.0.record_lookup(input.len(), Some(&id), [], true);
            visible.push(item.clone());
            input.extend([
                item,
                lookup,
                json!({"type":"function_call_output","call_id":id,"output":"ok"}),
            ]);
            let body = request(Value::Array(input.clone()));
            let previous = (reset != Some(i)).then_some(&saved);
            current = planner::parse(&serde_json::to_vec(&body).unwrap())
                .unwrap()
                .with_diagnostics(true, None)
                .plan_catalog(previous, Some(&catalog), None);
            assert_eq!(current.full_request_reason.is_some(), previous.is_none());
            if reset.is_none_or(|round| i < round) {
                let carried = current.public_input.as_ref().unwrap();
                assert!(std::sync::Arc::ptr_eq(carried, &proof));
            } else {
                assert!(current.public_input.is_none());
            }
        }
        let saved = approved(current, "public", &reply());
        assert_eq!(saved.can_attest_output(), reset.is_none());
        catalog.0.confirm(&json!({"id":"public"}), &visible);
        let mut omitted = visible.clone();
        omitted[0].as_object_mut().unwrap().remove("metadata");
        let replay = plan(&text_only([prefix.clone(), omitted].concat()), Some(&saved));
        let baseline = replay.cache_baseline.unwrap();
        assert!(baseline.previous_lookup_round);
        assert_eq!(baseline.output_turn_omissions, Some(1));
        for conflict in [false, true] {
            let mut public = visible.clone();
            if conflict {
                public[1][NATIVE]["turn_id"] = json!(OTHER);
            }
            let mut public = [prefix.clone(), public].concat();
            public.extend([reply(), json!({"role":"user","content":"next"})]);
            let replay = catalog_plan(&public, Some(&saved), true);
            assert!(replay.full_request_reason.is_none());
            let final_turn = approved(replay, "last", &reply());
            for item in &mut public[2..4] {
                item.as_object_mut().unwrap().remove("metadata");
            }
            public[3][NATIVE]["turn_id"] = json!(TRACE);
            let body = text_only(public);
            if reset.is_some() || conflict {
                assert_full(&body, &final_turn, u32::from(reset.is_none()));
            } else {
                let delta = plan(&body, Some(&final_turn));
                assert!(delta.state.catalog_disabled);
                assert_eq!(delta.prior_turn_omissions, Some(2));
            }
        }
    }
}

#[test]
fn materialized_traces_require_the_exact_stored_prefix_and_public_approval() {
    let item = traced(&json!({"type":"reasoning","id":"rs_public","summary":[]}));
    let start = json!({"role":"user","content":"start"});
    let initial = request(json!([start]));
    let output = json!({"id":"prior","status":"completed","output":[item]});
    let (_, mut snapshot) =
        crate::NativeResponsesReplayState::from_response(&initial, "synthetic-model", &output)
            .unwrap();
    let catalog = Catalog(CatalogReplay::new(&json!([])));
    // The untrusted suffix is identical to the real output, including its ID.
    let fresh = request(json!([
        {"type":"additional_tools","tools":[]},
        {"role":"developer","content":"index"},
        start, item, item
    ]));
    let prepare = |body: &Value, origin: &crate::protocol::NativeReplayOrigin| {
        planner::parse(&serde_json::to_vec(body).unwrap())
            .unwrap()
            .plan_with_origin(None, Some(&catalog), None, Some(origin))
    };
    let serialized = serde_json::to_vec(&snapshot).unwrap();
    let raw = prepare(&fresh, &snapshot.origin());
    assert!(raw.materialized_turns.is_none());
    snapshot.record_public_outputs(None, planner::duplicate_turn);
    assert_eq!(serde_json::to_vec(&snapshot).unwrap(), serialized);
    let origin = snapshot.origin();
    let full = prepare(&fresh, &origin);
    assert_eq!(full.materialized_turns, Some(1));
    let mut saved = full
        .state
        .complete(&json!({"id":"new","status":"completed","output":[reply()]}))
        .unwrap();
    let approval = CatalogCheckpointApproval::default();
    approval.mark_complete_chain();
    saved.catalog_approval = Some(approval.clone());
    let mut stripped = item.clone();
    stripped.as_object_mut().unwrap().remove("metadata");
    let removal = text_only(vec![start.clone(), stripped.clone(), item.clone()]);
    assert_eq!(
        plan(&removal, Some(&saved)).full_request_reason,
        Some(FullRequestReason::SocketCheckpointUnavailable)
    );
    approval.approve();
    assert!(plan(&removal, Some(&saved)).state.catalog_disabled);
    assert_full(
        &text_only(vec![start, stripped.clone(), stripped]),
        &saved,
        1,
    );
    let count = |body: &Value| prepare(body, &origin).materialized_turns;
    for pointer in ["/model", "/input/2/content", "/input/3/id"] {
        let mut changed = fresh.clone();
        *changed.pointer_mut(pointer).unwrap() = json!("different");
        assert!(count(&changed).is_none());
    }
    let mut conflict = fresh.clone();
    conflict["input"][3][NATIVE]["turn_id"] = json!(OTHER);
    assert!(count(&conflict).is_none());
    drop(snapshot);
    assert!(origin.snapshot().is_none());
    assert!(count(&fresh).is_none());
}

#[test]
fn catalog_reactivation_rebuilds_proof_from_full_scoped_replay_not_the_old_socket() {
    let start = json!({"role":"user","content":"start"});
    let item = traced(&json!({"type":"reasoning","id":"rs_public","summary":[]}));
    let response = json!({"id":"provider","status":"completed","output":[item]});
    let (_, mut snapshot) = crate::NativeResponsesReplayState::from_response(
        &request(json!([start])),
        "synthetic-model",
        &response,
    )
    .unwrap();
    snapshot.record_public_outputs(None, planner::duplicate_turn);
    let prior = approved(plan(&request(json!([start])), None), "local", &reply());
    let catalog = Catalog(CatalogReplay::new(&json!([])));
    let mut stripped = item.clone();
    stripped.as_object_mut().unwrap().remove("metadata");
    for observe in [false, true] {
        for scoped in [false, true] {
            let body = request(json!([
                {"type":"additional_tools","tools":[]},{"role":"developer","content":"index"},
                start, item, {"role":"user","content":"activate"}
            ]));
            let origin = snapshot.origin();
            let full = planner::parse_observed(&serde_json::to_vec(&body).unwrap(), observe)
                .unwrap()
                .with_diagnostics(observe, None)
                .plan_with_origin(
                    Some(&prior),
                    Some(&catalog),
                    None,
                    scoped.then_some(&origin),
                );
            assert_eq!(
                full.full_request_reason,
                Some(FullRequestReason::SocketSettingsChanged)
            );
            assert_eq!(full.materialized_turns, scoped.then_some(1));
            let wire: Value = serde_json::from_str(&full.payload).unwrap();
            assert!(wire.get("previous_response_id").is_none());
            assert_eq!(wire["input"], body["input"]);
            let saved = approved(full, "activated", &reply());
            let next = text_only(vec![
                start.clone(),
                stripped.clone(),
                body["input"][4].clone(),
            ]);
            let delta = plan(&next, Some(&saved));
            let wire: Value = serde_json::from_str(&delta.payload).unwrap();
            if scoped {
                assert_eq!(wire["previous_response_id"], "activated");
                assert_eq!(wire["input"].as_array().unwrap().len(), 1);
                assert_eq!(wire["tool_choice"], "none");
                assert_eq!(wire["tools"], json!([]));
            } else {
                assert!(wire.get("previous_response_id").is_none());
                assert_eq!(wire["input"], next["input"]);
            }
        }
    }
}

#[test]
fn materialized_suffix_cannot_recertify_old_positions_or_client_lookalikes() {
    let old = traced(&json!({"type":"reasoning","id":"rs_old","summary":[]}));
    let middle = traced(&json!({"type":"reasoning","id":"rs_middle","summary":[]}));
    let start = json!({"role":"user","content":"start"});
    let prior = approved(
        catalog_plan(&[start.clone(), old.clone()], None, true),
        "here",
        &reply(),
    );
    let snapshot =
        |input: Value, output: &Value, parent: Option<&crate::NativeResponsesReplayState>| {
            let response = json!({"id":"there","status":"completed","output":[output]});
            let (_, mut snapshot) = crate::NativeResponsesReplayState::from_response(
                &request(input),
                "synthetic-model",
                &response,
            )
            .unwrap();
            snapshot.record_public_outputs(parent, planner::duplicate_turn);
            snapshot
        };
    let parent = snapshot(json!([start]), &old, None);
    let replay = snapshot(json!([start, old, reply()]), &middle, Some(&parent));
    assert_eq!(replay.public_outputs(), &[1, 3]);
    let mut catalog = Catalog(CatalogReplay::new(&json!([])));
    catalog.0.generated_declaration(5);
    let mut body = request(json!([
        {"type":"additional_tools","tools":[]},{"role":"developer","content":"index"},
        start, old, reply(), {"type":"additional_tools","tools":[]}, middle, middle
    ]));
    let prepare = |body: &Value| {
        planner::parse(&serde_json::to_vec(body).unwrap())
            .unwrap()
            .with_diagnostics(true, None)
            .plan_with_origin(Some(&prior), Some(&catalog), None, Some(&replay.origin()))
    };
    let saved = approved(prepare(&body), "resumed", &reply());
    let mut public = vec![start, old, reply(), middle.clone(), middle];
    public[3].as_object_mut().unwrap().remove("metadata");
    let delta = plan(&text_only(public.clone()), Some(&saved));
    assert!(delta.state.catalog_disabled);
    assert_eq!(delta.prior_turn_omissions, Some(1));
    for untrusted in [1, 4] {
        let mut edited = public.clone();
        edited[untrusted]
            .as_object_mut()
            .unwrap()
            .remove("metadata");
        assert_full(&text_only(edited), &saved, 1);
    }
    // Telemetry is normalized for ordinary continuation, but exact snapshot
    // verification must reject even an earlier, otherwise harmless edit.
    body["input"][3][NATIVE]["content_token_count"] = json!(4);
    let altered = prepare(&body);
    assert!(altered.full_request_reason.is_none());
    assert_full(
        &text_only(public),
        &approved(altered, "edited", &reply()),
        0,
    );
}

#[test]
fn removal_omits_only_witnessed_traces_across_completed_public_turns() {
    for observe in [false, true] {
        let mut public = vec![json!({"role":"user","content":"start"})];
        let mut current = catalog_plan(&public, None, observe);
        for i in 0..12 {
            let call = traced(&json!({"type":"function_call","id":format!("fc_{i}"),
                "call_id":format!("call_{i}"),"name":"read","arguments":"{}"}));
            let saved = approved(current, &format!("resp_{i}"), &call);
            public.extend([
                call,
                json!({"type":"function_call_output","call_id":format!("call_{i}"),"output":"ok"}),
            ]);
            current = catalog_plan(&public, Some(&saved), observe);
            assert!(current.full_request_reason.is_none());
            assert_eq!(current.prior_turn_omissions, observe.then_some(0));
        }
        let saved = approved(current, "final", &reply());
        for item in &mut public {
            item.as_object_mut().unwrap().remove("metadata");
        }
        let body = text_only(public);
        let delta = plan(&body, Some(&saved));
        assert_eq!(delta.prior_turn_omissions, Some(12));
        assert_eq!(
            delta.output_reconciled,
            Some(SocketOutputReconciliation::OmittedDuplicateTurnMetadata)
        );
        let quiet = planner::parse_observed(&serde_json::to_vec(&body).unwrap(), false)
            .unwrap()
            .plan(Some(&saved));
        assert!(quiet.prior_turn_omissions.is_none() && quiet.output_reconciled.is_none());
        assert_eq!(quiet.payload, delta.payload);
        let wire: Value = serde_json::from_str(&delta.payload).unwrap();
        assert_eq!(
            wire["input"],
            json!([{"role":"user","content":"text only"}])
        );
        assert_eq!(wire["tools"], json!([]));
        assert_eq!(wire["tool_choice"], "none");
        assert_eq!(wire["previous_response_id"], "final");
        assert!(!delta.payload.contains(TRACE));

        let same_catalog = catalog_plan(body["input"].as_array().unwrap(), Some(&saved), observe);
        assert!(same_catalog.full_request_reason.is_none());
        assert_eq!(same_catalog.prior_turn_omissions, observe.then_some(12));
        let frame: Value = serde_json::from_str(&same_catalog.payload).unwrap();
        assert_eq!(frame["previous_response_id"], "final");
        assert_eq!(frame["input"], wire["input"]);
        assert!(!same_catalog.state.catalog_disabled);
        assert!(frame.get("tool_choice").is_none());
        let mut edited = body.clone();
        edited["input"][2]["output"] = json!("changed");
        assert_full(&edited, &saved, 12);
        if observe {
            let mut conflict = body.clone();
            conflict["input"][15][NATIVE]["turn_id"] = json!(OTHER);
            assert_full(&conflict, &saved, 11);
            let comparison = plan(&conflict, Some(&saved)).input_comparison.unwrap();
            let public = comparison.public_input.unwrap();
            assert_eq!(public.marker_only_differences, 12);
            assert_eq!(public.first_difference.unwrap().current_index, Some(1));
            let blocker = public.first_unverified_difference.unwrap();
            assert_eq!(blocker.previous_index, 17);
            assert_eq!(blocker.current_index, Some(15));
            assert_eq!(
                blocker.turn_id,
                Some(crate::usage::SocketMarkerChange::Removed)
            );
            let encoded = serde_json::to_string(&public).unwrap();
            assert!(!encoded.contains(TRACE) && !encoded.contains(OTHER));

            let mut short = body.clone();
            short["input"].as_array_mut().unwrap().truncate(6);
            let comparison = plan(&short, Some(&saved)).input_comparison.unwrap();
            let blocker = comparison
                .public_input
                .unwrap()
                .first_unverified_difference
                .unwrap();
            assert_eq!(blocker.previous_index, 8);
            assert_eq!(blocker.current_index, None);
            assert_eq!(blocker.boundary, crate::usage::SocketInputBoundary::Shorter);
        }
        for (field, value) in [
            ("arguments", json!("changed")),
            ("agent", json!({"agent_name":"/root"})),
            ("metadata", json!({"turn_id":OTHER})),
            ("metadata", json!({"turn_id":TRACE,"extra":false})),
            (NATIVE, json!({"turn_id":OTHER})),
        ] {
            let mut edited = body.clone();
            edited["input"][1][field] = value;
            assert_full(&edited, &saved, 11);
            let blocked = catalog_plan(edited["input"].as_array().unwrap(), Some(&saved), observe);
            assert_eq!(
                blocked.full_request_reason,
                Some(FullRequestReason::SocketHistoryChanged)
            );
            let frame: Value = serde_json::from_str(&blocked.payload).unwrap();
            assert!(frame.get("previous_response_id").is_none());
            assert_eq!(frame["input"][3], edited["input"][1]);
        }
    }
}

#[test]
fn replayed_turn_markers_never_change_the_written_tool_result_or_controls() {
    let catalog = Catalog(CatalogReplay::new(&json!([])));
    let search = json!([{"type":"web_search"}]);
    let mut body = request(json!([
        {"type":"additional_tools","tools":[]},
        {"role":"developer","content":"index"},
        {"role":"user","content":"task"}
    ]));
    body["tools"] = search.clone();
    body["parallel_tool_calls"] = json!(true);
    let prepare = |body: &Value| {
        planner::parse(&serde_json::to_vec(body).unwrap())
            .unwrap()
            .with_diagnostics(true, None)
    };
    let older = traced(&reply());
    let first = approved(
        prepare(&body).plan_catalog(None, Some(&catalog), None),
        "first",
        &older,
    );
    let follow = json!({"role":"user","content":"next"});
    body["input"]
        .as_array_mut()
        .unwrap()
        .extend([older, follow]);
    let call = traced(&json!({"type":"function_call","id":"fc","call_id":"c",
        "name":"read","arguments":"{}"}));
    let saved = approved(
        prepare(&body).plan_catalog(Some(&first), Some(&catalog), None),
        "parent",
        &call,
    );
    let result = json!({"type":"function_call_output","call_id":"c","output":"ok"});
    body["input"]
        .as_array_mut()
        .unwrap()
        .extend([call, result.clone()]);
    let mut expected = json!({"type":"response.create","model":"synthetic-model","store":false,
        "reasoning":{"effort":"high"},"input":[result],"previous_response_id":"parent",
        "tools":search,"parallel_tool_calls":true});
    for remove in [false, true] {
        let mut next = body.clone();
        if remove {
            next["input"].as_array_mut().unwrap().drain(..2);
            next["tools"] = json!([]);
            next["parallel_tool_calls"] = json!(false);
            expected["tool_choice"] = json!("none");
            expected["parallel_tool_calls"] = json!(false);
        }
        let catalog = (!remove).then_some(&catalog as &dyn NativeCatalog);
        let reference = prepare(&next).plan_catalog(Some(&saved), catalog, None);
        let frame: Value = serde_json::from_str(&reference.payload).unwrap();
        assert_eq!(frame, expected);
        if remove {
            // Adding a root field can change JSON key order. Compare values to
            // the absent-choice frame, and bytes for equal-shaped requests.
            let explicit = |choice: &str| {
                let mut input = next.clone();
                input["tool_choice"] = json!(choice);
                plan(&input, Some(&saved))
            };
            let banned = explicit("none");
            let automatic = explicit("auto");
            assert_eq!(
                serde_json::from_str::<Value>(&banned.payload).unwrap(),
                frame
            );
            assert_eq!(banned.payload, automatic.payload);
            for (planned, rewritten) in [(banned, false), (automatic, true)] {
                let parent = planned.cache_baseline.unwrap();
                assert!(parent.catalog_wire_changes.unwrap().tool_choice);
                assert_eq!(
                    parent.catalog_frame_rewrites.unwrap().tool_choice,
                    rewritten
                );
            }
        }
        for (prior, output) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut input = next.clone();
            let base = if remove { 1 } else { 3 };
            for (at, omit) in [(base, prior), (base + 2, output)] {
                if omit {
                    input["input"][at]
                        .as_object_mut()
                        .unwrap()
                        .remove("metadata");
                }
            }
            let plan = prepare(&input).plan_catalog(Some(&saved), catalog, None);
            assert_eq!(plan.payload, reference.payload);
            assert_eq!(plan.prior_turn_omissions, Some(u32::from(prior)));
            let parent = plan.cache_baseline.unwrap();
            assert_eq!(parent.output_turn_omissions, Some(u32::from(output)));
            assert_eq!(parent.catalog_wire_changes.is_some(), remove);
            assert_eq!(parent.catalog_frame_rewrites.is_some(), remove);
            if remove {
                let wire = parent.catalog_wire_changes.unwrap();
                assert!(!wire.tools && wire.tool_choice && wire.parallel_tool_calls);
                let rewritten = parent.catalog_frame_rewrites.unwrap();
                assert!(rewritten.tools && rewritten.tool_choice && !rewritten.parallel_tool_calls);
            }
            let quiet = planner::parse_observed(&serde_json::to_vec(&input).unwrap(), false)
                .unwrap()
                .plan_catalog(Some(&saved), catalog, None);
            assert_eq!(quiet.payload, reference.payload);
            assert!(quiet.cache_baseline.is_none() && quiet.prior_turn_omissions.is_none());
        }
    }
}

#[test]
fn unchanged_catalog_consumes_only_witnessed_turns_and_never_recovers_client_traces() {
    let call = |n| {
        traced(&json!({"type":"function_call","id":format!("fc_{n}"),
            "call_id":format!("c_{n}"),"name":"read","arguments":"{}"}))
    };
    let result =
        |n| json!({"type":"function_call_output","call_id":format!("c_{n}"),"output":"ok"});
    let mut items = vec![call(0), result(0)];
    let mut current = catalog_plan(&items, None, true);
    for n in 1..=4 {
        let output = call(n);
        let saved = approved(current, &format!("r{n}"), &output);
        items.extend([output, result(n)]);
        current = catalog_plan(&items, Some(&saved), true);
    }
    let checkpoint = approved(current, "last", &reply());
    items.extend([reply(), json!({"role":"user","content":"more"})]);
    for i in [4, 6, 8] {
        items[i].as_object_mut().unwrap().remove("metadata");
    }
    let delta = catalog_plan(&items, Some(&checkpoint), true);
    assert_eq!(delta.prior_turn_omissions, Some(3));
    assert_eq!(
        delta.output_reconciled,
        Some(SocketOutputReconciliation::OmittedDuplicateTurnMetadata)
    );
    let wire: Value = serde_json::from_str(&delta.payload).unwrap();
    assert_eq!(wire["input"], json!([items.last().unwrap()]));
    assert_eq!(wire["previous_response_id"], "last");
    let mut forged = items.clone();
    forged[0].as_object_mut().unwrap().remove("metadata");
    let blocked = catalog_plan(&forged, Some(&checkpoint), true);
    assert_eq!(
        blocked.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    assert_eq!(blocked.prior_turn_omissions, Some(3));
    let blocker = blocked
        .input_comparison
        .unwrap()
        .public_input
        .unwrap()
        .first_unverified_difference
        .unwrap();
    assert_eq!(blocker.previous_index, 2);
    let next = approved(delta, "next", &reply());
    items[2].as_object_mut().unwrap().remove("metadata");
    items.extend([reply(), json!({"role":"user","content":"again"})]);
    let remaining = catalog_plan(&items, Some(&next), true);
    assert_eq!(remaining.prior_turn_omissions, Some(1));
    assert!(remaining.full_request_reason.is_none());
    items[4] = call(2);
    assert_eq!(
        catalog_plan(&items, Some(&next), true).full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
}

#[test]
fn prior_trace_cannot_be_seeded_by_client_or_survive_restart_or_conflicting_replay() {
    let original = traced(&json!({"type":"message","id":"msg","role":"assistant",
        "status":"completed","agent":{"agent_name":"/root"},"content":[]}));
    let next = json!({"role":"user","content":"next"});
    let mut stripped = original.clone();
    stripped.as_object_mut().unwrap().remove("metadata");
    let body = text_only(vec![stripped, next.clone()]);
    let input = [original.clone(), next.clone()];
    let fresh = approved(catalog_plan(&input, None, true), "fresh", &reply());
    assert_full(&body, &fresh, 0);

    let mut missing = original.clone();
    missing.as_object_mut().unwrap().remove(NATIVE);
    let mut conflicting = original.clone();
    conflicting[NATIVE]["turn_id"] = json!(OTHER);
    for (output, replay) in [(&missing, &original), (&original, &conflicting)] {
        let initial = approved(catalog_plan(&[], None, true), "one", output);
        let second = catalog_plan(&[replay.clone(), next.clone()], Some(&initial), true);
        assert!(second.full_request_reason.is_none());
        assert_full(&body, &approved(second, "two", &reply()), 0);
    }

    let initial = approved(catalog_plan(&[], None, true), "one", &original);
    let second = catalog_plan(&input, Some(&initial), true);
    let saved = approved(second, "two", &reply());
    assert_eq!(plan(&body, Some(&saved)).prior_turn_omissions, Some(1));
    for field in ["agent", "status"] {
        let mut edited = body.clone();
        edited["input"][0].as_object_mut().unwrap().remove(field);
        assert_full(&edited, &saved, 0);
    }
    let mut changed = vec![original, next.clone(), reply(), next];
    let mut edited = changed.clone();
    changed[0] = conflicting;
    edited[1]["content"] = json!("different");
    for (mut items, full) in [(changed, false), (edited, true)] {
        let third = catalog_plan(&items, Some(&saved), true);
        assert_eq!(third.full_request_reason.is_some(), full);
        let checkpoint = approved(third, "three", &reply());
        items[0] = body["input"][0].clone();
        assert_full(&text_only(items), &checkpoint, 0);
    }
}
