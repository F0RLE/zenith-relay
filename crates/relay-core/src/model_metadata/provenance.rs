//! Per-field evidence is built with the normalized merge, not raw export.
use super::{MetadataFieldConflict, MetadataFieldProvenance};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

mod fields;
mod fingerprint;

pub use fields::FieldProvenance;
pub(super) use fingerprint::ExpandedPayload;
pub(super) const MARKER: &str = "_relay_field_provenance";
pub(super) type SourceRevisions<'a> = BTreeMap<&'a str, Option<Arc<str>>>;

#[derive(Clone, Copy)]
pub(super) enum OriginFormat {
    Expanded,
    Merged,
}

// The merge owns this marker. Null slots refer to its shared, scoped origin;
// only differences need an individual origin object.
fn slots(marker: &Value) -> Option<(Option<&Value>, &Map<String, Value>)> {
    match marker {
        Value::Object(fields) => Some((None, fields)),
        Value::Array(marker) => match marker.as_slice() {
            [shared, Value::Object(fields)] => Some((Some(shared), fields)),
            _ => None,
        },
        _ => None,
    }
}

fn slots_mut(marker: &mut Value) -> Option<(Option<&Value>, &mut Map<String, Value>)> {
    match marker {
        Value::Object(fields) => Some((None, fields)),
        Value::Array(marker) => match marker.as_mut_slice() {
            [shared, Value::Object(fields)] => Some((Some(shared), fields)),
            _ => None,
        },
        _ => None,
    }
}

fn resolve_slot<'a>(shared: Option<&'a Value>, slot: &'a Value) -> &'a Value {
    if slot.is_null() {
        shared.unwrap_or(slot)
    } else {
        slot
    }
}

fn origin_source(origin: &Value) -> &Value {
    if origin.is_string() {
        origin
    } else {
        &origin["source"]
    }
}

fn expand_origin(origin: &mut Value) {
    if origin.is_string() {
        *origin = json!({"source": origin, "revision": null, "conflicts": []});
    }
}

pub(super) fn source(priority: u64) -> &'static str {
    match priority {
        1 => "openrouter",
        2 => "litellm",
        3 => "models_dev_details",
        _ => "models_dev",
    }
}

// Reuse only fixed, known labels. Future/unknown sources stay owned; never
// intern arbitrary external strings or tie a snapshot to its input JSON.
fn retained_source(source: Cow<'_, str>) -> Cow<'static, str> {
    Cow::Borrowed(match source.as_ref() {
        "models_dev" => "models_dev",
        "models_dev_details" => "models_dev_details",
        "openrouter" => "openrouter",
        "litellm" => "litellm",
        "relay_protocol_policy" => "relay_protocol_policy",
        _ => return Cow::Owned(source.into_owned()),
    })
}

pub(super) fn deserialize_source<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Cow<'static, str>, D::Error> {
    Cow::<str>::deserialize(deserializer).map(retained_source)
}

fn is_present_leaf(value: &Value) -> bool {
    !value.is_object()
        && !value.is_null()
        && value.as_str() != Some("")
        && !value.as_array().is_some_and(Vec::is_empty)
}

// The fixed normalized paths contain only object keys, no JSON-pointer escapes
// or array indices. Avoid allocating decoded pointer segments for every lookup.
fn normalized_value<'a>(record: &'a Value, path: &str) -> Option<&'a Value> {
    path.strip_prefix('/')?
        .split('/')
        .try_fold(record, |value, key| value.as_object()?.get(key))
}

fn tracked_origins(record: &Value, origin: &Value) -> Map<String, Value> {
    // Only normalized fields can expose provenance. Do not build paths and
    // origin objects for pricing, descriptions or other unused source leaves.
    let mut origins = serde_json::Map::new();
    for (_, paths) in normalized_fields() {
        for &path in paths {
            if !origins.contains_key(path)
                && normalized_value(record, path).is_some_and(is_present_leaf)
            {
                origins.insert(path.into(), origin.clone());
            }
        }
    }
    origins
}

#[cfg(test)]
fn initialize(record: &mut Value, priority: u64) {
    record[MARKER] = Value::Object(tracked_origins(
        record,
        &Value::String(source(priority).into()),
    ));
}

pub(super) fn initialize_for_model(record: &mut Value, priority: u64, model_id: &str) {
    let mut origin = Value::String(source(priority).into());
    attach_scope(&mut origin, model_id, priority != 0);
    record[MARKER] = Value::Array(vec![
        origin,
        Value::Object(tracked_origins(record, &Value::Null)),
    ]);
}

fn attach_scope(origin: &mut Value, model_id: &str, hosted: bool) {
    expand_origin(origin);
    origin["sourceModelId"] = json!(model_id);
    if hosted && let Some((provider, _)) = model_id.split_once('/') {
        origin["provider"] = json!(provider);
    }
}

fn conflict_from(origin: &Value, value: Value) -> Value {
    let mut conflict =
        json!({"source":origin_source(origin), "revision":origin.get("revision"), "value":value});
    for key in ["provider", "sourceModelId"] {
        if let Some(value) = origin.get(key) {
            conflict[key] = value.clone();
        }
    }
    conflict
}

/// Preserve the winner (including explicit false) and record disagreements.
/// The caller fills only missing values after this function.
pub(super) fn merge(target: &mut Value, fallback: &Value) {
    let Some((shared, fields)) = fallback.get(MARKER).and_then(slots) else {
        return;
    };
    for (field, slot) in fields {
        let Some(incoming) = fallback
            .pointer(field)
            .filter(|value| is_present_leaf(value))
        else {
            continue;
        };
        let existing = target.pointer(field);
        let missing = existing.is_none_or(|value| {
            value.is_null()
                || value.as_str() == Some("")
                || (value.as_array().is_some_and(Vec::is_empty)
                    && !matches!(
                        field.as_str(),
                        "/service_tiers" | "/supported_service_tiers"
                    ))
        });
        if !missing && existing == Some(incoming) {
            continue;
        }
        let origin = resolve_slot(shared, slot);
        let (target_shared, target_fields) =
            slots_mut(&mut target[MARKER]).expect("initialized origins");
        if missing {
            // This slot belongs to the fallback's scope, not the target's.
            target_fields.insert(field.clone(), origin.clone());
            continue;
        }
        let winner = target_fields.entry(field).or_insert_with(|| origin.clone());
        if winner.is_null() {
            *winner = target_shared.unwrap_or(origin).clone();
        }
        expand_origin(winner);
        let conflict = conflict_from(origin, incoming.clone());
        if let Some(conflicts) = winner.get_mut("conflicts").and_then(Value::as_array_mut)
            && !conflicts.contains(&conflict)
            && conflicts.len() < 4
        {
            conflicts.push(conflict);
        }
    }
}

/// Reasoning enrichment has its own evidence order. Record that decision at
/// the field being changed, preserving the previous winner as a disagreement.
fn set_field(
    record: &mut Map<String, Value>,
    field: &str,
    value: Value,
    source: &str,
    model_id: Option<&str>,
) {
    let path = format!("/{field}");
    let old_origin = record
        .get(MARKER)
        .and_then(slots)
        .and_then(|(shared, fields)| Some(resolve_slot(shared, fields.get(&path)?)));
    let mut conflicts = old_origin
        .and_then(|origin| origin.get("conflicts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    conflicts.retain(|conflict| conflict["source"] != source || conflict["value"] != value);
    if let (Some(previous), Some(origin)) = (record.get(field), old_origin)
        && previous != &value
    {
        let conflict = conflict_from(origin, previous.clone());
        if !conflicts.contains(&conflict) {
            conflicts.insert(0, conflict);
        }
    }
    conflicts.truncate(4);
    let (shared, fields) =
        slots_mut(record.entry(MARKER).or_insert_with(|| json!({}))).expect("initialized origins");
    let shares_scope = shared.is_some_and(|origin| {
        model_id.is_some()
            && origin["source"].as_str() == Some(source)
            && origin["sourceModelId"].as_str() == model_id
    });
    let origin = if conflicts.is_empty() && shares_scope {
        Value::Null
    } else {
        let mut origin = if conflicts.is_empty() {
            Value::String(source.to_owned())
        } else {
            json!({"source": source, "revision": null, "conflicts": conflicts})
        };
        if let Some(model_id) = model_id {
            attach_scope(&mut origin, model_id, source != "models_dev");
        }
        origin
    };
    fields.insert(path, origin);
    record.insert(field.into(), value);
}

pub(super) fn set_scoped_field(
    record: &mut Map<String, Value>,
    field: &str,
    value: Value,
    source: &str,
    model_id: &str,
) {
    set_field(record, field, value, source, Some(model_id));
}

pub(super) fn remove_field(record: &mut Map<String, Value>, field: &str) {
    record.remove(field);
    if let Some((_, fields)) = record.get_mut(MARKER).and_then(slots_mut) {
        fields.remove(&format!("/{field}"));
    }
}

/// Keep construction and normalization on the same field/path contract.
fn normalized_fields() -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    [
        ("name", &["/name"][..]),
        ("family", &["/family", "/model_family"]),
        (
            "canonicalModelId",
            &["/canonical_model_id", "/canonicalModelId"],
        ),
        ("aliases", &["/aliases"]),
        (
            "protocolPreferences",
            &["/protocol_preferences", "/protocolPreferences"],
        ),
        ("releaseDate", &["/release_date"]),
        ("lastUpdated", &["/last_updated"]),
        ("status", &["/status"]),
        ("knowledge", &["/knowledge", "/knowledge_cutoff"]),
        (
            "capabilities.reasoning",
            &["/reasoning", "/supported_parameters"],
        ),
        (
            "capabilities.reasoningMethod",
            &[
                "/reasoning_method",
                "/reasoning_options",
                "/supported_parameters",
            ],
        ),
        (
            "capabilities.reasoningEffortLevels",
            &["/reasoning_effort_levels", "/reasoningEffortLevels"],
        ),
        (
            "capabilities.defaultReasoningEffort",
            &["/default_reasoning_effort", "/defaultReasoningEffort"],
        ),
        (
            "capabilities.reasoningBudgetMinTokens",
            &["/reasoning_budget_min_tokens"],
        ),
        (
            "capabilities.reasoningBudgetMaxTokens",
            &["/reasoning_budget_max_tokens"],
        ),
        (
            "capabilities.reasoningBudgetDefaultTokens",
            &["/reasoning_budget_default_tokens"],
        ),
        (
            "capabilities.toolCall",
            &["/tool_call", "/supported_parameters"],
        ),
        (
            "capabilities.structuredOutput",
            &["/structured_output", "/supported_parameters"],
        ),
        ("capabilities.attachment", &["/attachment"]),
        ("capabilities.openWeights", &["/open_weights"]),
        (
            "capabilities.temperature",
            &["/temperature", "/supported_parameters"],
        ),
        ("capabilities.promptCaching", &["/prompt_caching"]),
        (
            "capabilities.parallelToolCall",
            &["/parallel_tool_call", "/supported_parameters"],
        ),
        (
            "capabilities.toolChoice",
            &["/tool_choice", "/supported_parameters"],
        ),
        ("capabilities.streaming", &["/streaming"]),
        ("capabilities.interleavedSystem", &["/interleaved_system"]),
        (
            "capabilities.serviceTiers",
            &["/service_tiers", "/supported_service_tiers"],
        ),
        (
            "capabilities.inputModalities",
            &["/modalities/input", "/architecture/input_modalities"],
        ),
        (
            "capabilities.outputModalities",
            &["/modalities/output", "/architecture/output_modalities"],
        ),
        (
            "capabilities.contextLimit",
            &["/limit/context", "/context_length"],
        ),
        ("capabilities.inputLimit", &["/limit/input"]),
        (
            "capabilities.outputLimit",
            &["/limit/output", "/top_provider/max_completion_tokens"],
        ),
    ]
    .into_iter()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BorrowedOrigin<'a> {
    source: &'a str,
    revision: Option<Arc<str>>,
    #[serde(default)]
    provider: Option<&'a str>,
    #[serde(default)]
    source_model_id: Option<&'a str>,
    #[serde(default)]
    conflicts: Vec<MetadataFieldConflict>,
}

fn share_scope<'a>(
    recent: &mut Option<(&'a str, Arc<str>)>,
    value: Option<&'a str>,
) -> Option<Arc<str>> {
    let value = value?;
    if let Some((previous, shared)) = recent
        && *previous == value
    {
        return Some(shared.clone());
    }
    let shared = Arc::from(value);
    *recent = Some((value, Arc::clone(&shared)));
    Some(shared)
}

fn bind_revisions(origin: &mut MetadataFieldProvenance, revisions: &SourceRevisions<'_>) {
    if let Some(revision) = revisions.get(origin.source.as_ref()) {
        origin.revision = revision.clone();
    }
    for conflict in &mut origin.conflicts {
        if let Some(revision) = revisions.get(conflict.source.as_ref()) {
            conflict.revision = revision.clone();
        }
    }
}

pub(super) fn normalized(
    record: &Value,
    revisions: &SourceRevisions<'_>,
    format: OriginFormat,
) -> FieldProvenance {
    let mut provenance = FieldProvenance::default();
    let origins = record.get(MARKER);
    let decoded = origins.and_then(|marker| match format {
        OriginFormat::Expanded => marker.as_object().map(|fields| (None, fields)),
        OriginFormat::Merged => slots(marker),
    });
    // Most fields refer to the same scoped model. Share its strings without
    // retaining the JSON tree or pooling arbitrary strings across snapshots.
    let mut provider = None;
    let mut source_model_id = None;
    for (field, paths) in normalized_fields() {
        if let Some(mut origin) = paths.iter().find_map(|path| {
            // Direct public payloads and legacy caches lack merge markers.
            // Read their present fields without cloning/annotating the record.
            if origins.is_none() {
                return normalized_value(record, path)
                    .filter(|value| is_present_leaf(value))
                    .map(|_| MetadataFieldProvenance {
                        source: source(super::reference::identity_priority(record)).into(),
                        revision: None,
                        conflicts: Vec::new(),
                        ..Default::default()
                    });
            }
            let (shared, fields) = decoded?;
            let raw = resolve_slot(shared, fields.get(*path)?);
            if let Some(source) = raw.as_str() {
                Some(MetadataFieldProvenance {
                    source: retained_source(source.into()),
                    revision: None,
                    conflicts: Vec::new(),
                    ..Default::default()
                })
            } else {
                let raw = BorrowedOrigin::deserialize(raw).ok()?;
                Some(MetadataFieldProvenance {
                    source: retained_source(raw.source.into()),
                    revision: raw.revision,
                    provider: share_scope(&mut provider, raw.provider),
                    source_model_id: share_scope(&mut source_model_id, raw.source_model_id),
                    conflicts: raw.conflicts,
                })
            }
        }) {
            bind_revisions(&mut origin, revisions);
            provenance.insert(field, origin);
        }
    }
    provenance
}

#[cfg(test)]
mod tests {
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
}
