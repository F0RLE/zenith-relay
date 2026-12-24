use super::observations::{SourceRead, SourceReadHints};
use super::{
    ModelEndpointCapability, ProviderSource, SourceAdapter, SourceConnector, SourceProtocolBinding,
    SourceProtocolBindingKey, SourceProtocolConfig, capabilities::catalog_capabilities,
    service_protocol,
};
use crate::scheduler::refresh::http::ManagementHttpScope;
use crate::{ApiModelPriceOverride, Result};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

mod apply;
mod fetch;
mod issue;
mod pages;
mod pricing;
mod routers;

pub use issue::SourceCatalogIssue;
use pricing::detected_model_price;

pub async fn discover_source_models(source: &ProviderSource) -> Result<Vec<String>> {
    discover_source_models_for_protocol_bindings(source, &[]).await
}

/// Hosted qualification supplies a pinned client. Return observed IDs only, never
/// a declared allow-list or a previous snapshot when a read fails.
pub async fn observed_hosted_models(
    client: &reqwest::Client,
    source: &ProviderSource,
) -> Result<Vec<String>> {
    observed_hosted_models_via(client, source, None).await
}

pub async fn observed_hosted_models_via(
    client: &reqwest::Client,
    source: &ProviderSource,
    transport: Option<std::sync::Arc<dyn crate::transport::HostedTransport>>,
) -> Result<Vec<String>> {
    Ok(observed_hosted_catalog_via(client, source, transport)
        .await?
        .models)
}

/// Read the complete pinned route once. Hosted model IDs and their price keys
/// are case-sensitive. This is catalog evidence, never a generation grant.
pub async fn observed_hosted_catalog_via(
    client: &reqwest::Client,
    source: &ProviderSource,
    transport: Option<std::sync::Arc<dyn crate::transport::HostedTransport>>,
) -> Result<SourceDiscovery> {
    source.validate()?;
    let bindings = [SourceProtocolBinding::legacy(source.wire_api, &[])];
    let connector = SourceConnector::new(source, &bindings)?
        .with_messages_version(crate::protocol::message_threads::VERSION);
    let mut read = fetch::discover_protocol_bindings_with_client(
        client,
        &connector,
        &BTreeMap::new(),
        &SourceReadHints::default(),
        &transport
            .map(ManagementHttpScope::hosted)
            .unwrap_or_default(),
        str::to_owned,
    )
    .await?;
    if !read.failures.is_empty() || read.resolved_base_url.is_some() {
        return Err(crate::Error::Validation(
            "incomplete or changed catalog route".into(),
        ));
    }
    // Merge generic limits and native facts for the exact advertised endpoint.
    // Do not synthesize Desktop address hints, service profiles or manual pins.
    let mut endpoints = BTreeMap::new();
    for row in read.capabilities {
        let key = (row.model_id.clone(), row.upstream_wire_api);
        endpoints
            .entry(key)
            .and_modify(|current: &mut ModelEndpointCapability| current.merge_observation(&row))
            .or_insert(row);
    }
    if matches!(
        crate::providers::partner::bearer(&source.api_key),
        Some((crate::providers::partner::Provider::Copilot, _))
    ) {
        // Hosted already fixed an origin and a single wire at approval.
        // Never advertise a model seen only on a sibling wire or account.
        let wire = source.wire_api;
        let supports = |id: &String| match endpoints.get(&(id.clone(), wire)).map(|c| c.status) {
            None | Some(crate::CapabilityStatus::Unknown) => {
                wire == crate::WireApi::ChatCompletions
            }
            Some(status) => status.available(),
        };
        read.models.retain(supports);
        for binding in &mut read.protocol_bindings {
            binding.model_ids.retain(supports);
        }
        read.detected_model_prices.retain(|id, _| supports(id));
        let approved: HashSet<_> = read.models.iter().collect();
        endpoints.retain(|(id, protocol), _| *protocol == wire && approved.contains(id));
    }
    read.capabilities = endpoints.into_values().collect();
    Ok(read)
}

/// Discovers a source catalog using each explicitly configured binding.
/// Authentication and the discovery endpoint follow the binding's upstream
/// protocol. No request body or response format is adapted during discovery.
pub async fn discover_source_models_for_protocol_bindings(
    source: &ProviderSource,
    protocol_bindings: &[SourceProtocolBinding],
) -> Result<Vec<String>> {
    discover_source_models_and_protocol_bindings(source, protocol_bindings)
        .await
        .map(|discovery| discovery.models_with_previous(&source.models))
}

/// The result of binding-aware model discovery.
///
/// `models` is the de-duplicated union in upstream response order. Each
/// `protocol_bindings` entry normally contains the models advertised for that
/// binding after its explicit allow-list is applied. A successful automatic
/// source-wide binding is preserved with an empty `model_ids`; `models` still
/// holds its current discovered catalog. A successful `/models` response is
/// catalog evidence, not a completion capability probe. Runtime routes are
/// resolved automatically from the catalog and protocol hints. A valid empty
/// response is still success and is represented by a binding with
/// an empty `model_ids` list.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceDiscovery {
    pub models: Vec<String>,
    pub protocol_bindings: Vec<SourceProtocolBinding>,
    /// A provider may expose its OpenAI-compatible catalog below `/v1` even
    /// when the user entered only the host root. This is set only after the
    /// root request returned 404 and the `/v1` retry succeeded.
    pub resolved_base_url: Option<String>,
    /// Complete token prices declared by the source model catalog. These are
    /// refreshed with discovery and never replace a user-configured override.
    pub detected_model_prices: BTreeMap<String, ApiModelPriceOverride>,
    pub capabilities: Vec<ModelEndpointCapability>,
    /// Complete raw inventory by upstream protocol, retained only when another
    /// binding failed. Binding allow-lists do not narrow these observations.
    pub catalog_models: BTreeMap<super::WireApi, Vec<String>>,
    pub failures: Vec<SourceCatalogFailure>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceCatalogFailure {
    pub binding: SourceProtocolBinding,
    pub issue: SourceCatalogIssue,
    /// Safe classification only; request URLs, headers and bodies stay private.
    pub message: String,
}

impl SourceCatalogFailure {
    fn new(binding: &SourceProtocolBinding, error: &crate::Error) -> Self {
        Self {
            binding: binding.clone(),
            issue: SourceCatalogIssue::from_error(error),
            message: match error {
                crate::Error::Validation(_) => "source protocol configuration is invalid".into(),
                _ => error.to_string(),
            },
        }
    }
}

/// Stored fields replaced by [`SourceDiscovery::apply_catalog`].
/// Operator policy, secrets, and membership stay outside this comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceCatalogEvidence<'a> {
    pub base_url: &'a str,
    pub models: &'a [String],
    pub protocol_bindings: &'a [SourceProtocolBinding],
    pub protocol_config: &'a SourceProtocolConfig,
    pub detected_model_prices: &'a BTreeMap<String, ApiModelPriceOverride>,
}

/// A host record can expose the catalog fields written by discovery.
pub trait SourceCatalogRecord {
    fn catalog_evidence(&self) -> SourceCatalogEvidence<'_>;
}

impl SourceCatalogRecord for SourceCatalogEvidence<'_> {
    fn catalog_evidence(&self) -> SourceCatalogEvidence<'_> {
        *self
    }
}

/// Whether discovery replaced any stored catalog field.
pub fn source_catalog_changed<T: SourceCatalogRecord + ?Sized>(
    previous_catalog: &T,
    updated_source: &T,
) -> bool {
    previous_catalog.catalog_evidence() != updated_source.catalog_evidence()
}

/// Catalog refresh is read-only at the provider: it never sends a generation.
pub async fn discover_source_with_protocol_config(
    source: &ProviderSource,
    bindings: &[SourceProtocolBinding],
    config: &SourceProtocolConfig,
) -> Result<SourceDiscovery> {
    discover_source_with_protocol_config_with_scope(
        source,
        bindings,
        config,
        ManagementHttpScope::default(),
    )
    .await
}

pub async fn discover_source_with_protocol_config_with_scope(
    source: &ProviderSource,
    bindings: &[SourceProtocolBinding],
    config: &SourceProtocolConfig,
    scope: ManagementHttpScope,
) -> Result<SourceDiscovery> {
    read_source_models_with_scope(source, bindings, config, scope)
        .await
        .read_value
}

pub async fn read_source_models(
    source: &ProviderSource,
    bindings: &[SourceProtocolBinding],
    config: &SourceProtocolConfig,
) -> SourceRead<Result<SourceDiscovery>> {
    read_source_models_with_scope(source, bindings, config, ManagementHttpScope::default()).await
}

pub async fn read_source_models_with_scope(
    source: &ProviderSource,
    bindings: &[SourceProtocolBinding],
    config: &SourceProtocolConfig,
    scope: ManagementHttpScope,
) -> SourceRead<Result<SourceDiscovery>> {
    let hints = SourceReadHints::default();
    let mut catalog_source = source.clone();
    let pinned = config.pinned_upstream(&source.base_url);
    catalog_source.wire_api = pinned
        .or_else(|| service_protocol(&source.base_url))
        .unwrap_or(source.wire_api);
    let pinned_bindings;
    let bindings = if let Some(protocol) = pinned {
        pinned_bindings = bindings
            .iter()
            .filter(|binding| binding.upstream_protocol().wire_api() == protocol)
            .cloned()
            .collect::<Vec<_>>();
        pinned_bindings.as_slice()
    } else {
        bindings
    };
    let discovery_result = read_bindings(&catalog_source, bindings, &hints, &scope).await;
    SourceRead {
        read_value: discovery_result,
        retry_after_ms: hints.delay(),
    }
}

/// Discovers models independently for every configured binding.
///
/// Providers sometimes expose different model catalogs (and even different
/// credentials) on their Responses, Chat Completions, and Messages endpoints.
/// Discovery must therefore never reuse the first successful response for the
/// remaining bindings. A configured non-empty `model_ids` list is a strict
/// allow-list for that binding, except that a single legacy list equal to the
/// prior source catalog, or the native Responses remainder beside an explicit
/// Responses bridge, is recognized as an automatic source-wide route. An empty
/// single binding also uses the catalog returned under that binding's
/// authentication. The function succeeds when at least one binding returns a
/// valid catalog response, even when that catalog is empty; it fails only when
/// every binding request fails or is malformed.
/// Every page of a binding must succeed before its inventory, prices, or
/// endpoint evidence can contribute to the discovery result.
pub async fn discover_source_models_and_protocol_bindings(
    source: &ProviderSource,
    protocol_bindings: &[SourceProtocolBinding],
) -> Result<SourceDiscovery> {
    read_bindings(
        source,
        protocol_bindings,
        &SourceReadHints::default(),
        &ManagementHttpScope::default(),
    )
    .await
}

async fn read_bindings(
    source: &ProviderSource,
    protocol_bindings: &[SourceProtocolBinding],
    hints: &SourceReadHints,
    scope: &ManagementHttpScope,
) -> Result<SourceDiscovery> {
    let connector = SourceConnector::from_configured_bindings(source, protocol_bindings)?;
    let model_filters = catalog_model_filters(
        protocol_bindings,
        connector.protocol_bindings(),
        &source.models,
    );
    let client = connector.management_client(Duration::from_secs(10), pages::CATALOG_TIMEOUT)?;
    let mut discovery = fetch::discover_protocol_bindings_with_client(
        &client,
        &connector,
        &model_filters,
        hints,
        scope,
        crate::model_id_key,
    )
    .await?;
    if let [binding] = connector.protocol_bindings()
        && matches!(
            model_filters.get(&binding.key()),
            Some(CatalogModelFilter::Automatic(_))
        )
        && let Some(binding) = discovery.protocol_bindings.first_mut()
    {
        binding.model_ids.clear();
    }
    Ok(discovery)
}

enum CatalogModelFilter {
    Explicit(HashSet<String>),
    Automatic(HashSet<String>),
}

impl CatalogModelFilter {
    fn includes(&self, model_key: &str) -> bool {
        match self {
            Self::Explicit(allowed) => allowed.contains(model_key),
            Self::Automatic(claimed) => !claimed.contains(model_key),
        }
    }
}

/// Decide once which routes follow the live catalog and which retain an allow-list.
fn catalog_model_filters(
    configured_bindings: &[SourceProtocolBinding],
    bindings: &[SourceProtocolBinding],
    source_models: &[String],
) -> BTreeMap<SourceProtocolBindingKey, CatalogModelFilter> {
    let Some(first) = bindings.first() else {
        return BTreeMap::new();
    };
    let legacy_automatic =
        || BTreeMap::from([(first.key(), CatalogModelFilter::Automatic(HashSet::new()))]);
    if configured_bindings.is_empty()
        || matches!(configured_bindings, [only] if only.model_ids.is_empty())
    {
        return legacy_automatic();
    }

    let source_keys = catalog_model_keys(source_models);
    if let [only] = configured_bindings
        && !source_keys.is_empty()
        && catalog_model_keys(&only.model_ids) == source_keys
    {
        return legacy_automatic();
    }

    let mut filters = BTreeMap::new();
    for binding in bindings {
        let key = binding.key();
        if binding.adapter == SourceAdapter::Native && !binding.model_ids.is_empty() {
            let claimed = catalog_model_keys(
                bindings
                    .iter()
                    .filter(|other| other.wire_api == binding.wire_api && other.key() != key)
                    .flat_map(|other| &other.model_ids),
            );
            // Normalized bindings contain distinct known keys when the source
            // has a saved catalog. Match its exact unclaimed remainder.
            if source_keys.difference(&claimed).count() == binding.model_ids.len()
                && binding
                    .model_ids
                    .iter()
                    .all(|model| !claimed.contains(&crate::model_id_key(model)))
            {
                filters.insert(key, CatalogModelFilter::Automatic(claimed));
                continue;
            }
        }
        if let Some(configured) = configured_bindings
            .iter()
            .find(|configured| configured.key() == key)
        {
            let allowed = catalog_model_keys(&configured.model_ids);
            if !allowed.is_empty() {
                filters.insert(key, CatalogModelFilter::Explicit(allowed));
            }
        }
    }
    filters
}

fn catalog_model_keys<'a>(models: impl IntoIterator<Item = &'a String>) -> HashSet<String> {
    models
        .into_iter()
        .map(|model| crate::model_id_key(model))
        .filter(|key| !key.is_empty())
        .collect()
}

#[cfg(test)]
mod tests;
