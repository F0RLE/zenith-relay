use super::{
    CatalogModelFilter, SourceCatalogFailure, SourceConnector, SourceDiscovery,
    SourceProtocolBinding, SourceProtocolBindingKey, SourceReadHints, detected_model_price,
    pages::{CATALOG_TIMEOUT, read_binding_catalog},
    pricing::merge_route_model_price,
};
use crate::scheduler::refresh::http::ManagementHttpScope;
use crate::{ApiModelPriceOverride, Error, Result, UpstreamProtocol};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(crate) async fn discover_models_with_client(
    client: &reqwest::Client,
    source: &SourceConnector,
    bindings: &[SourceProtocolBinding],
) -> Result<Vec<String>> {
    // GatewayRuntime only retains normalized bindings, so it cannot tell a
    // legacy expanded model list from an explicit per-protocol allow-list.
    // Keep this compatibility helper broad; management paths use the public
    // discovery API above and retain that distinction.
    let discovery = discover_protocol_bindings_with_client(
        client,
        source,
        bindings,
        &BTreeMap::new(),
        &SourceReadHints::default(),
        &ManagementHttpScope::default(),
    )
    .await?;
    if discovery.failures.is_empty() {
        return Ok(discovery.models);
    }
    let mut seen = BTreeSet::new();
    let previous = bindings
        .iter()
        .flat_map(|binding| &binding.model_ids)
        .filter(|model| seen.insert(crate::model_id_key(model)))
        .cloned()
        .collect::<Vec<_>>();
    Ok(discovery.models_with_previous(&previous))
}

pub(super) async fn discover_protocol_bindings_with_client(
    client: &reqwest::Client,
    source: &SourceConnector,
    bindings: &[SourceProtocolBinding],
    model_filters: &BTreeMap<SourceProtocolBindingKey, CatalogModelFilter>,
    hints: &SourceReadHints,
    scope: &ManagementHttpScope,
) -> Result<SourceDiscovery> {
    let mut last_error = None;
    let mut connector = source.clone();
    let mut resolved_base_url = None;
    let mut discovered_models = Vec::new();
    let mut discovered_model_keys = HashSet::new();
    let mut discovered_bindings = Vec::new();
    let mut detected_model_prices = BTreeMap::new();
    let mut conflicting_model_prices = HashSet::new();
    let mut capabilities = Vec::new();
    let mut reads = Vec::new();
    let mut remaining_budgets = Vec::<std::time::Duration>::new();
    for (index, binding) in bindings.iter().enumerate() {
        let started = tokio::time::Instant::now();
        let mut result =
            read_binding_catalog(client, &connector, binding, bindings, hints, scope).await;
        let remaining = CATALOG_TIMEOUT.saturating_sub(started.elapsed());
        if let Ok(catalog) = &mut result
            && let Some(resolved) = catalog.resolved_connector.take()
        {
            resolved_base_url = Some(resolved.base_url.as_str().trim_end_matches('/').to_string());
            connector = resolved;
            // A source has one base URL. Re-read earlier catalogs at the
            // resolved root instead of mixing evidence from different paths.
            for ((previous, read), &budget) in bindings[..index]
                .iter()
                .zip(&mut reads)
                .zip(&remaining_budgets)
            {
                *read = if budget.is_zero() {
                    Err(Error::ManagementHttpUnavailable)
                } else {
                    tokio::time::timeout(
                        budget,
                        read_binding_catalog(client, &connector, previous, bindings, hints, scope),
                    )
                    .await
                    .unwrap_or(Err(Error::ManagementHttpUnavailable))
                };
            }
        }
        reads.push(result);
        remaining_budgets.push(remaining);
    }
    if resolved_base_url.is_some() && reads.iter().any(Result::is_err) {
        return Err(reads
            .into_iter()
            .rev()
            .find_map(Result::err)
            .unwrap_or(Error::ManagementHttpUnavailable));
    }
    let partial = reads.iter().any(Result::is_err);
    let mut failures = Vec::new();
    let mut catalog_models = BTreeMap::<_, Vec<String>>::new();
    for (binding, read) in bindings.iter().zip(reads) {
        let catalog = match read {
            Ok(catalog) => catalog,
            Err(error) => {
                failures.push(SourceCatalogFailure::new(binding, &error));
                last_error = Some(error);
                continue;
            }
        };
        let mut raw_inventory = partial.then(|| {
            catalog_models
                .entry(binding.upstream_protocol().wire_api())
                .or_default()
        });
        let filter = model_filters.get(&binding.key());
        capabilities.extend(catalog.capabilities);

        // Inventory and price metadata are independent of legacy route lists.
        let mut binding_models = Vec::new();
        let mut binding_keys = HashSet::new();
        for (model, price) in catalog.models {
            let model_key = crate::model_id_key(&model);
            if let Some(observed) = &mut raw_inventory {
                observed.push(model.clone());
            }
            if discovered_model_keys.insert(model_key.clone()) {
                discovered_models.push(model.clone());
            }
            if let Some(price) = price {
                record_discovered_model_price(
                    &mut detected_model_prices,
                    &mut conflicting_model_prices,
                    &model_key,
                    price,
                );
            }
            if filter.is_none_or(|filter| filter.includes(&model_key))
                && binding_keys.insert(model_key)
            {
                binding_models.push(model);
            }
        }

        discovered_bindings.push(SourceProtocolBinding {
            wire_api: binding.wire_api,
            adapter: binding.adapter,
            reasoning_mode: binding.reasoning_mode,
            cache_write_ttl: binding.cache_write_ttl,
            model_ids: binding_models,
        });
    }

    if discovered_bindings.is_empty() {
        return Err(last_error.unwrap_or(Error::InvalidUpstreamResponse(
            "source did not return a valid model catalog",
        )));
    }
    Ok(SourceDiscovery {
        models: discovered_models,
        protocol_bindings: discovered_bindings,
        detected_model_prices,
        resolved_base_url,
        capabilities,
        catalog_models,
        failures,
    })
}

fn record_discovered_model_price(
    detected_model_prices: &mut BTreeMap<String, ApiModelPriceOverride>,
    conflicting_model_prices: &mut HashSet<String>,
    model_key: &str,
    price: ApiModelPriceOverride,
) {
    if conflicting_model_prices.contains(model_key) {
        return;
    }
    match detected_model_prices.get_mut(model_key) {
        Some(existing) if *existing == price => {}
        Some(existing) => match merge_route_model_price(*existing, price) {
            Some(merged) => *existing = merged,
            None => {
                detected_model_prices.remove(model_key);
                conflicting_model_prices.insert(model_key.to_owned());
            }
        },
        None => {
            detected_model_prices.insert(model_key.to_owned(), price);
        }
    }
}

pub(super) fn parse_upstream_models(
    protocol: UpstreamProtocol,
    catalog_payload: &Value,
) -> Option<Vec<(String, Option<ApiModelPriceOverride>)>> {
    let model_records: &[Value] = match protocol {
        UpstreamProtocol::GeminiGenerateContent | UpstreamProtocol::GeminiInteractions => {
            match catalog_payload
                .get("models")
                .or_else(|| catalog_payload.get("data"))
            {
                Some(records) => records.as_array()?,
                None if catalog_payload
                    .as_object()?
                    .keys()
                    .all(|key| key == "nextPageToken") =>
                {
                    &[]
                }
                None => return None,
            }
        }
        UpstreamProtocol::Responses
        | UpstreamProtocol::ChatCompletions
        | UpstreamProtocol::Messages => catalog_payload
            .get("data")
            .or_else(|| catalog_payload.get("models"))?
            .as_array()?,
    };
    let mut seen_model_ids = HashSet::new();
    let mut models = Vec::new();
    for model_record in model_records {
        let raw_model_id = match protocol {
            UpstreamProtocol::GeminiGenerateContent | UpstreamProtocol::GeminiInteractions => {
                model_record.get("name").or_else(|| model_record.get("id"))
            }
            UpstreamProtocol::Responses
            | UpstreamProtocol::ChatCompletions
            | UpstreamProtocol::Messages => {
                model_record.get("id").or_else(|| model_record.get("name"))
            }
        }?
        .as_str()?
        .trim();
        let model_id = raw_model_id
            .strip_prefix("models/")
            .unwrap_or(raw_model_id)
            .trim();
        // A malformed row makes the snapshot incomplete. It must not turn
        // a failed refresh into a valid empty or partial inventory.
        if model_id.is_empty() {
            return None;
        }
        if protocol == UpstreamProtocol::GeminiGenerateContent
            && !model_record
                .get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .is_some_and(|methods| {
                    methods
                        .iter()
                        .any(|method| method.as_str() == Some("generateContent"))
                })
        {
            continue;
        }
        if seen_model_ids.insert(crate::model_id_key(model_id)) {
            models.push((model_id.to_string(), detected_model_price(model_record)));
        }
    }
    Some(models)
}
