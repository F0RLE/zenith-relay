use super::order::normalize;
use super::{MAX_RECORDS, ModelMetadataError, parsing::into_metadata_records};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod litellm;

const IDENTITY_PRIORITY: &str = "_relay_identity_priority";

#[cfg(test)]
mod scope_tests;

/// A slash in an upstream ID does not make its hosting provider disappear.
pub(super) fn provider_scoped_id(provider: &str, model: &str) -> String {
    if model
        .split_once('/')
        .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(provider))
    {
        model.to_owned()
    } else {
        format!("{provider}/{model}")
    }
}

pub(super) fn identity_priority(model_record: &Value) -> u64 {
    model_record
        .get(IDENTITY_PRIORITY)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

#[cfg(test)]
pub(super) fn merge_reference_records(
    primary: Value,
    details: Option<Value>,
    openrouter: Option<Value>,
    litellm: Option<Value>,
) -> Result<BTreeMap<String, Value>, ModelMetadataError> {
    merge_sources(
        primary,
        details,
        openrouter,
        litellm,
        None,
        Default::default(),
    )
}

/// Fixed reference sources fill missing fields, never participant /models.
/// Keep primary fields (including false) and supplement partial model records.
pub(super) fn merge_sources(
    primary: Value,
    mut details: Option<Value>,
    mut openrouter: Option<Value>,
    litellm: Option<Value>,
    mut v2: Option<Value>,
    direct: super::direct::Records,
) -> Result<BTreeMap<String, Value>, ModelMetadataError> {
    // Release unused pricing fields before the other sources gain merge
    // metadata. Insert the projection last to keep the same field priority.
    let litellm = litellm::project_records(litellm);
    let mut merged_records = BTreeMap::new();
    if let Ok(records) = into_metadata_records(primary) {
        for (source_id, source_record) in records {
            insert(&mut merged_records, &source_id, source_record, 0)?;
        }
    }
    let canonical_ids: BTreeSet<_> = merged_records.keys().cloned().collect();
    // Host facts win over aggregators in this freshness partition only.
    // Their leaf priority cannot displace an existing provider identity.
    for (id, (priority, record)) in direct {
        insert(&mut merged_records, &id, record, priority)?;
    }
    // v2 wins over v1 provider details in this freshness partition. It has
    // lower leaf priority so an opt-in subscription never displaces a provider.
    for (priority, (provider_name, provider_record)) in [(4, &mut v2), (3, &mut details)]
        .into_iter()
        .flat_map(|(priority, source)| {
            source
                .as_mut()
                .and_then(Value::as_object_mut)
                .into_iter()
                .flatten()
                .map(move |row| (priority, row))
        })
    {
        for (source_id, model_record) in provider_record
            .get_mut("models")
            .and_then(Value::as_object_mut)
            .into_iter()
            .flatten()
        {
            let model_id = model_record
                .get("id")
                .and_then(Value::as_str)
                .filter(|model_id| !model_id.trim().is_empty())
                .unwrap_or(source_id);
            let qualified_id = provider_scoped_id(provider_name, model_id);
            let canonical_id = (normalize(&qualified_id) != normalize(model_id)
                && canonical_ids.contains(&normalize(model_id)))
            .then(|| model_id.to_owned());
            if !model_record.is_object() {
                continue;
            }
            let needs_alias = model_id != source_id;
            let mut projected = model_record.take();
            if let Some(canonical_id) = canonical_id {
                projected
                    .as_object_mut()
                    .expect("validated catalog record")
                    .entry("canonical_model_id")
                    .or_insert_with(|| json!(canonical_id));
            }
            if needs_alias {
                let alias = provider_scoped_id(provider_name, source_id);
                let aliases = projected
                    .as_object_mut()
                    .expect("validated catalog record")
                    .entry("aliases")
                    .or_insert_with(|| json!([]));
                if let Some(aliases) = aliases.as_array_mut()
                    && !aliases
                        .iter()
                        .any(|existing| existing.as_str() == Some(&alias))
                {
                    aliases.push(json!(alias));
                }
            }
            insert(&mut merged_records, &qualified_id, projected, priority)?;
        }
    }
    drop(v2);
    drop(details);
    for route_record in openrouter
        .as_mut()
        .and_then(|openrouter_catalog| openrouter_catalog.get_mut("data"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(route_model_id) = route_record
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            let mut projected_record = route_record.take();
            if let Some(slug) = projected_record
                .pointer("/alias_target/slug")
                .and_then(Value::as_str)
            {
                projected_record["alias_target"] = json!(slug);
            }
            for key in ["mandatory", "default_enabled"] {
                if let Some(value) = projected_record["reasoning"][key].as_bool() {
                    projected_record[format!("reasoning_{key}")] = value.into();
                }
            }
            if let Some(endpoints) = projected_record.get("endpoints").filter(|v| v.is_array()) {
                projected_record["supported_endpoints"] = json!(super::details::list(endpoints));
            }
            // Normalize the reference's field names before supplementing a
            // primary row. Otherwise an empty modalities/limit field could
            // shadow the useful fallback under architecture/context_length.
            let mut route_limits = Map::new();
            if let Some(context) = projected_record
                .get("context_length")
                .and_then(Value::as_u64)
                .filter(|context_window| *context_window > 0)
            {
                route_limits.insert("context".into(), json!(context));
            }
            if let Some(output) = projected_record
                .pointer("/top_provider/max_completion_tokens")
                .and_then(Value::as_u64)
                .filter(|output_limit| *output_limit > 0)
            {
                route_limits.insert("output".into(), json!(output));
            }
            if !route_limits.is_empty() {
                projected_record["limit"] = Value::Object(route_limits);
            }
            for (from, to) in [
                ("input_modalities", "input"),
                ("output_modalities", "output"),
            ] {
                if let Some(modalities) = projected_record
                    .get("architecture")
                    .and_then(|architecture| architecture.get(from))
                    .cloned()
                {
                    if !projected_record
                        .get("modalities")
                        .is_some_and(Value::is_object)
                    {
                        projected_record["modalities"] = json!({});
                    }
                    projected_record["modalities"][to] = modalities;
                }
            }
            let scoped_id = provider_scoped_id("openrouter", &route_model_id);
            if canonical_ids.contains(&normalize(&route_model_id)) {
                projected_record["canonical_model_id"] = json!(route_model_id);
            }
            insert(&mut merged_records, &scoped_id, projected_record, 1)?;
        }
    }
    drop(openrouter);
    for (id, mut record) in litellm {
        if let Some(Value::Array(flags)) = record
            .as_object_mut()
            .expect("projected LiteLLM row")
            .remove("reasoning_effort_flags")
        {
            let covered = merged_records
                .get(&normalize(&id))
                .and_then(|existing| existing["reasoning_effort_levels"].as_array())
                .is_some_and(|levels| flags.iter().all(|flag| levels.contains(flag)));
            if !covered {
                record["reasoning_effort_levels"] = Value::Array(flags);
            }
        }
        insert(&mut merged_records, &id, record, 2)?;
    }
    Ok(merged_records)
}

fn insert(
    merged_records: &mut BTreeMap<String, Value>,
    model_id: &str,
    mut metadata_record: Value,
    priority: u64,
) -> Result<(), ModelMetadataError> {
    if !crate::is_valid_model_token(model_id) || !metadata_record.is_object() {
        return Ok(());
    }
    let normalized_model_id = normalize(model_id);
    if merged_records.len() >= MAX_RECORDS && !merged_records.contains_key(&normalized_model_id) {
        return Err(ModelMetadataError::InvalidCatalog);
    }
    metadata_record[IDENTITY_PRIORITY] = json!(priority);
    // Compare exhaustive effort lists on the same normalized path even when
    // the hosts use different nesting. A positive flag is not a full enum.
    if metadata_record["reasoning_options"].is_array() || metadata_record["reasoning"].is_object() {
        let evidence = super::reasoning::parse_model_reasoning(&metadata_record);
        if evidence.supported != Some(false) && evidence.levels_explicit {
            metadata_record["reasoning_effort_levels"] = json!(evidence.levels);
        }
    }
    // Unknown limits must not mask valid lower-priority numbers. Validate
    // again after merging in case the context comes from another source.
    if let Some(limits) = metadata_record.get_mut("limit") {
        if let Some(map) = limits.as_object_mut() {
            let context = map
                .get("context")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0);
            map.retain(|field, value| match field.as_str() {
                "context" => context.is_some(),
                "input" | "output" => value
                    .as_u64()
                    .is_some_and(|n| n > 0 && context.is_none_or(|c| n <= c)),
                _ => true,
            });
        } else {
            *limits = Value::Null;
        }
    }
    if metadata_record["service_tiers"].is_array()
        || metadata_record["supported_service_tiers"].is_array()
        || metadata_record.pointer("/experimental/modes").is_some()
    {
        let tiers = crate::catalog::reference_service_tiers(&metadata_record);
        if !tiers.is_empty() {
            metadata_record["service_tiers"] = json!(tiers);
        }
    }
    if metadata_record.get("reasoning").is_some()
        && metadata_record.get("reasoning_source").is_none()
    {
        metadata_record["reasoning_source"] = json!(if priority == 3 {
            "models_dev"
        } else {
            super::provenance::source(priority)
        });
    }
    super::provenance::initialize_for_model(&mut metadata_record, priority, model_id);
    if let Some(existing_record) = merged_records.get_mut(&normalized_model_id) {
        existing_record[IDENTITY_PRIORITY] =
            json!(identity_priority(existing_record).min(priority));
        super::provenance::merge(existing_record, &metadata_record);
        metadata_record
            .as_object_mut()
            .expect("object record")
            .remove(super::provenance::MARKER);
        fill_missing(existing_record, metadata_record);
    } else {
        merged_records.insert(normalized_model_id, metadata_record);
    }
    Ok(())
}

fn fill_missing(target: &mut Value, fallback: Value) {
    if target.is_null()
        || target.as_str() == Some("")
        || target.as_array().is_some_and(Vec::is_empty)
    {
        *target = fallback;
        return;
    }
    if let (Some(target), Value::Object(fallback)) = (target.as_object_mut(), fallback) {
        for (field_name, fallback_value) in fallback {
            if let Some(existing_value) = target.get_mut(&field_name) {
                // An explicit empty mode list means no faster reference
                // modes. It is not a missing list to fill from another source.
                if !matches!(
                    field_name.as_str(),
                    "service_tiers" | "supported_service_tiers"
                ) || !existing_value.is_array()
                {
                    fill_missing(existing_value, fallback_value);
                }
            } else {
                target.insert(field_name, fallback_value);
            }
        }
    }
}

/// Fresh evidence wins within an exact provider/model scope. Last-known stale
/// records remain available only for missing fields or missing identities.
pub(super) fn fill_stale_gaps(mut fresh: Value, stale: Value) -> Result<Value, ModelMetadataError> {
    let Some(targets) = fresh.as_object_mut() else {
        return Ok(stale);
    };
    if let Value::Object(records) = stale {
        for (id, mut record) in records {
            if let Some(target) = targets.get_mut(&id) {
                target[IDENTITY_PRIORITY] =
                    json!(identity_priority(target).min(identity_priority(&record)));
                super::provenance::merge(target, &record);
                record
                    .as_object_mut()
                    .expect("merged record")
                    .remove(super::provenance::MARKER);
                fill_missing(target, record);
            } else if targets.len() < MAX_RECORDS {
                targets.insert(id, record);
            } else {
                return Err(ModelMetadataError::InvalidCatalog);
            }
        }
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge_reference_records(
        primary: &Value,
        details: Option<&Value>,
        openrouter: Option<&Value>,
        litellm: Option<&Value>,
    ) -> BTreeMap<String, Value> {
        super::merge_reference_records(
            primary.clone(),
            details.cloned(),
            openrouter.cloned(),
            litellm.cloned(),
        )
        .unwrap()
    }

    #[test]
    fn auxiliary_records_move_without_cloning_unknown_payloads() {
        let details = json!({"vendor":{"models":{"alias":{
            "id":"vendor/actual", "description":"detail payload ".repeat(1000)
        }}}});
        let router = json!({"data":[{
            "id":"vendor/route", "description":"router payload ".repeat(1000),
            "context_length":4096, "architecture":{"input_modalities":["text"]}
        }]});
        let detail_ptr = details["vendor"]["models"]["alias"]["description"]
            .as_str()
            .unwrap()
            .as_ptr();
        let router_ptr = router["data"][0]["description"].as_str().unwrap().as_ptr();
        let records = super::merge_reference_records(
            json!({"vendor/primary":{"tool_call":false}}),
            Some(details),
            Some(router),
            None,
        )
        .unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records["vendor/actual"]["aliases"], json!(["vendor/alias"]));
        assert_eq!(
            records["vendor/actual"]["description"]
                .as_str()
                .unwrap()
                .as_ptr(),
            detail_ptr
        );
        assert_eq!(
            records["openrouter/vendor/route"]["description"]
                .as_str()
                .unwrap()
                .as_ptr(),
            router_ptr
        );
        assert_eq!(
            records["openrouter/vendor/route"]["limit"]["context"],
            json!(4096)
        );
        assert_eq!(
            records["openrouter/vendor/route"]["modalities"]["input"],
            json!(["text"])
        );
        assert_eq!(records["vendor/primary"]["tool_call"], json!(false));
    }

    #[test]
    fn reference_sources_fill_all_metadata_and_keep_explicit_primary_values() {
        let records = merge_reference_records(
            &json!({"openai/gpt-synthetic":{"tool_call":false,"limit":{"context":100}}}),
            Some(
                &json!({"openai":{"models":{"gpt-synthetic":{"family":"future","name":"Synthetic","limit":{"output":20}}}}}),
            ),
            Some(
                &json!({"data":[{"id":"openai/gpt-synthetic","architecture":{"input_modalities":["text","image"]}}, {"id":"other/new-model","name":"New"}]}),
            ),
            Some(
                &json!({"gpt-synthetic":{"litellm_provider":"openai","supports_function_calling":true,"supports_response_schema":true,"max_tokens":999,"max_input_tokens":80}}),
            ),
        );
        let catalog = super::super::ModelMetadataCatalog::from_models_dev_json(
            &serde_json::to_string(&records).unwrap(),
        )
        .unwrap();
        let model = catalog.resolve("gpt-synthetic").unwrap();
        assert_eq!(model.family.as_deref(), Some("future"));
        let capabilities = catalog.capabilities_for("gpt-synthetic");
        assert_eq!(capabilities.tool_call, Some(false));
        assert_eq!(capabilities.structured_output, Some(true));
        assert_eq!(capabilities.input_modalities, ["text"]);
        assert_eq!(
            catalog
                .capabilities_for("openrouter/openai/gpt-synthetic")
                .input_modalities,
            ["text", "image"]
        );
        assert_eq!(capabilities.context_limit, Some(100));
        assert_eq!(capabilities.input_limit, Some(80));
        assert_eq!(capabilities.output_limit, Some(20));
        assert_eq!(
            catalog.resolve("new-model").unwrap().name.as_deref(),
            Some("New")
        );
        assert!(catalog.resolve("not-in-references").is_none());
    }

    #[test]
    fn legacy_litellm_max_tokens_does_not_become_context_limit() {
        let records = merge_reference_records(
            &json!({}),
            None,
            None,
            Some(&json!({
                "gpt-synthetic": {
                    "litellm_provider": "openai",
                    "max_tokens": 999,
                    "max_output_tokens": 128
                }
            })),
        );
        let catalog = super::super::ModelMetadataCatalog::from_models_dev_json(
            &serde_json::to_string(&records).unwrap(),
        )
        .unwrap();
        let capabilities = catalog.capabilities_for("openai/gpt-synthetic");
        assert_eq!(capabilities.context_limit, None);
        assert_eq!(capabilities.output_limit, Some(128));
    }

    #[test]
    fn supplemental_hosts_do_not_hide_primary_identity_or_collapse_ambiguous_models() {
        let records = merge_reference_records(
            &json!({"openai/future":{"name":"Canonical"},"alpha/shared":{},"beta/shared":{}}),
            Some(&json!({
                "reseller":{"models":{"future":{"name":"Hosted"}}},
                "router":{"models":{"alias":{"id":"openai/future","family":"future-family"}}}
            })),
            Some(&json!({"data":[{"id":"other/shared"},{"id":"vendor/new-model","name":"New"}]})),
            None,
        );
        let catalog = super::super::ModelMetadataCatalog::from_models_dev_json(
            &serde_json::to_string(&records).unwrap(),
        )
        .unwrap();
        assert_eq!(catalog.resolve("future").unwrap().provider, "openai");
        assert_eq!(
            catalog
                .resolve("router/openai/future")
                .unwrap()
                .family
                .as_deref(),
            Some("future-family")
        );
        assert_eq!(
            catalog.resolve("reseller/future").unwrap().name.as_deref(),
            Some("Hosted")
        );
        assert!(catalog.resolve("shared").is_none());
        assert!(catalog.resolve("alpha/shared").is_some());
        assert_eq!(
            catalog.resolve("new-model").unwrap().name.as_deref(),
            Some("New")
        );
        assert_eq!(catalog.resolve("future").unwrap().family, None);
        assert!(records.contains_key("router/openai/future"));
    }

    #[test]
    fn missing_primary_uses_qualified_reference_identity_before_hosting_aliases() {
        let records = merge_reference_records(
            &json!({}),
            Some(&json!({"host":{"models":{"future":{"name":"Hosted"}}}})),
            Some(&json!({"data":[{"id":"vendor/future","name":"Reference"}]})),
            None,
        );
        let catalog = super::super::ModelMetadataCatalog::from_models_dev_json(
            &serde_json::to_string(&records).unwrap(),
        )
        .unwrap();
        assert_eq!(catalog.resolve("future").unwrap().provider, "openrouter");
        assert_eq!(
            catalog.resolve("host/future").unwrap().name.as_deref(),
            Some("Hosted")
        );
    }

    #[test]
    fn malformed_optional_reference_fields_do_not_break_valid_fallback_data() {
        let records = merge_reference_records(
            &json!({"vendor/model":{"modalities":{"input":[]}}}),
            None,
            Some(&json!({"data":[{"id":"vendor/model","modalities":"invalid",
                "architecture":{"input_modalities":["text"]},"context_length":256}]})),
            None,
        );
        let catalog = super::super::ModelMetadataCatalog::from_models_dev_json(
            &serde_json::to_string(&records).unwrap(),
        )
        .unwrap();
        let model = catalog.capabilities_for("openrouter/vendor/model");
        assert_eq!(model.input_modalities, ["text"]);
        assert_eq!(model.context_limit, Some(256));
        assert_eq!(catalog.capabilities_for("vendor/model").context_limit, None);
    }
}
