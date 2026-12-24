use super::*;

#[tauri::command]
pub fn local_key_connectors() -> Vec<zenith_relay_core::providers::keys::KeyEndpoint> {
    use zenith_relay_core::providers::keys::{KEY_ENDPOINTS, KeyAuthorization, VERTEX_ENDPOINT};
    let mut endpoints = KEY_ENDPOINTS.to_vec();
    endpoints.push(VERTEX_ENDPOINT);
    endpoints.retain_mut(|entry| {
        if require_sign_in(entry.connector).is_ok() {
            return true;
        }
        if !entry.authorization.contains(&KeyAuthorization::Key) {
            return false;
        }
        entry.authorization = &[KeyAuthorization::Key];
        true
    });
    endpoints
}

fn ensure_manual_key(
    access: Option<zenith_relay_core::providers::keys::KeyAccess>,
) -> LocalResult<()> {
    if access.is_some_and(|a| a.grant_expires_at_ms.is_some()) {
        return Err(LocalPoolError::invalid_state(
            "use the provider's sign-in method",
        ));
    }
    Ok(())
}

pub(super) fn check_proxy(id: &Option<String>, expected: &Option<String>) -> LocalResult<()> {
    if &source_connection::proxy_url(id.as_deref())? != expected {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "Proxy changed during sign-in",
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn create_local_source(
    input: CreateSourceInput,
    state: State<'_, DesktopState>,
) -> CommandResult<ProviderSourceRecord> {
    create_source(input, &state).await
}

pub(super) async fn create_source(
    input: CreateSourceInput,
    state: &DesktopState,
) -> CommandResult<ProviderSourceRecord> {
    ensure_manual_key(input.key_access)?;
    let proxy_id = source_connection::normalize_proxy_id(input.proxy_id)?;
    let proxy_url = source_connection::proxy_url(proxy_id.as_deref())?;
    let created_source = ProviderSourceRecord {
        key_access: input.key_access,
        purchase_cost_micro_usd: input.purchase_cost_micro_usd,
        draining: input.draining,
        pricing_provider: normalize_pricing_identity(input.pricing_provider)?,
        official_provider_family: normalize_pricing_identity(input.official_provider_family)?,
        models: input.models,
        protocol_bindings: input.protocol_bindings,
        proxy_id,
        allowed_models: input.allowed_models,
        excluded_models: input.excluded_models,
        priority: input.priority,
        weight: input.weight,
        recovery_delay_seconds: input.recovery_delay_seconds,
        model_price_overrides: input.model_price_overrides,
        ..ProviderSourceRecord::new(
            format!("source_{}", Uuid::new_v4().simple()),
            input.name.trim().to_string(),
            input.base_url.trim().to_string(),
            input.wire_api,
        )
    };
    let secret = zeroize::Zeroizing::new(input.api_key);
    let key = secret.trim();
    // Catalog discovery is network I/O. Do not block unrelated sign-ins,
    // removals, or quota publication while the provider is responding.
    let source = prepare_new(state, created_source, key, proxy_url.clone()).await?;
    let _mutation = state.setup_guard().await;
    check_proxy(&source.proxy_id, &proxy_url)?;
    save_new(state, source, key).await
}

pub(super) async fn prepare_new(
    state: &DesktopState,
    mut created_source: ProviderSourceRecord,
    key: &str,
    proxy_url: Option<String>,
) -> CommandResult<ProviderSourceRecord> {
    created_source.normalize();
    created_source
        .validate_price_overrides()
        .map_err(LocalPoolError::invalid_state)?;
    let runtime_source = created_source.to_provider_source(key.to_string(), proxy_url);
    source_connection::validate_key_access(&created_source, &runtime_source.api_key)?;
    source_connection::validate_subscription_slot(state.store()?.sources(), &created_source)?;
    source_connection::validate_connection(state, &runtime_source)?;
    if created_source.models.is_empty() {
        match discover_source_with_protocol_config(
            &runtime_source,
            &created_source.protocol_bindings,
            &created_source.protocol_config,
        )
        .await
        {
            Ok(discovery) => {
                created_source
                    .apply_discovered_catalog(&discovery)
                    .map_err(LocalPoolError::invalid_state)?;
            }
            Err(error) => {
                initialize_failed_source_catalog(&mut created_source, &error)?;
            }
        }
    } else {
        created_source
            .use_manual_catalog()
            .map_err(LocalPoolError::invalid_state)?;
    }
    Ok(created_source)
}

pub(super) async fn save_new(
    state: &DesktopState,
    created_source: ProviderSourceRecord,
    key: &str,
) -> CommandResult<ProviderSourceRecord> {
    source_connection::save_source_key(
        state,
        &created_source,
        key,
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
pub async fn bind_local_source_connector(
    source_id: String,
    key_access: zenith_relay_core::providers::keys::KeyAccess,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    bind_saved_key(&state, &source_id, key_access).await?;
    Ok(())
}

pub(in crate::local_pool) async fn bind_saved_key(
    state: &DesktopState,
    source_id: &str,
    access: zenith_relay_core::providers::keys::KeyAccess,
) -> LocalResult<()> {
    ensure_manual_key(Some(access))?;
    edit_source(state, source_id, &BTreeMap::new(), |updated| {
        if updated.key_access.is_some() {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source already has a credential binding",
            ));
        }
        updated.key_access = Some(access);
        updated.normalize();
        source_connection::validate_subscription_slot(state.store()?.sources(), updated)?;
        source_connection::validate_record(state, updated)
    })
    .await
}

#[tauri::command]
pub async fn set_local_subscription_reserve(
    source_id: String,
    reserve_basis_points: u16,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    edit_source(&state, &source_id, &BTreeMap::new(), |updated| {
        let Some(access) = updated
            .key_access
            .as_mut()
            .filter(|a| a.connector.subscription())
        else {
            return Err(LocalPoolError::invalid_state(
                "expected a subscription connection",
            ));
        };
        access.reserve_basis_points = reserve_basis_points;
        access.endpoint(&updated.base_url).map_err(core_error)?;
        Ok(())
    })
    .await?;
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubscriptionCost {
    Set {
        #[serde(rename = "microUsd")]
        micro_usd: u64,
    },
    Clear {},
}

#[tauri::command]
pub async fn set_local_subscription_cost(
    source_id: String,
    change: SubscriptionCost,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let cost = match change {
        SubscriptionCost::Set { micro_usd } => Some(micro_usd),
        SubscriptionCost::Clear {} => None,
    };
    let _mutation = state.setup_guard().await;
    state
        .store()?
        .set_source_subscription_cost(&source_id, cost)?;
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
    if base_url_changed && source.key_access.is_some() {
        return Err(LocalPoolError::invalid_state(
            "create a new connection to change the credential endpoint",
        ));
    }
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
    if let Some(groups) = input.group_protocol_overrides {
        if groups.len() > 256
            || groups.keys().any(|key| {
                key.trim().is_empty()
                    || key.len() > 128
                    || key != &key.trim().to_lowercase()
                    || key.chars().any(char::is_control)
            })
        {
            return Err(LocalPoolError::invalid_state(
                "invalid source protocol group",
            ));
        }
        source.protocol_config.group_overrides = groups;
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
    rotate_source_key(&state, source_record, api_key.trim()).await?;
    Ok(())
}

pub(super) async fn rotate_source_key(
    state: &DesktopState,
    source_record: ProviderSourceRecord,
    api_key: &str,
) -> CommandResult<ProviderSourceRecord> {
    ensure_manual_key(source_record.key_access)?;
    source_connection::validate_key_access(&source_record, api_key)?;
    let proxy_url = source_connection::proxy_url(source_record.proxy_id.as_deref())?;
    let source = source_record.to_provider_source(api_key.to_owned(), proxy_url);
    source_connection::validate_connection(state, &source)?;
    let mut updated = source_record;
    updated.protocol_config.invalidate(&updated.base_url);
    updated.normalize();
    source_connection::save_source_key(
        state,
        &updated,
        &source.api_key,
        source_connection::SourceKeyChange::Rotate,
    )
    .await
    .map_err(LocalPoolError::from)?;
    Ok(updated)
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
