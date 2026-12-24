use super::*;

mod limits;

pub(super) fn provider_with_models(
    relay_base_url: &str,
    api_key: &str,
    models: Map<String, Value>,
    protocol: WireApi,
) -> Result<Value, LocalPoolError> {
    let (_, _, package) = GROUPS
        .iter()
        .find(|(wire, _, _)| *wire == protocol)
        .unwrap();
    Ok(json!({
        "package": package,
        "name": "Zenith Relay",
        "settings": {"baseURL": base_url(relay_base_url, protocol)?, "apiKey": api_key},
        "models": models,
    }))
}

/// Refresh Relay-owned endpoint and catalog fields while preserving user options.
fn merge_provider(id: &str, previous_provider: Option<&Value>, mut generated: Value) -> Value {
    if let Some(previous_fields) = previous_provider.and_then(Value::as_object) {
        for (field_name, field_value) in previous_fields {
            if !matches!(field_name.as_str(), "package" | "settings" | "models") {
                generated[field_name] = field_value.clone();
            }
        }
        if let Some(saved_settings) = previous_fields.get("settings").and_then(Value::as_object) {
            for (option_name, option_value) in saved_settings {
                // A pool transport must not override a new selection or follow
                // the reserved provider ID to a direct source.
                if id == PROVIDER_ID
                    && option_name == "transport"
                    && (previous_fields.get("package") != generated.get("package")
                        || saved_settings.get("baseURL") != generated["settings"].get("baseURL")
                        || saved_settings.get("apiKey") != generated["settings"].get("apiKey"))
                {
                    continue;
                }
                generated["settings"]
                    .as_object_mut()
                    .unwrap()
                    .entry(option_name)
                    .or_insert_with(|| option_value.clone());
            }
        }
        if let Some(saved_models) = previous_fields.get("models").and_then(Value::as_object) {
            for (model_id, model_config) in generated["models"].as_object_mut().unwrap() {
                if let Some(saved_model) = saved_models.get(model_id).and_then(Value::as_object) {
                    for (field_name, field_value) in saved_model {
                        match field_name.as_str() {
                            "limit" => {
                                model_config[field_name] =
                                    limits::merge(model_config.get(field_name), field_value);
                            }
                            "settings" | "name" | "headers" | "body" => {
                                model_config[field_name] = field_value.clone();
                            }
                            // Automatic variants live in capabilities.reasoning.
                            "variants" if field_value.is_array() => {
                                model_config[field_name] = field_value.clone();
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    generated
}

pub(super) fn existing_protocol(
    config: &Map<String, Value>,
    model: &str,
    supports: impl Fn(WireApi) -> bool,
) -> Option<WireApi> {
    let selected = config.get("model").and_then(model_selection);
    GROUPS
        .iter()
        .find(|(protocol, id, _)| supports(*protocol) && selected == Some((*id, model)))
        .or_else(|| {
            GROUPS.iter().find(|(protocol, id, _)| {
                supports(*protocol)
                    && config
                        .get(PROVIDERS_KEY)
                        .and_then(|providers| providers.get(*id))
                        .and_then(|provider| provider.get("models"))
                        .and_then(Value::as_object)
                        .is_some_and(|models| models.contains_key(model))
            })
        })
        .map(|(protocol, _, _)| *protocol)
}

pub(super) fn merge_groups(
    config: &mut Map<String, Value>,
    groups: Vec<Value>,
    select_connection: bool,
) -> Result<(), LocalPoolError> {
    let selected_value = config.get("model").cloned();
    let selected = selected_value.as_ref().and_then(model_selection);
    let providers = config
        .entry(PROVIDERS_KEY)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| LocalPoolError::invalid_state("OpenCode providers must be an object"))?;
    // A model can move between managed providers when its native group changes.
    // Keep edits only when the old provider is unambiguous. This prevents a
    // same-named model in two groups from leaking settings across providers.
    let mut saved_models: BTreeMap<String, Vec<(&str, Value)>> = BTreeMap::new();
    for (_, id, _) in GROUPS {
        if let Some(models) = providers
            .get(id)
            .and_then(|provider| provider.get("models"))
            .and_then(Value::as_object)
        {
            for (model_id, model_config) in models {
                saved_models
                    .entry(model_id.clone())
                    .or_default()
                    .push((id, model_config.clone()));
            }
        }
    }
    let mut generated_model_counts: BTreeMap<String, usize> = BTreeMap::new();
    for generated_provider in &groups {
        if let Some(models) = generated_provider.get("models").and_then(Value::as_object) {
            for model_id in models.keys() {
                *generated_model_counts.entry(model_id.clone()).or_default() += 1;
            }
        }
    }
    let mut selections = Vec::new();
    for ((_, id, _), generated_provider) in GROUPS.into_iter().zip(groups) {
        let models = generated_provider["models"].as_object().unwrap();
        selections.extend(models.keys().map(|model_id| (id, model_id.clone())));
        if models.is_empty() && id != PROVIDER_ID && !providers.contains_key(id) {
            continue;
        }
        let mut previous = providers
            .get(id)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut previous_models = previous
            .get("models")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for model_id in models.keys() {
            let saved = saved_models.get(model_id).and_then(|candidates| {
                if generated_model_counts.get(model_id) != Some(&1) {
                    return None;
                }
                if let Some((provider, _)) = selected.filter(|(_, model)| *model == model_id) {
                    candidates
                        .iter()
                        .find(|(candidate_provider, _)| *candidate_provider == provider)
                        .map(|(_, config)| config)
                } else if candidates.len() == 1 {
                    candidates.first().map(|(_, config)| config)
                } else {
                    None
                }
            });
            if let Some(saved) = saved {
                previous_models
                    .entry(model_id.clone())
                    .or_insert_with(|| saved.clone());
            }
        }
        previous.insert("models".into(), Value::Object(previous_models));
        providers.insert(
            id.into(),
            merge_provider(id, Some(&Value::Object(previous)), generated_provider),
        );
    }
    remove_managed_providers(config, LEGACY_PROVIDERS_KEY);
    config
        .entry("$schema")
        .or_insert_with(|| "https://opencode.ai/config.json".into());
    if let Some((provider, model)) = selected {
        if selections
            .iter()
            .any(|(id, candidate)| (*id, candidate.as_str()) == (provider, model))
        {
            return Ok(());
        }
        if managed_id(provider)
            && let Some((new_provider, _)) = selections.iter().find(|(_, id)| id == model)
            && let Some(value) = config.get_mut("model")
        {
            if let Some((_, reference)) = value.as_str().and_then(|text| text.split_once('/')) {
                *value = format!("{new_provider}/{reference}").into();
            } else {
                value["providerID"] = (*new_provider).into();
            }
            return Ok(());
        }
    }
    if select_connection || selected.is_none_or(|(provider, _)| managed_id(provider)) {
        if let Some((provider, model)) = selections.first() {
            config.insert("model".into(), format!("{provider}/{model}").into());
        } else if selected.is_some_and(|(provider, _)| managed_id(provider)) {
            config.remove("model");
        }
    }
    Ok(())
}
