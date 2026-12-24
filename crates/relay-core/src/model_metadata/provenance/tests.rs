use super::*;

fn normalized(record: &Value) -> FieldProvenance {
    super::normalized(record, &SourceRevisions::new(), OriginFormat::Merged)
}

#[test]
fn scoped_fields_share_strings_without_losing_distinct_winners() {
    let mut record = json!({"name":"Synthetic","family":"synthetic","reasoning":true});
    initialize_for_model(&mut record, 3, "vendor/model");
    let (shared, fields) = slots_mut(&mut record[MARKER]).unwrap();
    assert!(fields.values().all(Value::is_null));
    let mut alternate = shared.unwrap().clone();
    alternate["sourceModelId"] = json!("vendor/alternate");
    fields.insert("/reasoning".into(), alternate);

    let fields = normalized(&record);
    drop(record);
    let name = &fields["name"];
    let family = &fields["family"];
    assert!(Arc::ptr_eq(name, family));
    assert!(Arc::ptr_eq(
        name.provider.as_ref().unwrap(),
        family.provider.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        name.source_model_id.as_ref().unwrap(),
        family.source_model_id.as_ref().unwrap()
    ));
    assert_eq!(name.source_model_id.as_deref(), Some("vendor/model"));
    assert_eq!(
        fields["capabilities.reasoning"].source_model_id.as_deref(),
        Some("vendor/alternate")
    );
}

#[test]
fn revision_binding_preserves_scoped_disagreements() {
    let mut record = json!({"reasoning":true,"tool_call":true,"attachment":true});
    initialize_for_model(&mut record, 3, "vendor/model");
    let mut fallback = json!({"reasoning":false});
    initialize_for_model(&mut fallback, 2, "other/model");
    merge(&mut record, &fallback);
    let revisions = SourceRevisions::from([
        ("models_dev_details", Some("winner-revision".into())),
        ("litellm", Some("conflict-revision".into())),
    ]);
    let fields = super::normalized(&record, &revisions, OriginFormat::Merged);
    let winner = &fields["capabilities.reasoning"];
    let tool_call = &fields["capabilities.toolCall"];
    let attachment = &fields["capabilities.attachment"];
    assert!(Arc::ptr_eq(tool_call, attachment));
    assert!(tool_call.conflicts.is_empty());
    assert!(Arc::ptr_eq(
        tool_call.revision.as_ref().unwrap(),
        winner.revision.as_ref().unwrap()
    ));
    assert_eq!(winner.revision.as_deref(), Some("winner-revision"));
    assert_eq!(winner.source_model_id.as_deref(), Some("vendor/model"));
    assert_eq!(winner.conflicts.len(), 1);
    let conflict = &winner.conflicts[0];
    assert_eq!(conflict.revision.as_deref(), Some("conflict-revision"));
    assert_eq!(conflict.source_model_id.as_deref(), Some("other/model"));
    assert_eq!(conflict.value, json!(false));
}

#[test]
fn shared_slots_preserve_the_expanded_bytes_after_merge_and_enrichment() {
    fn initialize_expanded(record: &mut Value, priority: u64, id: &str) {
        let mut origin = Value::String(source(priority).into());
        attach_scope(&mut origin, id, priority != 0);
        record[MARKER] = Value::Object(tracked_origins(record, &origin));
    }
    fn prepare(initialize: fn(&mut Value, u64, &str)) -> Value {
        let mut record = json!({
            "name":"Primary", "reasoning":true, "default_reasoning_effort":"low",
            "extra": {"_relay_field_provenance": ["external", {"/name":null}]},
            "family":"synthetic"
        });
        let mut fallback = json!({"name":"Fallback","limit":{"context":2048}});
        initialize(&mut record, 0, "vendor/model");
        initialize(&mut fallback, 3, "host/model");
        merge(&mut record, &fallback);
        record["limit"] = fallback["limit"].take();
        let object = record.as_object_mut().unwrap();
        set_scoped_field(
            object,
            "reasoning",
            json!(false),
            "openrouter",
            "openrouter/model",
        );
        remove_field(object, "default_reasoning_effort");
        set_scoped_field(
            object,
            "reasoning_budget_max_tokens",
            json!(64),
            "models_dev",
            "vendor/model",
        );
        json!({"vendor/model":record})
    }

    let compact = prepare(initialize_for_model);
    let expanded = prepare(initialize_expanded);
    let compact_record = &compact["vendor/model"];
    let (_, fields) = slots(&compact_record[MARKER]).unwrap();
    assert!(fields["/family"].is_null());
    assert!(fields["/reasoning_budget_max_tokens"].is_null());
    assert_eq!(
        serde_json::to_vec(&ExpandedPayload(&compact)).unwrap(),
        serde_json::to_vec(&expanded).unwrap()
    );
    let expanded_record = &expanded["vendor/model"];
    let revisions = SourceRevisions::new();
    assert_eq!(
        normalized(compact_record),
        super::normalized(expanded_record, &revisions, OriginFormat::Expanded)
    );
    assert!(super::normalized(compact_record, &revisions, OriginFormat::Expanded).is_empty());
}

#[test]
fn normalized_fields_and_known_sources_reuse_static_labels() {
    for (_, paths) in normalized_fields() {
        let mut record = record_at(paths[0], json!("primary"));
        initialize(&mut record, 0);
        let mut fallback = record_at(paths[0], json!("fallback"));
        initialize(&mut fallback, 2);
        merge(&mut record, &fallback);
        let fields = normalized(&record);
        assert!(!fields.is_empty());
        for (field, origin) in fields.iter() {
            assert!(normalized_fields().any(|(name, _)| std::ptr::eq(name, field)));
            assert!(matches!(origin.source, Cow::Borrowed("models_dev")));
            assert_eq!(origin.conflicts.len(), 1);
            assert!(matches!(
                origin.conflicts[0].source,
                Cow::Borrowed("litellm")
            ));
        }
    }
}

#[test]
fn source_sharing_preserves_json_and_unknown_fields() {
    let value = json!({
        "futureField": {
            "source": "future-source",
            "revision": "future-revision",
            "conflicts": [{"source":"openrouter","revision":null,"value":false}]
        },
        "name": {"source":"models_dev","revision":null}
    });
    let fields: FieldProvenance = serde_json::from_value(value.clone()).unwrap();
    assert!(matches!(fields["futureField"].source, Cow::Owned(_)));
    assert!(matches!(fields["name"].source, Cow::Borrowed("models_dev")));
    assert!(matches!(
        fields["futureField"].conflicts[0].source,
        Cow::Borrowed("openrouter")
    ));
    assert_eq!(serde_json::to_value(&fields).unwrap(), value);

    let mut record = json!({"name":"Synthetic"});
    record[MARKER] = json!({"/name":"future-source"});
    let compact = normalized(&record);
    expand_origin(&mut record[MARKER]["/name"]);
    let expanded = normalized(&record);
    drop(record);
    assert_eq!(compact, expanded);
    assert_eq!(compact["name"].source, "future-source");
}

// The previous all-leaf representation is kept only as a compatibility
// oracle. Production must not walk/annotate unused source metadata.
fn initialize_all_leaves(record: &mut Value, priority: u64) {
    fn collect(
        value: &Value,
        path: String,
        origins: &mut serde_json::Map<String, Value>,
        priority: u64,
    ) {
        if let Some(object) = value.as_object() {
            for (key, value) in object {
                if !key.starts_with("_relay_") {
                    collect(value, format!("{path}/{key}"), origins, priority);
                }
            }
        } else if is_present_leaf(value) {
            origins.insert(path, source(priority).into());
        }
    }
    let mut origins = serde_json::Map::new();
    collect(record, String::new(), &mut origins, priority);
    record[MARKER] = origins.into();
}

fn record_at(path: &str, value: Value) -> Value {
    path.trim_start_matches('/')
        .rsplit('/')
        .fold(value, |value, key| {
            Value::Object([(key.to_owned(), value)].into_iter().collect())
        })
}

#[test]
fn tracked_fields_match_all_leaf_and_direct_payload_normalization() {
    for (_, paths) in normalized_fields() {
        for path in paths {
            for value in [
                Value::Null,
                json!(""),
                json!({}),
                json!([]),
                json!(false),
                json!(0),
                json!("value"),
                json!(["value"]),
            ] {
                let direct = record_at(path, value);
                assert!(
                    !path.contains('~'),
                    "normalized paths cannot contain escapes"
                );
                assert_eq!(normalized_value(&direct, path), direct.pointer(path));
                let mut legacy = direct.clone();
                initialize_all_leaves(&mut legacy, 0);
                let mut tracked = direct.clone();
                initialize(&mut tracked, 0);
                assert_eq!(normalized(&tracked), normalized(&legacy), "{path}");
                assert_eq!(normalized(&direct), normalized(&legacy), "{path}");
            }
        }
    }
}

#[test]
fn tracked_merges_preserve_false_empty_lists_priorities_and_conflicts() {
    for (_, paths) in normalized_fields() {
        for path in paths {
            for (primary, fallback) in [
                (json!(false), json!(true)),
                (json!([]), json!(["fast"])),
                (Value::Null, json!(0)),
                (json!("winner"), json!("other")),
            ] {
                let mut old_target = record_at(path, primary);
                let mut old_fallback = record_at(path, fallback);
                let mut target = old_target.clone();
                let mut fallback = old_fallback.clone();
                initialize_all_leaves(&mut old_target, 0);
                initialize_all_leaves(&mut old_fallback, 2);
                initialize(&mut target, 0);
                initialize(&mut fallback, 2);
                merge(&mut old_target, &old_fallback);
                merge(&mut target, &fallback);
                assert_eq!(normalized(&target), normalized(&old_target), "{path}");
                // Repeating an identical source must not duplicate conflicts.
                let once = normalized(&target);
                merge(&mut target, &fallback);
                assert_eq!(normalized(&target), once, "{path}");
            }
        }
    }
}

#[test]
fn unused_source_metadata_does_not_allocate_origins() {
    let mut record = json!({"name":"Synthetic","reasoning":false,"limit":{"context":1024},"description":"x".repeat(100_000)});
    record["unused"] = Value::Object(
        (0..1024)
            .map(|i| (format!("field-{i}"), json!({"detail": i})))
            .collect(),
    );
    let mut legacy = record.clone();
    initialize_all_leaves(&mut legacy, 0);
    initialize(&mut record, 0);
    assert_eq!(record[MARKER].as_object().unwrap().len(), 3);
    assert_eq!(legacy[MARKER].as_object().unwrap().len(), 1028);
    assert_eq!(normalized(&record), normalized(&legacy));
    let mut legacy_fallback = record.clone();
    legacy_fallback.as_object_mut().unwrap().remove(MARKER);
    assert_eq!(normalized(&legacy_fallback), normalized(&record));
}

#[test]
fn compact_origins_preserve_conflicts_and_legacy_normalization() {
    let mut target = json!({"reasoning":false,"tool_call":true});
    initialize(&mut target, 0);
    assert!(
        target[MARKER]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_string)
    );
    let mut fallback = json!({"reasoning":true,"attachment":true});
    initialize(&mut fallback, 2);
    merge(&mut target, &fallback);
    target["attachment"] = json!(true);
    let compact = normalized(&target);
    let reasoning = &compact["capabilities.reasoning"];
    assert_eq!(reasoning.source, "models_dev");
    assert_eq!(reasoning.conflicts.len(), 1);
    assert_eq!(reasoning.conflicts[0].source, "litellm");
    assert_eq!(reasoning.conflicts[0].value, json!(true));
    let mut legacy = target.clone();
    for origin in legacy[MARKER].as_object_mut().unwrap().values_mut() {
        expand_origin(origin);
    }
    assert_eq!(compact, normalized(&legacy));
    set_field(
        target.as_object_mut().unwrap(),
        "tool_call",
        json!(false),
        "openrouter",
        None,
    );
    let changed = normalized(&target);
    assert_eq!(
        changed["capabilities.toolCall"].conflicts[0].source,
        "models_dev"
    );
}
