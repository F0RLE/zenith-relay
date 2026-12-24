use super::order::normalize;
use super::{MAX_STRING_LENGTH, ModelMetadataError, ReasoningMethod};
use serde_json::Value;
use std::collections::BTreeMap;

mod matching;
mod parse;

use matching::RecordIndex;
pub(super) use parse::{parse_model_reasoning, parse_reasoning_object};

fn select_reasoning_evidence<'a>(
    direct: Option<(&'static str, &'a ReasoningRecord)>,
    primary_record: Option<&'a ReasoningRecord>,
    openrouter_record: Option<&'a ReasoningRecord>,
    litellm_record: Option<&'a ReasoningRecord>,
    models_dev_record: Option<&'a ReasoningRecord>,
    v2_record: Option<&'a ReasoningRecord>,
) -> Option<(&'a ReasoningRecord, &'static str)> {
    let records = [
        (
            direct.map_or("", |(source, _)| source),
            direct.map(|(_, record)| record),
        ),
        ("models_dev", primary_record),
        ("openrouter", openrouter_record),
        ("models_dev_v2", v2_record),
        ("litellm", litellm_record),
        ("models_dev_details", models_dev_record),
    ];

    // A few positive feature flags are not an exhaustive effort enum. Keep
    // source priority within each evidence class, never across provider scopes.
    records
        .into_iter()
        .find_map(|(source, record)| {
            record
                .filter(|record| record.supported != Some(false) && record.levels_explicit)
                .map(|reasoning_record| (reasoning_record, source))
        })
        .or_else(|| {
            records.into_iter().find_map(|(source, record)| {
                record
                    .filter(|record| record.supported != Some(false) && !record.levels.is_empty())
                    .map(|record| (record, source))
            })
        })
        .or_else(|| {
            records.into_iter().find_map(|(source, record)| {
                record
                    .filter(|reasoning_record| reasoning_record.supported == Some(true))
                    .map(|reasoning_record| (reasoning_record, source))
            })
        })
}

fn first_reasoning_budget(
    budget_index: usize,
    records: [Option<&ReasoningRecord>; 4],
) -> Option<(u64, &'static str, &str)> {
    records
        .into_iter()
        .zip([
            "openrouter",
            "models_dev_v2",
            "litellm",
            "models_dev_details",
        ])
        .find_map(|(record, source)| {
            Some((
                record?.budget[budget_index]?,
                source,
                record?.source_model_id.as_str(),
            ))
        })
}

#[derive(Clone, Debug, Default)]
pub(super) struct ReasoningRecord {
    pub(super) source_model_id: String,
    pub(super) supported: Option<bool>,
    pub(super) method: Option<ReasoningMethod>,
    pub(super) methods: Vec<ReasoningMethod>,
    pub(super) levels: Vec<String>,
    pub(super) levels_explicit: bool,
    pub(super) default: Option<String>,
    pub(super) budget: [Option<u64>; 3],
}

#[cfg(test)]
pub(crate) fn enrich_reasoning_metadata(
    models_dev: &Value,
    openrouter: Option<&Value>,
    litellm: Option<&Value>,
) -> Value {
    enrich_reasoning_metadata_with_models_dev_details(
        models_dev.clone(),
        None,
        openrouter.cloned(),
        litellm.cloned(),
    )
    .unwrap()
}

#[cfg(test)]
pub(super) fn enrich_reasoning_metadata_with_models_dev_details(
    models_dev: Value,
    models_dev_details: Option<Value>,
    openrouter: Option<Value>,
    litellm: Option<Value>,
) -> Result<Value, ModelMetadataError> {
    merge_catalog(
        models_dev,
        models_dev_details,
        openrouter,
        litellm,
        None,
        Default::default(),
    )
}

pub(super) fn merge_catalog(
    models_dev: Value,
    models_dev_details: Option<Value>,
    openrouter: Option<Value>,
    litellm: Option<Value>,
    v2: Option<Value>,
    direct: super::direct::Records,
) -> Result<Value, ModelMetadataError> {
    // Extract compact reasoning evidence before consuming source records. It
    // must reflect each original source, not fields filled by the merge.
    let primary: BTreeMap<String, ReasoningRecord> = super::parsing::metadata_records(&models_dev)
        .into_iter()
        .flat_map(|(_, records)| records)
        .map(|(id, model_record)| {
            let mut record = parse::parse_model_reasoning(model_record);
            record.source_model_id = id.to_owned();
            (normalize(id), record)
        })
        .collect();
    let router: BTreeMap<String, ReasoningRecord> = openrouter
        .as_ref()
        .and_then(|openrouter_catalog| openrouter_catalog.get("data"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|model_record| {
            let model_id = model_record.get("id")?.as_str()?;
            // Suffixes identify distinct catalog variants; never silently copy
            // their constraints onto the base model or collapse conflicting rows.
            let scoped_id = super::reference::provider_scoped_id("openrouter", model_id);
            let mut record = parse::openrouter_record(model_record);
            record.source_model_id = scoped_id.clone();
            Some((normalize(&scoped_id), record))
        })
        .collect();
    let lite: BTreeMap<String, ReasoningRecord> = litellm
        .as_ref()
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, model_record)| {
            id.as_str() != "sample_spec"
                && id.len() <= MAX_STRING_LENGTH
                && !id.trim().is_empty()
                && model_record.is_object()
        })
        .filter_map(|(id, model_record)| {
            let provider = model_record
                .get("litellm_provider")
                .and_then(Value::as_str)
                .or_else(|| id.split_once('/').map(|(provider, _)| provider))?;
            let scoped_id = super::reference::provider_scoped_id(provider, id);
            let mut record = parse::litellm_record(model_record);
            record.source_model_id = scoped_id.clone();
            Some((normalize(&scoped_id), record))
        })
        .collect();
    let detail_records = models_dev_details
        .as_ref()
        .map(parse::models_dev_details_records);
    let v2_records = v2.as_ref().map(parse::models_dev_details_records);
    let direct_records: BTreeMap<_, _> = direct
        .iter()
        .map(|(id, (priority, model))| {
            let mut record = parse::parse_model_reasoning(model);
            record.source_model_id = id.clone();
            (id.clone(), (super::provenance::source(*priority), record))
        })
        .collect();
    let mut models = super::reference::merge_sources(
        models_dev,
        models_dev_details,
        openrouter,
        litellm,
        v2,
        direct,
    )?;
    let router = RecordIndex::new(&router);
    let lite = RecordIndex::new(&lite);
    let models_dev_details = detail_records.as_ref().map(RecordIndex::new);
    for (id, model_metadata) in &mut models {
        let Some(model_object) = model_metadata.as_object_mut() else {
            continue;
        };
        let primary_record = primary.get(id);
        let host = direct_records
            .get(id)
            .map(|(source, record)| (*source, record));
        let host_support = host.and_then(|(_, record)| record.supported);
        // An opt-in provider's controls never apply to an unqualified leaf.
        let v2_record = v2_records.as_ref().and_then(|records| records.get(id));
        if model_object.get("reasoning").and_then(Value::as_bool) == Some(false)
            || primary_record.is_some_and(|record| record.supported == Some(false))
            || (host_support.is_none()
                && v2_record.is_some_and(|record| record.supported == Some(false)))
        {
            if host_support.is_none()
                && let Some(record) = v2_record.filter(|record| record.supported == Some(false))
            {
                super::provenance::set_scoped_field(
                    model_object,
                    "reasoning",
                    Value::Bool(false),
                    "models_dev_v2",
                    &record.source_model_id,
                );
            }
            continue;
        }
        let mut router_record = router.get(id);
        let mut lite_record = lite.get(id);
        let mut details_record = models_dev_details
            .as_ref()
            .and_then(|records| records.get(id));
        // A decimal spelling is a last-resort hint, not authority over any
        // explicit controls from the actual ID.
        if [
            primary_record,
            router_record,
            lite_record,
            details_record,
            v2_record,
            host.map(|(_, r)| r),
        ]
        .into_iter()
        .flatten()
        .any(|r| {
            r.source_model_id.eq_ignore_ascii_case(id)
                && (r.method.is_some()
                    || !r.levels.is_empty()
                    || r.budget.iter().any(Option::is_some))
        }) {
            for slot in [&mut router_record, &mut lite_record, &mut details_record] {
                *slot = slot.filter(|r| r.source_model_id.eq_ignore_ascii_case(id));
            }
        }
        if let Some((reasoning_record, source)) = select_reasoning_evidence(
            host,
            primary_record,
            router_record,
            lite_record,
            details_record,
            v2_record,
        ) {
            let reasoning_source = if source == "models_dev_details" {
                "models_dev"
            } else {
                source
            };
            super::provenance::set_scoped_field(
                model_object,
                "reasoning",
                Value::Bool(true),
                source,
                &reasoning_record.source_model_id,
            );
            model_object.insert(
                "reasoning_source".into(),
                Value::String(reasoning_source.into()),
            );
            if !reasoning_record.levels.is_empty() {
                super::provenance::set_scoped_field(
                    model_object,
                    "reasoning_effort_levels",
                    serde_json::json!(reasoning_record.levels),
                    source,
                    &reasoning_record.source_model_id,
                );
            }
            if let Some(method) = &reasoning_record.method {
                super::provenance::set_scoped_field(
                    model_object,
                    "reasoning_method",
                    serde_json::json!(method),
                    source,
                    &reasoning_record.source_model_id,
                );
            }
            // Only publish defaults contained in the confirmed enum.
            super::provenance::remove_field(model_object, "default_reasoning_effort");
            if let Some(default) = reasoning_record
                .default
                .as_ref()
                .filter(|effort_level| reasoning_record.levels.contains(effort_level))
            {
                super::provenance::set_scoped_field(
                    model_object,
                    "default_reasoning_effort",
                    Value::String(default.clone()),
                    source,
                    &reasoning_record.source_model_id,
                );
            }
        }
        if router_record.is_some()
            || lite_record.is_some()
            || details_record.is_some()
            || v2_record.is_some()
        {
            for (index, key) in [
                "reasoning_budget_min_tokens",
                "reasoning_budget_max_tokens",
                "reasoning_budget_default_tokens",
            ]
            .into_iter()
            .enumerate()
            {
                if let Some((budget, source, source_model_id)) = first_reasoning_budget(
                    index,
                    [router_record, v2_record, lite_record, details_record],
                ) {
                    super::provenance::set_scoped_field(
                        model_object,
                        key,
                        budget.into(),
                        source,
                        source_model_id,
                    );
                }
            }
        }
    }
    // Move the merged records into the JSON object; serializing the map here
    // would allocate a second complete tree while the first is still alive.
    Ok(Value::Object(models.into_iter().collect()))
}
