use super::super::provider_state::RuntimeSourceExecutor;
use super::super::*;
use crate::SourceProtocolBinding;

impl GatewayRuntime {
    pub(crate) fn executor_route(
        &self,
        candidate_id: &str,
        model: &str,
        scope: &CandidateScope,
        allowed_protocols: &[WireApi],
        upstream_stream: bool,
    ) -> Option<ExecutorRoute> {
        self.executor_routes(
            candidate_id,
            model,
            scope,
            allowed_protocols,
            upstream_stream,
        )
        .into_iter()
        .next()
    }

    pub(crate) fn executor_routes(
        &self,
        candidate_id: &str,
        model: &str,
        scope: &CandidateScope,
        allowed_protocols: &[WireApi],
        upstream_stream: bool,
    ) -> Vec<ExecutorRoute> {
        if !self
            .lock_scheduler()
            .candidate(candidate_id)
            .is_some_and(|candidate| candidate.is_configured(model, allowed_protocols, scope))
        {
            return Vec::new();
        }
        self.executor_routes_for_configured_candidate(
            candidate_id,
            model,
            allowed_protocols,
            upstream_stream,
        )
    }

    pub(super) fn executor_routes_for_configured_candidate(
        &self,
        candidate_id: &str,
        model: &str,
        allowed_protocols: &[WireApi],
        upstream_stream: bool,
    ) -> Vec<ExecutorRoute> {
        // Images have a separate endpoint and dispatch lane.
        if is_image_model_id(model) {
            return Vec::new();
        }
        // The first protocol is the client's native wire API. It is first
        // because candidate_protocols returns it before cross-protocol
        // candidates, and single-protocol callers pass &[client].
        let client_wire_api = allowed_protocols
            .first()
            .copied()
            .unwrap_or(WireApi::Responses);
        if let Some(source) = self.source_state.candidate(candidate_id) {
            let catalog = self
                .provider_metadata
                .reference_catalog
                .as_ref()
                .map(|catalog| catalog.snapshot());
            let preferences = catalog
                .as_ref()
                .map(|catalog| catalog.protocol_preferences_for(model))
                .unwrap_or_default();
            let mut routes = source
                .connector
                .protocol_bindings()
                .iter()
                .filter(|binding| binding.wire_api == client_wire_api)
                .filter_map(|binding| {
                    self.source_executor_route(source, binding, model, upstream_stream)
                })
                .collect::<Vec<_>>();
            // The source graph already resolved protocol membership. A live
            // reference refresh can rank routes, not silently revoke them.
            routes.sort_by_key(|route| {
                let upstream = route
                    .adapter
                    .upstream_protocol(route.client_wire_api)
                    .wire_api();
                (
                    !route.adapter.is_passthrough(),
                    preferences
                        .iter()
                        .position(|protocol| *protocol == upstream)
                        .unwrap_or(usize::MAX),
                    upstream,
                )
            });
            return routes;
        }
        let Some(account) = self.account_state.executors.get(candidate_id) else {
            return Vec::new();
        };
        if account.images_only {
            return Vec::new();
        }
        let Some(source_model) = account.canonical_model(model) else {
            return Vec::new();
        };
        self.account_executor_route(account, source_model, client_wire_api)
            .into_iter()
            .collect()
    }

    pub(crate) fn image_executor_route(
        &self,
        candidate_id: &str,
        model: &str,
        scope: &CandidateScope,
        allowed_protocols: &[WireApi],
    ) -> Option<ExecutorRoute> {
        if !self
            .lock_scheduler()
            .candidate(candidate_id)
            .is_some_and(|candidate| candidate.is_configured(model, allowed_protocols, scope))
        {
            return None;
        }
        if let Some(source) = self.source_state.candidate(candidate_id) {
            return source
                .connector
                .protocol_bindings()
                .iter()
                .filter(|binding| {
                    binding.adapter.is_passthrough()
                        && allowed_protocols.contains(&binding.wire_api)
                })
                .find_map(|binding| self.source_executor_route(source, binding, model, false));
        }
        let account = self.account_state.executors.get(candidate_id)?;
        if !super::super::images::account_images_available(
            account.oauth_client_kind,
            crate::poison::read(&account.subscription_plan_type).as_deref(),
        ) {
            return None;
        }
        if !super::super::is_image_model_id(model) {
            return None;
        }
        self.account_executor_route(
            account,
            model.to_owned(),
            allowed_protocols
                .first()
                .copied()
                .unwrap_or(WireApi::Responses),
        )
    }

    fn source_executor_route(
        &self,
        source: &RuntimeSourceExecutor,
        binding: &SourceProtocolBinding,
        model: &str,
        upstream_stream: bool,
    ) -> Option<ExecutorRoute> {
        let connector = &source.connector;
        let source_model = binding.canonical_model(model)?;
        Some(ExecutorRoute {
            candidate_id: connector.id.clone(),
            source_id: connector.id.clone(),
            account_id: None,
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: None,
            siwc_socket_context: None,
            client_wire_api: binding.wire_api,
            adapter: binding.adapter,
            message_thread: None,
            reasoning_mode: binding.reasoning_mode,
            cache_write_ttl: binding.cache_write_ttl,
            service_tier: DefaultServiceTier::Standard,
            upstream_url: connector.endpoint_for_binding(binding, source_model, upstream_stream)?,
            upstream_headers: connector.protocol_headers_for_binding(binding),
            account_transport: AccountTransport::NativeResponses,
            client_transport: crate::UsageTransport::Http,
            source_model: source_model.to_owned(),
            route_capability: source.route_capability(binding, source_model).cloned(),
            half_open_probe: false,
            diagnostics_enabled: self.diagnostics_enabled(),
            basis_points_discovery: false,
            routing: None,
            cache_context_observation: None,
            cache_context_relay_prefix: 0..0,
        })
    }

    /// Resolve the transport for the already selected binding. Compaction can
    /// change streaming, but cannot select another protocol mid-request.
    pub(crate) fn set_route_streaming(&self, route: &mut ExecutorRoute, stream: bool) {
        if let Some(url) = self.source_route_endpoint(route, stream) {
            route.upstream_url = url;
        }
    }

    pub(in crate::runtime) fn source_route_endpoint(
        &self,
        route: &ExecutorRoute,
        stream: bool,
    ) -> Option<Url> {
        self.source_state
            .sources
            .get(&route.source_id)?
            .connector
            .endpoint(route.binding_key(), &route.source_model, stream)
    }

    fn account_executor_route(
        &self,
        account: &ChatGptAccountExecutor,
        source_model: String,
        wire_api: WireApi,
    ) -> Option<ExecutorRoute> {
        let adapter = SourceAdapter::between(wire_api, WireApi::Responses)?;
        let account_transport = if account.oauth_client_kind
            == crate::providers::chatgpt::OAuthClientKind::ExcelBps
        {
            AccountTransport::ExcelBasisPoints
        } else if account.oauth_client_kind == crate::providers::chatgpt::OAuthClientKind::Siwc {
            AccountTransport::Siwc
        } else {
            AccountTransport::NativeResponses
        };
        Some(ExecutorRoute {
            candidate_id: account.id.clone(),
            source_id: account.source_id.clone(),
            account_id: Some(account.id.clone()),
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: None,
            siwc_socket_context: None,
            client_wire_api: wire_api,
            adapter,
            message_thread: None,
            reasoning_mode: if adapter.is_passthrough() {
                MessagesReasoningMode::Disabled
            } else {
                MessagesReasoningMode::Adaptive
            },
            cache_write_ttl: CacheWriteTtl::Provider,
            service_tier: DefaultServiceTier::Standard,
            upstream_url: match account_transport {
                AccountTransport::NativeResponses | AccountTransport::Siwc => {
                    account.responses_url.clone()
                }
                AccountTransport::ExcelBasisPoints => account.basis_points_url.clone(),
            },
            upstream_headers: match account_transport {
                AccountTransport::NativeResponses | AccountTransport::Siwc => HeaderMap::new(),
                AccountTransport::ExcelBasisPoints => basis_points_headers(
                    &account.chatgpt_account_id,
                    account.chatgpt_user_id.as_deref(),
                    account.basis_points_headers.as_ref(),
                ),
            },
            account_transport,
            client_transport: crate::UsageTransport::Http,
            source_model,
            route_capability: None,
            half_open_probe: false,
            diagnostics_enabled: self.diagnostics_enabled(),
            basis_points_discovery: false,
            routing: None,
            cache_context_observation: None,
            cache_context_relay_prefix: 0..0,
        })
    }
}
