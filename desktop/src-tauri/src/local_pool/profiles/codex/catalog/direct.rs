use super::super::config::configured_model_catalog_path;
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
pub(in crate::local_pool::profiles::codex) fn direct_source_model_catalog_with_manifest(
    codex_home: &Path,
    source_models: &[String],
    source_manifest: Option<&Value>,
) -> Result<Option<String>> {
    let models = direct_source_catalog_models(codex_home, source_models, source_manifest)?;
    if models.is_empty() {
        return Ok(None);
    }
    super::managed::serialize_model_catalog(&models).map(Some)
}

fn direct_source_catalog_models(
    codex_home: &Path,
    source_models: &[String],
    source_manifest: Option<&Value>,
) -> Result<Vec<Value>> {
    let user_catalog_path = configured_model_catalog_path(codex_home)?;
    let template =
        collect_native_catalog_template(codex_home, user_catalog_path.as_deref(), Vec::new())?;
    // A catalog override is optional in Codex. Relay should prefer a verified
    // native row when one is present, but must not make profile attachment
    // depend on a cache that it deliberately invalidates after catalog changes.
    let template = template.unwrap_or_default();
    // `model_provider` points to this selected source. Native Codex rows are
    // useful only as a schema template here; advertising them would send
    // their requests to this source and produce a false model picker catalog_entry.
    // A direct API connection is not the pool, so it keeps every source model.
    let selected_models = source_models
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|model| is_direct_source_model(model))
        .collect::<Vec<_>>();
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for (index, model) in selected_models.into_iter().enumerate() {
        let normalized = zenith_relay_core::model_id_key(model);
        if !seen.insert(normalized) {
            continue;
        }
        let catalog_entry = direct_source_catalog_entry(
            &template,
            source_manifest.and_then(|manifest| source_catalog_entry(manifest, model)),
            model,
            DIRECT_SOURCE_FALLBACK_PRIORITY + index as u64,
        );
        if codex_catalog_entry_is_compatible(&catalog_entry) {
            models.push(catalog_entry);
        }
    }
    if models.is_empty() {
        return Ok(models);
    }
    normalize_model_catalog_values(models)
}

pub(in crate::local_pool::profiles::codex) fn direct_source_model_catalog_with_capabilities(
    codex_home: &Path,
    source_models: &[String],
    metadata: &ModelMetadataCatalog,
    endpoint_capabilities: &[zenith_relay_core::ModelEndpointCapability],
) -> Result<Option<CodexCatalog>> {
    let endpoints = endpoint_capabilities
        .iter()
        .filter(|endpoint| endpoint.upstream_wire_api == zenith_relay_core::WireApi::Responses)
        .map(|endpoint| {
            (
                zenith_relay_core::model_id_key(&endpoint.model_id),
                endpoint,
            )
        })
        .collect::<BTreeMap<_, _>>();
    let ordered_models = metadata.order_model_ids(source_models);
    let mut models = direct_source_catalog_models(codex_home, &ordered_models, None)?;
    let mut token_limits = BTreeMap::new();
    models.retain_mut(|model| {
        let Some(slug) = model_slug(model) else {
            return false;
        };
        let model_id = decode_codex_model_alias(slug).unwrap_or_else(|| slug.to_owned());
        let key = zenith_relay_core::model_id_key(&model_id);
        let endpoint = endpoints.get(&key).copied();
        let Some(limits) = metadata.project_direct_codex_route(&model_id, endpoint, model) else {
            return false;
        };
        token_limits.insert(key, limits);
        true
    });
    Ok((!models.is_empty()).then_some(CodexCatalog {
        models,
        token_limits,
        pool_projected: false,
        context_policies: None,
    }))
}

fn is_direct_source_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && !model.chars().any(char::is_control)
        && !zenith_relay_core::model_id_key(model).starts_with("zenith/")
}

pub(in crate::local_pool::profiles::codex) fn is_native_catalog_entry(
    catalog_entry: &Value,
) -> bool {
    catalog_entry
        .get("slug")
        .and_then(Value::as_str)
        .is_some_and(|slug| {
            !zenith_relay_core::model_id_key(slug).starts_with("zenith/")
                && catalog_entry
                    .get("comp_hash")
                    .and_then(Value::as_str)
                    .is_none_or(|hash| hash != CODEX_RELAY_CATALOG_HASH)
        })
}

pub(super) fn model_slug(catalog_entry: &Value) -> Option<&str> {
    catalog_entry.get("slug").and_then(Value::as_str)
}

pub(super) fn catalog_entry_is_picker_eligible(catalog_entry: &Value) -> bool {
    model_slug(catalog_entry).is_some_and(|slug| {
        let model_id = decode_codex_model_alias(slug).unwrap_or_else(|| slug.to_string());
        codex_model_is_picker_eligible(&model_id)
    })
}

fn direct_source_catalog_entry(
    template: &serde_json::Map<String, Value>,
    source_entry: Option<&serde_json::Map<String, Value>>,
    model: &str,
    priority: u64,
) -> Value {
    let mut catalog_entry = source_entry
        .and_then(|source_entry| {
            normalize_upstream_codex_catalog_entry(source_entry, model, priority, None)
        })
        .unwrap_or_else(|| routed_codex_catalog_entry(Some(template), model, priority, None));
    catalog_entry["slug"] = Value::String(model.to_string());
    catalog_entry["display_name"] = Value::String(codex_model_display_name(model));
    catalog_entry["description"] = Value::String("Available through this API connection.".into());
    catalog_entry["comp_hash"] = Value::String(CODEX_RELAY_CATALOG_HASH.into());
    catalog_entry
}

fn source_catalog_entry<'a>(
    manifest: &'a Value,
    model: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    manifest
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find(|catalog_entry| {
            catalog_entry
                .get("slug")
                .and_then(Value::as_str)
                .is_some_and(|slug| slug.eq_ignore_ascii_case(model))
        })
        .or_else(|| {
            manifest
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .find(|catalog_entry| {
                    catalog_entry
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|model_id| model_id.eq_ignore_ascii_case(model))
                })
        })
}
