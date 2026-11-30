use super::*;

#[tauri::command]
pub async fn create_local_source(
    input: CreateSourceInput,
    state: State<'_, DesktopState>,
) -> CommandResult<ProviderSourceRecord> {
    let _mutation = state.setup_guard().await;
    let source_id = format!("source_{}", Uuid::new_v4().simple());
    let secret_ref = format!("source:{source_id}");
    let proxy_id = source_connection::normalize_proxy_id(input.proxy_id)?;
    let proxy_url = source_connection::proxy_url(proxy_id.as_deref())?;
    let mut runtime_source = ProviderSource {
        id: source_id.clone(),
        name: input.name.trim().to_string(),
        base_url: input.base_url.trim().to_string(),
        api_key: input.api_key.trim().to_string(),
        wire_api: input.wire_api,
        models: input.models,
        proxy_url,
    };
    runtime_source.validate().map_err(core_error)?;
    source_connection::ensure_not_gateway_self_source(&state, &runtime_source.base_url)?;
    let manual_models = normalize_model_ids(&runtime_source.models);
    let mut protocol_config = SourceProtocolConfig::automatic(&runtime_source.base_url);
    let (discovery, last_test_status, last_error) = if manual_models.is_empty() {
        match discover_source_with_protocol_config(
            &runtime_source,
            &input.protocol_bindings,
            &protocol_config,
        )
        .await
        {
            // An authenticated, valid empty catalog is a successful source
            // state. It remains editable and simply contributes zero routes
            // until a later refresh exposes models.
            Ok(discovery) => {
                let failure = discovery.failure_summary();
                let status = if failure.is_some() { "error" } else { "ok" };
                (discovery, status, failure)
            }
            Err(error) => {
                let error = core_error(error);
                (
                    empty_source_discovery(&runtime_source, &input.protocol_bindings)?,
                    "error",
                    Some(error.message),
                )
            }
        }
    } else {
        // A manual catalog is an explicit operator assertion for providers
        // that do not expose GET /models. Protocol bindings still go through
        // the same validation as an automatically discovered catalog.
        let protocol_bindings = protocol_config
            .resolve(
                &runtime_source.base_url,
                &manual_models,
                &input.protocol_bindings,
                runtime_source.wire_api,
            )
            .map_err(LocalPoolError::invalid_state)?;
        (
            SourceDiscovery {
                models: manual_models,
                protocol_bindings,
                resolved_base_url: None,
                detected_model_prices: BTreeMap::new(),
                capabilities: Vec::new(),
                ..Default::default()
            },
            "manual",
            None,
        )
    };
    let mut protocol_bindings = Vec::new();
    let mut detected_model_prices = BTreeMap::new();
    discovery.apply_catalog(
        &mut runtime_source.base_url,
        &mut runtime_source.models,
        &mut protocol_bindings,
        &mut protocol_config,
        &mut detected_model_prices,
    );
    let mut created_source = ProviderSourceRecord {
        id: source_id,
        name: runtime_source.name,
        enabled: true,
        in_pool: false,
        draining: input.draining,
        base_url: runtime_source.base_url,
        secret_ref,
        pricing_provider: normalize_pricing_identity(input.pricing_provider)?,
        official_provider_family: normalize_pricing_identity(input.official_provider_family)?,
        wire_api: runtime_source.wire_api,
        protocol_bindings,
        protocol_config,
        models: runtime_source.models,
        proxy_id,
        allowed_models: input.allowed_models,
        excluded_models: input.excluded_models,
        priority: input.priority,
        weight: input.weight,
        recovery_delay_seconds: input.recovery_delay_seconds,
        model_price_overrides: input.model_price_overrides,
        detected_model_prices,
        last_used_at: None,
        last_test_at: Some(Utc::now().to_rfc3339()),
        last_test_status: Some(last_test_status.into()),
        last_error,
    };
    created_source.normalize();
    created_source
        .validate_protocol_bindings()
        .map_err(|error| LocalPoolError::new(ErrorCode::InvalidState, error))?;
    source_connection::save_source_key(
        &state,
        &created_source,
        &runtime_source.api_key,
        source_connection::SourceKeyChange::Create,
    )
    .await
    .map_err(LocalPoolError::from)?;
    Ok(created_source)
}

#[tauri::command]
pub async fn update_local_source(
    mut input: UpdateSourceInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let source_id = input.source_id.clone();
    let priorities = std::mem::take(&mut input.source_priorities);
    edit_source(&state, &source_id, &priorities, |updated| {
        apply_source_details(updated, input)?;
        source_connection::validate_record(&state, updated)
    })
    .await?;
    Ok(())
}

#[tauri::command]
pub async fn set_local_source_enabled(
    source_id: String,
    enabled: bool,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    edit_source(&state, &source_id, &BTreeMap::new(), |updated| {
        if enabled && !updated.enabled {
            source_connection::validate_record(&state, updated)?;
        }
        updated.enabled = enabled;
        Ok(())
    })
    .await?;
    Ok(())
}

pub(super) fn apply_source_details(
    source: &mut ProviderSourceRecord,
    input: UpdateSourceInput,
) -> LocalResult<()> {
    let base_url_changed = input.base_url.trim() != source.base_url;
    if base_url_changed || input.wire_api != source.wire_api {
        source.detected_model_prices.clear();
    }
    if base_url_changed {
        source.protocol_config.invalidate(&input.base_url);
    }
    if let Some(proxy_id) = input.proxy_id {
        source.proxy_id = source_connection::normalize_proxy_id(proxy_id)?;
    }
    source.pricing_provider =
        normalize_pricing_identity(input.pricing_provider.or(source.pricing_provider.take()))?;
    source.official_provider_family = normalize_pricing_identity(
        input
            .official_provider_family
            .or(source.official_provider_family.take()),
    )?;
    source.name = input.name;
    source.draining = input.draining;
    source.base_url = input.base_url;
    source.wire_api = input.wire_api;
    if let Some(bindings) = input.protocol_bindings {
        source.protocol_bindings = bindings;
    }
    source.models = input.models;
    source.allowed_models = input.allowed_models;
    source.excluded_models = input.excluded_models;
    source.priority = input.priority;
    source.weight = input.weight;
    source.recovery_delay_seconds = input.recovery_delay_seconds;
    if let Some(prices) = input.model_price_overrides {
        source.model_price_overrides = prices;
    }
    source.normalize();
    Ok(())
}

#[tauri::command]
pub async fn delete_local_source(
    source_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    source_connection::delete_source(&state, &source_id).await?;
    Ok(())
}

#[tauri::command]
pub async fn rotate_local_source_key(
    source_id: String,
    api_key: String,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    let source_record = state
        .store()?
        .source(&source_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
    let api_key = api_key.trim().to_string();
    let proxy_url = source_connection::proxy_url(source_record.proxy_id.as_deref())?;
    let source = source_record.to_provider_source(api_key, proxy_url);
    source.validate().map_err(core_error)?;
    source_connection::ensure_not_gateway_self_source(&state, &source.base_url)?;
    let mut updated = source_record;
    updated.protocol_config.invalidate(&updated.base_url);
    source_connection::save_source_key(
        &state,
        &updated,
        &source.api_key,
        source_connection::SourceKeyChange::Rotate,
    )
    .await
    .map_err(LocalPoolError::from)?;
    Ok(())
}

pub(super) async fn edit_source(
    state: &DesktopState,
    source_id: &str,
    priorities: &BTreeMap<String, i32>,
    prepare: impl FnOnce(&mut ProviderSourceRecord) -> LocalResult<()>,
) -> LocalResult<()> {
    let mutation = state.setup_guard().await;
    let previous = state
        .store()?
        .source(source_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
    let mut updated = previous.clone();
    prepare(&mut updated)?;
    let effects = SourceEditEffects::between(&previous, &updated);
    let edit = state.store()?.prepare_source_edit(updated, priorities)?;
    let _dispatch_fences = if effects.fence_dispatch {
        source_connection::fence_source_dispatch(state, source_id).await
    } else {
        Vec::new()
    };
    let Some(saved) = state.store()?.save_source_edit(edit)? else {
        return Ok(());
    };
    let policies_applied = !effects.transport_changed
        && apply_source_policies_if_running(state, &saved.previous, &saved.updated).await;
    let updated_in_place = policies_applied
        && refresh_local_gateway_key_scope_if_running(state)
            .await
            .unwrap_or(false);
    if !updated_in_place {
        restart_or_rollback(state, || state.store()?.rollback_source_edit(saved)).await?;
    }
    drop(mutation);
    if updated_in_place && effects.catalog_visibility_changed {
        queue_active_client_catalog_refresh(state);
    }
    Ok(())
}
