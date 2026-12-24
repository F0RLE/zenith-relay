use super::super::{MODELS_CACHE_FILE, io_error_at};
use super::input::{CodexCatalog, MAX_CATALOG_MODELS, no_usable_models, take_models};
use super::installed::bundled_codex_modes;
use super::{
    DIRECT_SOURCE_FALLBACK_PRIORITY, MAX_MODEL_CATALOG_BYTES, catalog_entry_is_picker_eligible,
    is_native_catalog_entry, model_slug,
};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};
use zenith_relay_core::bounded_json::to_string_with_limit;
use zenith_relay_core::catalog::context_policy::apply_model_context;
use zenith_relay_core::{
    CODEX_RELAY_CATALOG_HASH, apply_codex_ultra_from_official_model,
    codex_catalog_entry_is_compatible, codex_model_is_picker_eligible_for,
    decode_codex_model_alias, normalize_codex_catalog_priorities,
    normalize_native_codex_catalog_entry, normalize_upstream_codex_catalog_entry,
    routed_codex_catalog_entry,
};

#[derive(Clone, Copy)]
enum CatalogRead {
    RequireModels,
    Refresh,
}

pub(super) fn collect_native_catalog_template(
    codex_home: &Path,
    user_catalog_path: Option<&str>,
    managed_models: Vec<Value>,
) -> Result<Option<Map<String, Value>>> {
    let mut candidates = Vec::new();
    if let Some(path) = user_catalog_path {
        candidates.extend(read_catalog_file_models(codex_home, path)?);
    }
    candidates.extend(cached_catalog_models(codex_home));
    let mut qualified_template = None;
    let mut seen = HashSet::new();
    for candidate in candidates.iter().chain(&managed_models) {
        if !is_native_catalog_entry(candidate) || !codex_catalog_entry_is_compatible(candidate) {
            continue;
        }
        let (Some(slug), Some(fields)) = (model_slug(candidate), candidate.as_object()) else {
            continue;
        };
        if !seen.insert(slug.to_ascii_lowercase())
            || !catalog_entry_is_picker_eligible(candidate)
            || candidate.get("supported_in_api") == Some(&Value::Bool(false))
        {
            continue;
        }
        // Prefer a native row without a provider namespace, even when the
        // configured catalog listed a qualified row first.
        if !slug.contains('/') {
            return Ok(Some(fields.clone()));
        }
        qualified_template.get_or_insert(fields);
    }
    // The managed catalog can supply a schema after Relay invalidates the
    // native cache. It does not make an old row available on the new route.
    Ok(qualified_template
        .or_else(|| {
            managed_models
                .iter()
                .filter(|entry| {
                    codex_catalog_entry_is_compatible(entry)
                        && catalog_entry_is_picker_eligible(entry)
                })
                .find_map(Value::as_object)
        })
        .cloned())
}

fn read_catalog_file_models(codex_home: &Path, configured_path: &str) -> Result<Vec<Value>> {
    let configured_path = Path::new(configured_path);
    let path = if configured_path.is_absolute() {
        configured_path.to_path_buf()
    } else {
        codex_home.join(configured_path)
    };
    // A stale `model_catalog_json` entry must not block a provider switch. The
    // path is retained in the recovery snapshot, while the active Relay
    // catalog can use the native cache or its own validated template. Treat a
    // missing optional source as empty; surface other filesystem failures.
    let Some(content) =
        crate::files::read_optional_regular_file_bounded(&path, MAX_MODEL_CATALOG_BYTES as u64)
            .map_err(|error| io_error_at(&path, error))?
    else {
        return Ok(Vec::new());
    };
    read_catalog_values(&content, false)
}

fn cached_catalog_models(codex_home: &Path) -> Vec<Value> {
    let Ok(content) = crate::files::read_regular_file_bounded(
        &codex_home.join(MODELS_CACHE_FILE),
        MAX_MODEL_CATALOG_BYTES as u64,
    ) else {
        return Vec::new();
    };
    let Ok(mut cache) = read_catalog_document(&content, CatalogRead::RequireModels) else {
        return Vec::new();
    };
    take_models(&mut cache).unwrap_or_default()
}

fn read_catalog_document(content: &[u8], read: CatalogRead) -> Result<Value> {
    if content.len() > MAX_MODEL_CATALOG_BYTES {
        return Err(catalog_too_large());
    }
    zenith_relay_core::bounded_json::from_slice_with_limit::<Value, MAX_MODEL_CATALOG_BYTES>(
        content,
    )
    .map_err(|error| match read {
        CatalogRead::RequireModels => {
            LocalPoolError::new(ErrorCode::InvalidState, "ChatGPT model catalog is invalid")
        }
        CatalogRead::Refresh => LocalPoolError::invalid_state(error),
    })
}

fn take_catalog_models(document: &mut Value, read: CatalogRead) -> Result<Vec<Value>> {
    take_models(document)
        .filter(|models| {
            models.len() <= MAX_CATALOG_MODELS
                && (matches!(read, CatalogRead::Refresh) || !models.is_empty())
        })
        .ok_or_else(no_usable_models)
}

fn catalog_too_large() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::InvalidState,
        "ChatGPT model catalog exceeds 4 MiB",
    )
}

pub(in crate::local_pool::profiles::codex) fn read_catalog_values(
    content: &[u8],
    require_compatible: bool,
) -> Result<Vec<Value>> {
    let read = CatalogRead::RequireModels;
    let models = take_catalog_models(&mut read_catalog_document(content, read)?, read)?;
    if require_compatible && !models.iter().all(codex_catalog_entry_is_compatible) {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "ChatGPT model catalog contains incompatible model entries",
        ));
    }
    Ok(models)
}

pub(super) fn normalize_model_catalog_values(models: Vec<Value>) -> Result<Vec<Value>> {
    if models.is_empty() || models.len() > MAX_CATALOG_MODELS {
        return Err(no_usable_models());
    }
    let mut seen = HashSet::new();
    let mut catalog_entries = models
        .into_iter()
        .filter(codex_catalog_entry_is_compatible)
        .filter(|catalog_entry| {
            model_slug(catalog_entry).is_some_and(|slug| seen.insert(slug.to_ascii_lowercase()))
        })
        .collect::<Vec<_>>();
    if catalog_entries.is_empty() {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "ChatGPT model catalog has no compatible models",
        ));
    }
    normalize_codex_catalog_priorities(&mut catalog_entries);
    Ok(catalog_entries)
}

pub(in crate::local_pool::profiles::codex) fn serialize_model_catalog(
    models: &[Value],
) -> Result<String> {
    if models.is_empty() {
        return Ok("{\"models\":[]}\n".into());
    }
    let document = BTreeMap::from([("models", models)]);
    let mut content = to_string_with_limit(&document, MAX_MODEL_CATALOG_BYTES - 1, true)
        .or_else(|error| {
            if error.is_io() {
                // Keep catalogs recoverable when only indentation exceeds the limit.
                to_string_with_limit(&document, MAX_MODEL_CATALOG_BYTES - 1, false)
            } else {
                Err(error)
            }
        })
        .map_err(|error| {
            if error.is_io() {
                catalog_too_large()
            } else {
                LocalPoolError::invalid_state(error)
            }
        })?;
    content.push('\n');
    Ok(content)
}

pub(in crate::local_pool::profiles::codex) fn build_managed_model_catalog(
    codex_home: &Path,
    user_catalog_path: Option<&str>,
    current_managed_catalog: Option<&[u8]>,
    catalog: CodexCatalog,
) -> Result<Vec<Value>> {
    prepare_managed_model_catalog(
        codex_home,
        user_catalog_path,
        current_managed_catalog,
        catalog,
        CatalogRead::RequireModels,
        bundled_codex_modes,
    )
}

pub(in crate::local_pool::profiles::codex) fn build_managed_model_catalog_for_refresh(
    codex_home: &Path,
    user_catalog_path: Option<&str>,
    current_managed_catalog: Option<&[u8]>,
    catalog: CodexCatalog,
) -> Result<String> {
    let models = prepare_managed_model_catalog(
        codex_home,
        user_catalog_path,
        current_managed_catalog,
        catalog,
        CatalogRead::Refresh,
        bundled_codex_modes,
    )?;
    serialize_model_catalog(&models)
}

#[cfg(test)]
pub(in crate::local_pool::profiles::codex) fn build_managed_model_catalog_with_bundled(
    codex_home: &Path,
    user_catalog_path: Option<&str>,
    current_managed_catalog: Option<&[u8]>,
    relay_catalog_json: &str,
    bundled: BTreeMap<String, Value>,
) -> Result<String> {
    let models = prepare_managed_model_catalog(
        codex_home,
        user_catalog_path,
        current_managed_catalog,
        CodexCatalog::from_fixture_json(relay_catalog_json)?,
        CatalogRead::RequireModels,
        || bundled,
    )?;
    serialize_model_catalog(&models)
}

fn prepare_managed_model_catalog(
    codex_home: &Path,
    user_catalog_path: Option<&str>,
    current_managed_catalog: Option<&[u8]>,
    catalog: CodexCatalog,
    read: CatalogRead,
    bundled: impl FnOnce() -> BTreeMap<String, Value>,
) -> Result<Vec<Value>> {
    let CodexCatalog {
        models: relay_models,
        token_limits,
        pool_projected,
        context_policies,
    } = catalog;
    if relay_models.is_empty() {
        return match read {
            CatalogRead::Refresh => Ok(relay_models),
            CatalogRead::RequireModels => Err(no_usable_models()),
        };
    }
    // An empty owned snapshot supplies no template on the next refresh.
    let managed_models = current_managed_catalog
        .map(|content| take_catalog_models(&mut read_catalog_document(content, read)?, read))
        .transpose()?
        .unwrap_or_default();
    let template = collect_native_catalog_template(codex_home, user_catalog_path, managed_models)?
        .unwrap_or_default();
    // A pool projection already applied the exact route and operator policy.
    // Reapplying bundled modes here could undo an explicit restriction.
    let bundled = if pool_projected {
        BTreeMap::new()
    } else {
        bundled()
    };
    // The managed provider is the Relay endpoint, so the catalog must contain
    // only models that its live pool exposes. Native/user catalog rows remain
    // untouched in their original profile and only supply a compatible template.
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut accepted = 0usize;
    for (index, relay_model) in relay_models.into_iter().enumerate() {
        let Some(slug) = model_slug(&relay_model) else {
            continue;
        };
        // Direct-source catalogs keep the provider's bare slug for Codex, so
        // the alias prefix alone cannot distinguish them from native rows.
        // The Relay catalog marker is the ownership boundary here.
        let relay_alias = slug.to_ascii_lowercase().starts_with("zenith/");
        let relay_managed = relay_alias
            || relay_model
                .get("comp_hash")
                .and_then(Value::as_str)
                .is_some_and(|hash| hash == CODEX_RELAY_CATALOG_HASH);
        let model_id = if relay_alias {
            let Some(decoded_model_id) = decode_codex_model_alias(slug) else {
                continue;
            };
            decoded_model_id
        } else {
            slug.to_string()
        };
        // The Relay catalog already applied the downgrade-id policy.
        if !codex_model_is_picker_eligible_for(&model_id, false) {
            continue;
        }
        accepted += 1;
        let context_window = relay_model
            .get("context_window")
            .and_then(Value::as_u64)
            .filter(|context_window| *context_window > 0);
        let priority = relay_model
            .get("priority")
            .and_then(Value::as_i64)
            .and_then(|priority_value| u64::try_from(priority_value).ok())
            .unwrap_or(DIRECT_SOURCE_FALLBACK_PRIORITY + index as u64);
        // A Relay-owned row may have come from a real upstream Codex catalog.
        // Preserve its strictly validated capability data (including arbitrary
        // reasoning levels) instead of inheriting anything from the native
        // template. Bare rows without the Relay marker are native rows.
        let mut catalog_entry = if codex_catalog_entry_is_compatible(&relay_model) {
            relay_model
        } else {
            let mut entry = relay_model
                .as_object()
                .and_then(|upstream| {
                    let normalize = if relay_managed {
                        normalize_upstream_codex_catalog_entry
                    } else {
                        normalize_native_codex_catalog_entry
                    };
                    normalize(upstream, &model_id, priority, context_window)
                })
                .unwrap_or_else(|| {
                    let mut fallback = routed_codex_catalog_entry(
                        Some(&template),
                        &model_id,
                        priority,
                        context_window.filter(|_| relay_managed),
                    );
                    // A malformed native row cannot borrow Relay's window.
                    if !relay_managed && let Some(fields) = fallback.as_object_mut() {
                        for field in [
                            "context_window",
                            "max_context_window",
                            "auto_compact_token_limit",
                            "effective_context_window_percent",
                        ] {
                            fields.remove(field);
                        }
                    }
                    fallback
                });
            if !relay_alias {
                entry["slug"] = Value::String(slug.to_owned());
            }
            for field in ["display_name", "description"] {
                if let Some(value) = relay_model.get(field).and_then(Value::as_str) {
                    entry[field] = Value::String(value.to_owned());
                }
            }
            entry
        };
        // Compatible rows may come from an older Relay or native cache. Only
        // the managed copy selects full Responses; source profiles stay intact.
        catalog_entry["use_responses_lite"] = Value::Bool(false);
        catalog_entry["comp_hash"] = Value::String(CODEX_RELAY_CATALOG_HASH.into());
        let key = zenith_relay_core::model_id_key(&model_id);
        if relay_managed && let Some(official) = bundled.get(&key) {
            apply_codex_ultra_from_official_model(&mut catalog_entry, official, &model_id);
        }
        if let Some(policies) = &context_policies
            && let Some(limits) = token_limits.get(&key)
        {
            // The per-model Short/Long choice applies only when the provider
            // published a long window for this exact row.
            let selected = policies.get(&key).copied().unwrap_or_default();
            apply_model_context(
                &mut catalog_entry,
                selected,
                limits.context,
                limits.input,
                limits.output,
            );
        }
        if let Some(slug) = model_slug(&catalog_entry)
            && seen.insert(slug.to_ascii_lowercase())
        {
            models.push(catalog_entry);
        }
    }
    if accepted == 0 {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "pool has no compatible text models",
        ));
    }
    normalize_model_catalog_values(models)
}

#[cfg(test)]
#[test]
fn managed_pool_keeps_only_projected_modes_without_reopening_bundled_catalog() {
    use serde_json::json;

    let home = crate::files::test_temp_root("codex-pool-modes");
    let mut row = routed_codex_catalog_entry(None, "gpt-6.3-astra", 1_000, None);
    row["slug"] = json!("gpt-6.3-astra");
    row["display_name"] = json!("6.3 Astra");
    row["default_reasoning_level"] = json!("max");
    row["supported_reasoning_levels"] = json!([{"effort":"max","description":"Maximum"}]);
    let encoded = serde_json::to_vec(&json!({"models":[row]})).unwrap();
    let mut opened_bundle = false;
    let models = prepare_managed_model_catalog(
        &home,
        None,
        None,
        CodexCatalog::from_gateway_response(&encoded).unwrap(),
        CatalogRead::RequireModels,
        || {
            opened_bundle = true;
            BTreeMap::new()
        },
    )
    .unwrap();
    assert!(!opened_bundle);
    assert_eq!(models[0]["display_name"], row["display_name"]);
    assert_eq!(models[0]["slug"], row["slug"]);
    assert_eq!(
        models[0]["supported_reasoning_levels"],
        row["supported_reasoning_levels"]
    );

    let old = serialize_model_catalog(&models).unwrap();
    row["display_name"] = json!("GPT-6.3 Astra");
    row["multi_agent_version"] = json!("v2");
    row["supported_reasoning_levels"] = json!([
        {"effort":"max","description":"Maximum"},
        {"effort":"ultra","description":"Ultra (agents)"},
        {"effort":"persistent","description":"Persistent"}
    ]);
    let encoded = serde_json::to_vec(&json!({"models":[row]})).unwrap();
    let updated = build_managed_model_catalog_for_refresh(
        &home,
        None,
        Some(old.as_bytes()),
        CodexCatalog::from_gateway_response(&encoded).unwrap(),
    )
    .unwrap();
    let refreshed = &serde_json::from_str::<Value>(&updated).unwrap()["models"][0];
    for field in [
        "display_name",
        "slug",
        "supported_reasoning_levels",
        "multi_agent_version",
        "default_reasoning_level",
    ] {
        assert_eq!(refreshed[field], row[field], "{field}");
    }
}
