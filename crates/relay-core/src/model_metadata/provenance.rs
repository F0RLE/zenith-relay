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
        4 => "models_dev_v2",
        5 => "vercel",
        6 => "cerebras",
        _ => "models_dev",
    }
}

// Reuse only fixed, known labels. Future/unknown sources stay owned; never
// intern arbitrary external strings or tie a snapshot to its input JSON.
fn retained_source(source: Cow<'_, str>) -> Cow<'static, str> {
    Cow::Borrowed(match source.as_ref() {
        "models_dev" => "models_dev",
        "models_dev_details" => "models_dev_details",
        "models_dev_v2" => "models_dev_v2",
        "openrouter" => "openrouter",
        "litellm" => "litellm",
        "vercel" => "vercel",
        "cerebras" => "cerebras",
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

fn trackable_leaf(value: &Value) -> bool {
    is_present_leaf(value)
        && value
            .as_str()
            .is_none_or(|s| s.len() <= super::MAX_STRING_LENGTH)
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
    // origin objects for pricing or other unused source leaves.
    let mut origins = serde_json::Map::new();
    for (_, paths) in normalized_fields() {
        for &path in paths {
            if !origins.contains_key(path)
                && normalized_value(record, path).is_some_and(trackable_leaf)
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

fn project(source: &str) -> &str {
    match source {
        "models_dev" | "models_dev_details" | "models_dev_v2" => "models_dev",
        other => other,
    }
}

// Three models.dev feeds are not three independent confirmations. Keep only
// distinct projects at the same scoped ID, never a version or leaf fallback.
fn corroborator<'a>(winner: &Value, other: &'a Value) -> Option<&'a str> {
    let source = origin_source(other).as_str()?;
    let id = winner.get("sourceModelId")?.as_str()?;
    (project(origin_source(winner).as_str()?) != project(source)
        && id.eq_ignore_ascii_case(other.get("sourceModelId")?.as_str()?))
    .then_some(source)
}

fn equivalent(path: &str, current: &Value, incoming: &Value) -> bool {
    if current == incoming {
        return true;
    }
    // Only compare unordered string sets, not protocol preferences, controls
    // or nested structures whose order can be meaningful.
    if !matches!(
        path,
        "/modalities/input"
            | "/modalities/output"
            | "/supported_parameters"
            | "/input_formats"
            | "/output_formats"
            | "/service_tiers"
            | "/reasoning_effort_levels"
    ) {
        return false;
    }
    let (Some(a), Some(b)) = (current.as_array(), incoming.as_array()) else {
        return false;
    };
    a.len() == b.len()
        && a.len() <= 128
        && a.iter().all(|v| v.is_string() && b.contains(v))
        && b.iter().all(|v| a.contains(v))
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
            .filter(|value| trackable_leaf(value))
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
        let origin = resolve_slot(shared, slot);
        if field == "/successor_model"
            && let Some(provider) = origin["provider"].as_str()
            && let (Some(current), Some(next)) =
                (existing.and_then(Value::as_str), incoming.as_str())
            && super::reference::provider_scoped_id(provider, current)
                == super::reference::provider_scoped_id(provider, next)
            && current != next
        {
            // Both LiteLLM spellings may occur in the same download.
            continue;
        }
        let agrees = !missing && existing.is_some_and(|value| equivalent(field, value, incoming));
        if agrees {
            let Some((shared, fields)) = target.get(MARKER).and_then(slots) else {
                continue;
            };
            if fields
                .get(field)
                .and_then(|slot| corroborator(resolve_slot(shared, slot), origin))
                .is_none()
            {
                continue;
            }
        }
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
        if agrees {
            let source = origin_source(origin);
            let sources = winner
                .as_object_mut()
                .expect("expanded origin")
                .entry("corroboratedBy")
                .or_insert_with(|| json!([]));
            if let Some(values) = sources.as_array_mut()
                && !values.contains(source)
            {
                values.push(source.clone());
            }
            continue;
        }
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
    let unchanged = record.get(field) == Some(&value);
    let mut corroborated_by = Vec::new();
    if unchanged && let Some(origin) = old_origin {
        if origin_source(origin) == source && origin["sourceModelId"].as_str() == model_id {
            return;
        }
        if let Some(id) = model_id
            && origin["sourceModelId"]
                .as_str()
                .is_some_and(|old| id.eq_ignore_ascii_case(old))
        {
            for other in std::iter::once(origin_source(origin))
                .chain(origin["corroboratedBy"].as_array().into_iter().flatten())
            {
                if other
                    .as_str()
                    .is_some_and(|other| project(other) != project(source))
                    && !corroborated_by.contains(other)
                {
                    corroborated_by.push(other.clone());
                }
            }
        }
    }
    conflicts.retain(|conflict| conflict["value"] != value);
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
    let origin = if conflicts.is_empty() && corroborated_by.is_empty() && shares_scope {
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
        if !corroborated_by.is_empty() {
            expand_origin(&mut origin);
            origin["corroboratedBy"] = corroborated_by.into();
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
        ("details.description", &["/description"]),
        ("details.license", &["/license"]),
        ("details.links", &["/links"]),
        ("details.benchmarks", &["/benchmarks"]),
        ("details.modelType", &["/model_type"]),
        ("details.deprecationDate", &["/deprecation_date"]),
        ("details.expirationDate", &["/expiration_date"]),
        ("details.successorModel", &["/successor_model"]),
        ("details.aliasTarget", &["/alias_target"]),
        ("details.recommendedApi", &["/recommended_api"]),
        ("details.apis", &["/reference_apis"]),
        ("details.supportedEndpoints", &["/supported_endpoints"]),
        ("details.supportedParameters", &["/supported_parameters"]),
        ("details.inputFormats", &["/input_formats"]),
        ("details.outputFormats", &["/output_formats"]),
        ("details.cache", &["/reference_cache"]),
        (
            "details.promptCacheMinTokens",
            &["/prompt_cache_min_tokens"],
        ),
        ("details.promptCacheKey", &["/prompt_cache_key"]),
        ("details.webSearch", &["/web_search"]),
        ("details.computerUse", &["/computer_use"]),
        ("details.toolSearch", &["/tool_search"]),
        ("details.pdfInput", &["/pdf_input"]),
        ("details.audioInput", &["/audio_input"]),
        ("details.videoInput", &["/video_input"]),
        (
            "details.nativeStructuredOutput",
            &["/native_structured_output"],
        ),
        ("details.responseFormat", &["/supported_parameters"]),
        ("details.topP", &["/top_p"]),
        ("details.topK", &["/top_k"]),
        ("details.batch", &["/batch"]),
        ("details.store", &["/store"]),
        ("details.streamUsage", &["/stream_usage"]),
        (
            "capabilities.reasoningMethods",
            &["/reasoning_options", "/reasoning_method"],
        ),
        ("capabilities.reasoningMandatory", &["/reasoning_mandatory"]),
        (
            "capabilities.reasoningModes",
            &[
                "/reference_reasoning_modes",
                "/experimental/modes/pro/provider/body/reasoning/mode",
            ],
        ),
        (
            "capabilities.reasoningDefaultEnabled",
            &["/reasoning_default_enabled"],
        ),
        ("capabilities.adaptiveThinking", &["/adaptive_thinking"]),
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
    corroborated_by: Vec<String>,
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
            if normalized_value(record, path)
                .and_then(Value::as_str)
                .is_some_and(|s| s.len() > super::MAX_STRING_LENGTH)
            {
                return None;
            }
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
                    corroborated_by: raw.corroborated_by,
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
mod tests;
