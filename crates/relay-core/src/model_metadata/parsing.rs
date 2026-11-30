use super::{
    MAX_RECORDS, MAX_STRING_LENGTH, ModelCapabilities, ModelMetadata, ModelMetadataError,
    ReasoningMethod, order,
    provenance::{ExpandedPayload, OriginFormat, SourceRevisions},
};
use crate::model_metadata::reasoning::parse_model_reasoning;
use serde_json::Value;

pub(super) fn parse_metadata(
    source_model_id: String,
    metadata_value: &Value,
    revisions: &SourceRevisions<'_>,
    origin_format: OriginFormat,
) -> Option<ModelMetadata> {
    let metadata_object = metadata_value.as_object()?;
    let string = |key: &str| {
        metadata_object
            .get(key)
            .and_then(Value::as_str)
            .filter(|field_value| {
                !field_value.trim().is_empty() && field_value.len() <= MAX_STRING_LENGTH
            })
            .map(str::to_string)
    };
    let boolean = |key: &str| metadata_object.get(key).and_then(Value::as_bool);
    let modalities = metadata_object.get("modalities").and_then(Value::as_object);
    let architecture = metadata_object
        .get("architecture")
        .and_then(Value::as_object);
    let limits = metadata_object.get("limit").and_then(Value::as_object);
    let context_limit = limits
        .and_then(|limits| limits.get("context"))
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .or_else(|| {
            metadata_object
                .get("context_length")
                .and_then(Value::as_u64)
                .filter(|value| *value > 0)
        });
    let token_limit = |field| {
        limits
            .and_then(|limits| limits.get(field))
            .and_then(Value::as_u64)
            .filter(|value| *value > 0 && context_limit.is_none_or(|context| *value <= context))
    };
    let supported_parameters = strings(metadata_object.get("supported_parameters"));
    let has_parameters = supported_parameters.clone().next().is_some();
    let supports = |name: &str| {
        supported_parameters
            .clone()
            .any(|parameter| parameter == name)
    };
    let reasoning = parse_model_reasoning(metadata_value);
    let reasoning_method = reasoning.method.clone().or_else(|| {
        if supports("reasoning_effort") {
            Some(ReasoningMethod::Effort)
        } else if supports("reasoning") {
            Some(ReasoningMethod::Unknown)
        } else {
            None
        }
    });
    // `name` is descriptive only. Keep a record when the upstream catalog
    // omits it so family, dates, and capability metadata still apply.
    let model_name = string("name");

    let direct_or_supported = |key: &str, supported: &str| {
        boolean(key).or_else(|| has_parameters.then(|| supports(supported)))
    };

    let input_modalities = string_array(
        modalities
            .and_then(|modality_object| modality_object.get("input"))
            .or_else(|| {
                architecture
                    .and_then(|architecture_object| architecture_object.get("input_modalities"))
            }),
    );
    let output_modalities = string_array(
        modalities
            .and_then(|modality_object| modality_object.get("output"))
            .or_else(|| {
                architecture
                    .and_then(|architecture_object| architecture_object.get("output_modalities"))
            }),
    );
    let provider = source_model_id
        .split_once('/')
        .map_or("", |(provider, _)| provider)
        .to_owned();
    Some(ModelMetadata {
        source_model_id,
        provider,
        canonical_model_id: string("canonical_model_id").or_else(|| string("canonicalModelId")),
        aliases: crate::normalize_model_ids(
            string_array(metadata_object.get("aliases"))
                .into_iter()
                .filter(|alias| crate::is_valid_model_token(alias))
                .collect::<Vec<_>>(),
        ),
        protocol_preferences: metadata_object
            .get("protocol_preferences")
            .or_else(|| metadata_object.get("protocolPreferences"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|value| serde_json::from_value::<crate::WireApi>(value.clone()).ok())
            .fold(Vec::new(), |mut protocols, protocol| {
                if !protocols.contains(&protocol) {
                    protocols.push(protocol);
                }
                protocols
            }),
        field_provenance: super::provenance::normalized(metadata_value, revisions, origin_format),
        family: string("family").or_else(|| string("model_family")),
        name: model_name,
        release_date: string("release_date").filter(|date| order::date_key(date).is_some()),
        last_updated: string("last_updated").filter(|date| order::date_key(date).is_some()),
        status: string("status"),
        knowledge: string("knowledge").or_else(|| string("knowledge_cutoff")),
        capabilities: ModelCapabilities {
            reasoning: boolean("reasoning")
                .or(reasoning.supported)
                .or_else(|| direct_or_supported("reasoning", "reasoning")),
            reasoning_effort_conflict: false,
            reasoning_source: string("reasoning_source"),
            reasoning_method,
            reasoning_budget_min_tokens: metadata_object
                .get("reasoning_budget_min_tokens")
                .and_then(Value::as_u64)
                .or(reasoning.budget[0]),
            reasoning_budget_max_tokens: metadata_object
                .get("reasoning_budget_max_tokens")
                .and_then(Value::as_u64)
                .or(reasoning.budget[1]),
            reasoning_budget_default_tokens: metadata_object
                .get("reasoning_budget_default_tokens")
                .and_then(Value::as_u64)
                .or(reasoning.budget[2]),
            reasoning_effort_levels: reasoning.levels,
            default_reasoning_effort: string("default_reasoning_effort")
                .or_else(|| string("defaultReasoningEffort"))
                .or(reasoning.default)
                .map(|level| crate::catalog::canonical_reasoning_level(&level)),
            tool_call: direct_or_supported("tool_call", "tools"),
            structured_output: direct_or_supported("structured_output", "structured_outputs")
                .or_else(|| has_parameters.then(|| supports("response_format"))),
            attachment: boolean("attachment"),
            open_weights: boolean("open_weights"),
            temperature: direct_or_supported("temperature", "temperature"),
            prompt_caching: boolean("prompt_caching"),
            parallel_tool_call: direct_or_supported("parallel_tool_call", "parallel_tool_calls"),
            tool_choice: direct_or_supported("tool_choice", "tool_choice"),
            streaming: boolean("streaming"),
            interleaved_system: boolean("interleaved_system"),
            service_tiers: crate::catalog::reference_service_tiers(metadata_value),
            reasoning_modes: metadata_value
                .pointer("/experimental/modes")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(_, mode)| mode.pointer("/provider/body/reasoning/mode")?.as_str())
                .filter(|mode| matches!(*mode, "standard" | "pro"))
                .map(str::to_owned)
                .collect(),
            input_modalities,
            output_modalities,
            context_limit,
            input_limit: token_limit("input"),
            output_limit: token_limit("output"),
        },
    })
}

fn strings(array_value: Option<&Value>) -> impl Iterator<Item = &str> + Clone {
    array_value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= MAX_STRING_LENGTH)
}

pub(super) fn string_array(array_value: Option<&Value>) -> Vec<String> {
    strings(array_value).map(str::to_owned).collect()
}

fn record_count(payload: &Value) -> Result<usize, ModelMetadataError> {
    let count = match (payload.get("data"), payload) {
        (Some(Value::Array(records)), _) | (None, Value::Array(records)) => records.len(),
        (None, Value::Object(records)) => records.len(),
        _ => return Err(ModelMetadataError::InvalidCatalog),
    };
    (1..=MAX_RECORDS)
        .contains(&count)
        .then_some(count)
        .ok_or(ModelMetadataError::InvalidCatalog)
}

fn valid_id(model_id: &str) -> bool {
    !model_id.trim().is_empty() && model_id.len() <= MAX_STRING_LENGTH
}

fn record_id(record: &Value) -> Option<&str> {
    record
        .as_object()?
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| valid_id(id))
}

/// Report the original count so source validation can reject any skipped row.
pub(super) fn metadata_records(
    payload: &Value,
) -> Result<(usize, impl Iterator<Item = (&str, &Value)>), ModelMetadataError> {
    let count = record_count(payload)?;
    let records = payload.get("data").unwrap_or(payload);
    let map = records
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, record)| valid_id(id) && record.is_object())
        .map(|(id, record)| (id.as_str(), record));
    let array = records
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|record| Some((record_id(record)?, record)));
    Ok((count, map.chain(array)))
}

/// Move records out of the source tree and release each as it is processed.
pub(super) fn into_metadata_records(
    mut payload: Value,
) -> Result<impl Iterator<Item = (String, Value)>, ModelMetadataError> {
    record_count(&payload)?;
    if let Some(data) = payload.get_mut("data") {
        payload = data.take();
    }
    let (map, array) = match payload {
        Value::Object(records) => (Some(records), None),
        Value::Array(records) => (None, Some(records)),
        _ => unreachable!("validated catalog shape"),
    };
    let map = map
        .into_iter()
        .flatten()
        .filter(|(id, record)| valid_id(id) && record.is_object());
    let array = array
        .into_iter()
        .flatten()
        .filter_map(|record| Some((record_id(&record)?.to_owned(), record)));
    Ok(map.chain(array))
}

pub(super) fn metadata_payload_hash(
    metadata_payload: &impl serde::Serialize,
) -> Result<String, ModelMetadataError> {
    crate::catalog_io::json_fingerprint(metadata_payload)
        .map(|(hash, _)| hash)
        .map_err(|_| ModelMetadataError::InvalidCache)
}

pub(super) fn merged_metadata_payload_hash(payload: &Value) -> Result<String, ModelMetadataError> {
    metadata_payload_hash(&ExpandedPayload(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    #[test]
    fn owned_and_borrowed_metadata_records_agree_on_legacy_rows_and_order() {
        for payload in [
            json!({"z/model": {}, "bad": null, " ": {}, "a/model": {"reasoning":false}}),
            json!([{"id":"z/model"}, {}, 1, {"id":"a/model"}]),
            json!({"data":[{"id":"z/model"},{"id":" "},{"id":"a/model"}], "other":{}}),
        ] {
            let (count, borrowed) = metadata_records(&payload).unwrap();
            assert!(count > 2);
            let borrowed = borrowed
                .map(|(id, record)| (id.to_owned(), record.clone()))
                .collect::<Vec<_>>();
            let owned = into_metadata_records(payload).unwrap().collect::<Vec<_>>();
            assert_eq!(owned, borrowed);
            assert_eq!(owned.len(), 2);
            assert_eq!(owned[0].0, "z/model");
            assert_eq!(owned[1].0, "a/model");
        }
        for invalid in [Value::Null, json!({}), json!({"data":{"id": "model"}})] {
            assert!(metadata_records(&invalid).is_err());
            assert!(into_metadata_records(invalid).is_err());
        }
    }

    #[test]
    fn streamed_catalog_hash_matches_buffered_json_bytes() {
        for value in [
            Value::Null,
            json!({}),
            json!({"unicode":"Пример ⏱", "escapes":"\"\\\n\t", "empty":[], "off":false}),
            json!({"integer":u64::MAX, "decimal":1.23456789, "nested":[null,true,{"a":1}]}),
            // Exercise several flushes and the final partial buffer.
            json!({"large":"catalog field ".repeat(10_000)}),
        ] {
            let expected = format!(
                "sha256:{}",
                hex::encode(Sha256::digest(serde_json::to_vec(&value).unwrap()))
            );
            assert_eq!(metadata_payload_hash(&value).unwrap(), expected);
        }
    }
}
