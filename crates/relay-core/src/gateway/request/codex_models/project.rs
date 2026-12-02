use super::*;
use crate::model_metadata::ModelCapabilities;

mod routes;
use routes::CodexCatalogRoutes;

#[cfg(test)]
pub(in crate::gateway) fn build_codex_models_response(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    visible_models: &[String],
    upstream: Option<&Value>,
) -> Option<Value> {
    build_codex_models_response_from_manifests(
        runtime,
        key,
        visible_models,
        upstream
            .cloned()
            .into_iter()
            .map(|manifest| (String::new(), manifest)),
    )
}

pub(super) fn build_codex_models_response_from_manifests(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    visible_models: &[String],
    upstreams: impl IntoIterator<Item = (String, Value)>,
) -> Option<Value> {
    let visible = visible_models
        .iter()
        .filter_map(|display_id| {
            runtime.resolve_model(key, display_id).map(|upstream_id| {
                (
                    crate::model_id_key(&upstream_id),
                    (upstream_id, display_id.clone()),
                )
            })
        })
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return None;
    }
    // Source models remain provider-agnostic in the runtime. The picker is the
    // presentation boundary: it groups familiar model IDs while the upstream
    // account catalog supplies transport templates for those same IDs.
    let mut upstream_by_model = HashMap::<String, Vec<(String, Value)>>::new();
    let visible_ids = visible.iter().map(|(id, _)| id).collect::<HashSet<_>>();
    for (candidate_id, manifest) in upstreams {
        let Some(models) = upstream_codex_models(&manifest) else {
            continue;
        };
        for model in models {
            let Some(object) = model.as_object() else {
                continue;
            };
            let Some(slug) = object.get("slug").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !is_valid_model_id(slug)
                || !codex_model_is_picker_eligible_for(
                    slug,
                    runtime.block_degraded_routes_enabled(),
                )
                || object
                    .get("visibility")
                    .and_then(Value::as_str)
                    .is_some_and(|visibility| visibility.eq_ignore_ascii_case("hide"))
            {
                continue;
            }
            let normalized = crate::model_id_key(slug);
            if visible_ids.contains(&normalized) {
                upstream_by_model
                    .entry(normalized)
                    .or_default()
                    .push((candidate_id.clone(), Value::Object(object.clone())));
            }
        }
    }

    let reference_catalog = runtime.reference_catalog_snapshot();
    let catalog = reference_catalog.as_deref();
    let mut models = Vec::with_capacity(visible.len());
    let mut context_limits = serde_json::Map::new();
    for (index, (normalized, (upstream_id, display_id))) in visible.into_iter().enumerate() {
        if !codex_model_is_picker_eligible_for(
            &upstream_id,
            runtime.block_degraded_routes_enabled(),
        ) {
            continue;
        }
        let priority = crate::CODEX_CATALOG_PRIORITY_BASE.saturating_add(index as u64);
        let mut capabilities = catalog.map_or_else(ModelCapabilities::unknown_model, |catalog| {
            catalog.capabilities_for(&upstream_id)
        });
        let Some(routes) = CodexCatalogRoutes::project(
            runtime,
            key,
            &upstream_id,
            catalog,
            &capabilities.service_tiers,
        ) else {
            continue;
        };
        let has_native_account_route = !routes.native_account_ids.is_empty();
        if !has_native_account_route {
            routes.limits.constrain(&mut capabilities);
        }
        let display_name = catalog.map_or_else(
            || crate::codex_model_display_name(&upstream_id),
            |catalog| catalog.codex_display_name(&upstream_id),
        );
        // Only the owning account can supply native transport metadata.
        let native_catalog_model = upstream_by_model
            .get(&normalized)
            .filter(|_| has_native_account_route)
            .into_iter()
            .flatten()
            .filter(|(id, _)| id.is_empty() || routes.native_account_ids.contains(id))
            .find_map(|(_, manifest)| {
                // Overlay shared semantics before validating the native
                // template; participant reasoning and media fields are advisory.
                let mut entry = manifest.clone();
                capabilities.apply_to_native_codex(&mut entry);
                entry["display_name"] = json!(display_name);
                normalize_native_codex_catalog_entry(
                    entry.as_object()?,
                    &upstream_id,
                    priority,
                    None,
                )
                .map(|entry| (entry, manifest))
            });
        let (mut catalog_model, native_manifest) = match native_catalog_model {
            Some((entry, manifest)) => (entry, Some(manifest)),
            None => {
                let mut entry = routed_codex_catalog_entry(None, &display_id, priority, None);
                entry["display_name"] = Value::String(display_name);
                capabilities.apply_to_codex(&mut entry);
                // Without its own card an account does not inherit an API window.
                if !has_native_account_route {
                    crate::publish_routed_codex_context(&mut entry, capabilities.context_limit);
                }
                (entry, None)
            }
        };
        // Account models and unqualified GPT IDs retain their public spelling,
        // including an explicitly configured key prefix. Qualified provider
        // IDs keep reversible aliases; a similar leaf is not the same model.
        // The GPT family rule changes only picker identity, never inventory,
        // route eligibility, or capability evidence.
        if crate::catalog::codex_model_uses_public_id(&upstream_id, has_native_account_route) {
            catalog_model["slug"] = Value::String(display_id.clone());
        }
        let mut supported = routes.efforts;
        let native_ultra = native_manifest.is_some_and(|official| {
            apply_codex_ultra_from_official_model(&mut catalog_model, official, &upstream_id)
        });
        // Codex reads this live catalog, not the managed file. Use the same
        // installed official card, and only for that exact model.
        let installed_ultra = !native_ultra
            && runtime
                .official_codex_ultra_model(&upstream_id)
                .is_some_and(|official| {
                    apply_codex_ultra_from_official_model(
                        &mut catalog_model,
                        &official,
                        &upstream_id,
                    )
                });
        if (native_ultra || installed_ultra)
            && routes.ultra_available
            && !supported.iter().any(|level| level == "ultra")
        {
            supported.push("ultra".into());
        }
        let policy = runtime.model_reasoning_policy_levels(&upstream_id);
        let keep_reference_default = policy.is_none();
        if let Some(mut allowed) = policy {
            allowed.retain(|level| supported.contains(level));
            supported = allowed;
        }
        publish_reasoning_levels(&mut catalog_model, &supported, keep_reference_default);
        set_codex_service_tiers(&mut catalog_model, &routes.service_tiers);
        runtime.apply_model_context(
            &mut catalog_model,
            &upstream_id,
            has_native_account_route,
            native_manifest.is_some(),
            &capabilities,
        );
        restrict_catalog_route_features(
            &mut catalog_model,
            routes.images_denied,
            routes.tools_denied,
        );
        if !has_native_account_route
            && let Some(slug) = catalog_model.get("slug").and_then(Value::as_str)
        {
            let model =
                crate::catalog::decode_codex_model_alias(slug).unwrap_or_else(|| slug.to_owned());
            context_limits.insert(
                crate::model_id_key(&model),
                json!(capabilities.token_limits()),
            );
        }
        models.push(catalog_model);
    }

    normalize_codex_catalog_priorities(&mut models);
    if models.is_empty() {
        None
    } else {
        Some(json!({ "models": models, "relay_context_limits": context_limits }))
    }
}

fn restrict_catalog_route_features(model: &mut Value, images_denied: bool, tools_denied: bool) {
    // Narrow existing catalog fields only. Unknown evidence never grants a
    // capability, and an unrelated source/key cannot restore an excluded one.
    if images_denied
        && let Some(modalities) = model
            .get_mut("input_modalities")
            .and_then(Value::as_array_mut)
    {
        modalities.retain(|modality| modality.as_str() != Some("image"));
    }
    if tools_denied {
        model["supports_parallel_tool_calls"] = false.into();
    }
}

pub(super) fn publish_reasoning_levels(
    model: &mut Value,
    allowed_levels: &[String],
    keep_reference_default: bool,
) {
    let Some(model) = model.as_object_mut() else {
        return;
    };
    let allowed = crate::canonicalize_reasoning_levels(allowed_levels);
    let fallback = match allowed.as_slice() {
        [only] => Some(only.as_str()),
        _ => allowed
            .iter()
            .find(|level| *level == "medium")
            .map(String::as_str),
    };
    let preferred = if keep_reference_default {
        model
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .filter(|default| allowed.iter().any(|level| level == *default))
    } else {
        None
    };
    if let Some(effort) = preferred.or(fallback).map(str::to_owned) {
        model.insert("default_reasoning_level".into(), Value::String(effort));
    } else {
        model.remove("default_reasoning_level");
    }

    let mut detected: BTreeMap<String, Value> = BTreeMap::new();
    if !allowed.is_empty()
        && let Some(levels) = model
            .get_mut("supported_reasoning_levels")
            .and_then(Value::as_array_mut)
    {
        for mut level in std::mem::take(levels) {
            let Some(effort) = level.get("effort").and_then(Value::as_str) else {
                continue;
            };
            let effort = crate::catalog::canonical_reasoning_level(effort);
            if !effort.is_empty() {
                level["effort"] = json!(effort);
                detected.entry(effort).or_insert(level);
            }
        }
    }
    let levels = allowed
        .into_iter()
        .map(|effort| {
            detected
                .remove(&effort)
                .unwrap_or_else(|| json!({"effort": effort, "description": effort}))
        })
        .collect();
    model.insert("supported_reasoning_levels".into(), Value::Array(levels));
    // Summary controls require support from the selected route.
    model.insert("default_reasoning_summary".into(), json!("none"));
    model.insert("supports_reasoning_summary_parameter".into(), json!(false));
    model.insert("supports_reasoning_summaries".into(), json!(false));
}

pub(super) fn upstream_codex_models(catalog_response: &Value) -> Option<&Vec<Value>> {
    catalog_response
        .get("models")
        .and_then(Value::as_array)
        .filter(|models| models.len() <= 4_096)
}

pub(super) fn allowed_openai_model_protocols(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
) -> Vec<WireApi> {
    let mut protocols = Vec::new();
    if runtime.allows_client_wire_api(key, ClientWireApi::Responses) {
        protocols.push(WireApi::Responses);
    }
    if runtime.allows_client_wire_api(key, ClientWireApi::ChatCompletions) {
        protocols.push(WireApi::ChatCompletions);
    }
    protocols
}

pub(super) fn allowed_codex_model_protocols(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
) -> Vec<WireApi> {
    if runtime.allows_client_wire_api(key, ClientWireApi::Responses) {
        vec![WireApi::Responses]
    } else {
        Vec::new()
    }
}
