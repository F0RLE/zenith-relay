use super::*;
use zenith_relay_core::{SourceProtocolResolution, model_id_key};

pub(in crate::local_pool::profiles::opencode) fn apply(
    config: &mut Map<String, Value>,
    base: &str,
    secret: &str,
    models: &[ModelSummary],
    transport: Option<OpenCodeTransport>,
) -> Result<Vec<String>, LocalPoolError> {
    let mut model_order = Vec::new();
    let mut groups = BTreeMap::<WireApi, Vec<ModelSummary>>::new();
    for model in models.iter().filter(|model| {
        model.enabled
            && model
                .protocol_routes
                .iter()
                .any(|route| supports_sdk(route.client_wire_api) && route.supports_streaming())
    }) {
        // Keep the old provider/model identifier while it is still a usable
        // route, but never let a converted route pin a model that has a native
        // one: the group's own protocol keeps provider semantics and billing.
        let has_native = WireApi::ALL
            .into_iter()
            .filter(|protocol| supports_sdk(*protocol))
            .any(|protocol| native(model, protocol));
        let previous_protocol = existing_protocol(config, &model.id, |protocol| {
            if has_native {
                native(model, protocol)
            } else {
                supports(model, protocol)
            }
        });
        model_order.push(model.id.clone());
        groups
            .entry(previous_protocol.unwrap_or_else(|| preferred(model)))
            .or_default()
            .push(model.clone());
    }
    let groups = GROUPS
        .iter()
        .map(|(protocol, _, _)| {
            let models = groups.remove(protocol).unwrap_or_default();
            let mut generated = provider(base, secret, &models, *protocol)?;
            if *protocol == WireApi::Responses
                && let Some(transport) = transport
            {
                configure_responses_transport(&mut generated, &models, transport);
            }
            Ok(generated)
        })
        .collect::<Result<Vec<_>, LocalPoolError>>()?;
    merge_groups(config, groups, false)?;
    Ok(model_order)
}

pub(in crate::local_pool::profiles::opencode) fn apply_source(
    config: &mut Map<String, Value>,
    source: &ProviderSourceRecord,
    secret: &str,
    metadata: &ModelMetadataCatalog,
    select_connection: bool,
) -> Result<Vec<String>, LocalPoolError> {
    let snapshot = source.resolved_protocol_snapshot(Some(metadata));
    let routes = snapshot.bindings.map_err(LocalPoolError::invalid_state)?;
    let mut endpoints = BTreeMap::<_, BTreeMap<_, _>>::new();
    for endpoint in &snapshot.config.capabilities {
        endpoints
            .entry(model_id_key(&endpoint.model_id))
            .or_default()
            .entry(endpoint.upstream_wire_api)
            .or_insert(endpoint);
    }
    let mut native_models = BTreeMap::<String, Vec<WireApi>>::new();
    for binding in routes.into_iter().filter(|binding| {
        binding.adapter == SourceAdapter::Native && supports_sdk(binding.wire_api)
    }) {
        for model in binding.model_ids {
            native_models
                .entry(model)
                .or_default()
                .push(binding.wire_api);
        }
    }
    let mut groups = BTreeMap::<WireApi, Map<String, Value>>::new();
    for (model, mut protocols) in native_models {
        let preferred = metadata
            .native_protocol_for(&model)
            .or_else(|| metadata.preferred_protocol_for(&model));
        // Keep binding order for equally preferred protocols.
        protocols.sort_by_key(|protocol| {
            if Some(*protocol) == preferred {
                0
            } else if *protocol == source.wire_api {
                1
            } else {
                2
            }
        });
        let reference = metadata.capabilities_for(&model);
        let endpoints = endpoints.get(&model_id_key(&model));
        if let Some((protocol, configured)) = protocols.into_iter().find_map(|protocol| {
            let endpoint = endpoints.and_then(|routes| routes.get(&protocol)).copied();
            direct_model_config(&model, &reference, protocol, endpoint)
                .map(|configured| (protocol, configured))
        }) {
            groups
                .entry(protocol)
                .or_default()
                .insert(model, configured);
        }
    }
    if select_connection && groups.is_empty() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "the source has no streaming models supported by OpenCode",
        ));
    }
    let model_order = metadata.order_model_ids(groups.values().flat_map(Map::keys));
    let generated_groups = GROUPS
        .into_iter()
        .map(|(protocol, _, _)| {
            provider_with_models(
                &source.base_url,
                secret,
                groups.remove(&protocol).unwrap_or_default(),
                protocol,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    merge_groups(config, generated_groups, select_connection)?;
    Ok(model_order)
}
