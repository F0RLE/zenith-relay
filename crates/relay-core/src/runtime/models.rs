//! Model visibility for one authenticated key.
//!
//! Route eligibility stays with the scheduler. This module only resolves the
//! names a key is allowed to see or send.
use super::*;
use crate::DefaultServiceTier;

mod policy;
mod visibility;
pub(super) use policy::RuntimeModelState;

impl GatewayRuntime {
    /// Resolve Desktop's reserved client namespace against configured model
    /// identities only. Callers still apply key scope, rules, visibility and
    /// route eligibility to the result. Never fall back to a raw provider model
    /// with an alias-shaped name: it could shadow a different model's route.
    fn desktop_requested_model<'a>(
        &self,
        key: &AuthenticatedKey,
        requested: &'a str,
    ) -> Option<std::borrow::Cow<'a, str>> {
        let requested = requested.trim();
        if !crate::catalog::is_claude_desktop_model_alias(requested) {
            return Some(std::borrow::Cow::Borrowed(requested));
        }
        let scheduler = self.lock_scheduler();
        let mut resolved: Option<String> = None;
        for model in scheduler
            .candidates()
            .flat_map(|candidate| &candidate.models)
        {
            let displayed = match key.model_prefix() {
                Some(prefix) => format!("{prefix}/{model}"),
                None => model.clone(),
            };
            if !crate::catalog::claude_desktop_model_alias_matches(requested, &displayed) {
                continue;
            }
            if let Some(previous) = &resolved {
                // A compact-hash collision must fail closed, never choose by pool order.
                if crate::model_id_key(previous) != crate::model_id_key(&displayed) {
                    return None;
                }
            } else {
                resolved = Some(displayed);
            }
        }
        resolved.map(std::borrow::Cow::Owned)
    }

    /// Resolve Desktop aliases before callers lock the scheduler, then try
    /// the literal ID before its Codex decoding.
    fn requested_model_ids<'a>(
        &'a self,
        key: &'a AuthenticatedKey,
        requested: &'a str,
    ) -> impl Iterator<Item = String> + 'a {
        self.desktop_requested_model(key, requested)
            .into_iter()
            .flat_map(move |requested| {
                let literal = self.resolve_model(key, requested.as_ref());
                let decoded = std::iter::once(requested).filter_map(move |requested| {
                    let model = decode_codex_model_alias(requested.as_ref())?;
                    self.resolve_model(key, &model)
                });
                literal.into_iter().chain(decoded)
            })
    }

    pub(crate) fn apply_model_context(
        &self,
        entry: &mut Value,
        model: &str,
        native: bool,
        native_card: bool,
        capabilities: &crate::model_metadata::ModelCapabilities,
    ) {
        let selected = crate::poison::mutex(&self.model_state.context_policies)
            .get(&crate::model_id_key(model))
            .copied()
            .unwrap_or_default();
        // A native account without an exact model card has no authoritative
        // context window. Keep the identity-only fallback untouched unless
        // the user explicitly selected a custom window for this model.
        if native && !native_card && !selected.is_custom() {
            return;
        }
        if !crate::catalog::context_policy::model_supports_text_context(
            model,
            None,
            &capabilities.output_modalities,
        ) {
            return;
        }
        if native {
            crate::catalog::context_policy::apply_native_model_context(
                entry,
                selected,
                capabilities.input_limit,
                capabilities.output_limit,
            );
        } else {
            crate::catalog::context_policy::apply_model_context(
                entry,
                selected,
                capabilities.context_limit,
                capabilities.input_limit,
                capabilities.output_limit,
            );
        }
    }

    pub(crate) fn resolve_model(&self, key: &AuthenticatedKey, model: &str) -> Option<String> {
        let requested_model_id = model.trim();
        if requested_model_id.is_empty() {
            return None;
        }
        let scoped_model_id = match key.model_prefix() {
            Some(prefix) => {
                strip_prefix_ignore_ascii_case(requested_model_id, &format!("{prefix}/"))?
            }
            None => requested_model_id,
        };
        self.catalog_model_allowed(key, scoped_model_id)
            .then(|| scoped_model_id.to_string())
    }

    fn catalog_model_allowed(&self, key: &AuthenticatedKey, model: &str) -> bool {
        !self.degraded_route_blocked(model) && key.allows_model(model) && self.model_enabled(model)
    }

    pub(super) fn model_enabled(&self, model: &str) -> bool {
        !crate::poison::read(&self.model_state.hidden_models).contains(&crate::model_id_key(model))
    }

    /// Catalog filtering applies to new conversations, not to a continuation
    /// whose exact route is still retained. Scope and model permissions remain
    /// authoritative, and admission still validates availability and features.
    pub(crate) fn resolve_retained_continuation_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        allowed_protocols: &[WireApi],
        request: &Value,
        now_ms: u64,
    ) -> Option<String> {
        let resolved = self.resolve_configured_model(key, model, allowed_protocols)?;
        self.configured_executor_routes_unfiltered(key, &resolved, allowed_protocols, false)
            .iter()
            .any(|route| {
                self.has_retained_continuation_route(route, &key.id, request, now_ms)
                    && self
                        .validate_continuation_route(route, &key.id, request, now_ms)
                        .is_ok()
            })
            .then_some(resolved)
    }

    /// Resolves a model that belongs to at least one configured route even
    /// when every such route is temporarily hidden by runtime health. This is
    /// deliberately narrower than `resolve_model`: unknown model ids must
    /// still fail admission instead of occupying a retry window.
    pub(crate) fn resolve_configured_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        allowed_protocols: &[WireApi],
    ) -> Option<String> {
        self.inspect_configured_model(key, model, allowed_protocols, |_, _, model| model)
    }

    /// Resolve and inspect route configuration against the same scheduler view.
    /// The callback must not re-lock the scheduler or read credential state.
    pub(super) fn inspect_configured_model<T>(
        &self,
        key: &AuthenticatedKey,
        requested: &str,
        allowed_protocols: &[WireApi],
        inspect: impl FnOnce(&PoolScheduler, CandidateScope, Option<String>) -> T,
    ) -> T {
        let mut models = self.requested_model_ids(key, requested);
        let scope = key.scope_snapshot();
        let scheduler = self.lock_scheduler();
        let model = models.find(|model| {
            scheduler
                .candidates()
                .any(|candidate| candidate.is_configured(model, allowed_protocols, &scope))
        });
        inspect(&scheduler, scope, model)
    }

    pub(crate) fn resolve_configured_account_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
    ) -> Option<String> {
        let mut models = self.requested_model_ids(key, model);
        let scope = key.scope_snapshot();
        let scheduler = self.lock_scheduler();
        models.find(|model| {
            self.configured_model_accounts(&scheduler, &scope, model)
                .next()
                .is_some()
        })
    }

    pub(crate) async fn codex_models_routes(
        &self,
        key: &AuthenticatedKey,
        now_ms: u64,
    ) -> Vec<(String, Url)> {
        if !key.upstream_protocol.allows(WireApi::Responses) {
            return Vec::new();
        }
        let scope = key.scope_snapshot();
        let routes = {
            let scheduler = self.lock_scheduler();
            self.account_state
                .executors
                .values()
                .filter_map(|account| {
                    let candidate = scheduler.candidate(&account.id)?;
                    let inventory = crate::poison::read(&account.model_inventory);
                    let visible_models = inventory
                        .configured_models
                        .iter()
                        .filter(|model| {
                            key.allows_model(model)
                                && self.model_enabled(model)
                                && candidate.is_catalog_visible(
                                    model,
                                    &[WireApi::Responses],
                                    &scope,
                                )
                        })
                        .count();
                    if visible_models == 0 {
                        return None;
                    }
                    if self.is_basis_points_account(&account.id) {
                        return Some((
                            account.id.clone(),
                            crate::providers::chatgpt::basis_points_access_url(
                                &account.basis_points_url,
                            )?,
                            visible_models,
                        ));
                    }
                    let mut url = account.responses_url.clone();
                    let mut segments = url.path_segments_mut().ok()?;
                    segments.pop_if_empty().pop().push("models");
                    drop(segments);
                    Some((account.id.clone(), url, visible_models))
                })
                .collect::<Vec<_>>()
        };
        let mut ranked = Vec::with_capacity(routes.len());
        for (account_id, url, visible_models) in routes {
            let Some(account) = self.account_state.executors.get(&account_id) else {
                continue;
            };
            let token_rank = account
                .token_authority
                .with_current_authorization(&account_id, |tokens, auth_state| {
                    if auth_state.requires_fresh_login() {
                        0
                    } else if tokens.is_access_usable(now_ms, account.refresh_skew_ms) {
                        2
                    } else {
                        u8::from(tokens.refresh_token().is_some())
                    }
                })
                .await
                .unwrap_or(0);
            ranked.push((account_id, url, visible_models, token_rank));
        }
        ranked.sort_by(|left, right| {
            right
                .3
                .cmp(&left.3)
                .then_with(|| right.2.cmp(&left.2))
                .then_with(|| left.0.cmp(&right.0))
        });
        ranked
            .into_iter()
            .map(|(account_id, url, _, _)| (account_id, url))
            .collect()
    }

    pub fn visible_models_for_secret(
        &self,
        secret: &str,
        allowed_protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<String> {
        let Some(key) = self.authenticate_secret(secret) else {
            return Vec::new();
        };
        self.visible_models(&key, allowed_protocols, now_ms)
    }

    /// Structural preflight for an internal, single-account Responses key.
    /// A cold BPS access cache is not a denial: the HTTP handler acquires
    /// current credential-bound permissions before reserving the actual send.
    pub fn account_text_ready_for_secret(
        &self,
        secret: &str,
        account_id: &str,
        model: &str,
        now_ms: u64,
    ) -> bool {
        let Some(key) = self.authenticate_secret(secret) else {
            return false;
        };
        let scope = key.scope_snapshot();
        !crate::is_image_model_id(model)
            && key.allows_client_protocol(WireApi::Responses)
            && scope
                .account_ids
                .as_ref()
                .is_some_and(|ids| ids.len() == 1 && ids.contains(account_id))
            && self
                .resolve_configured_model(&key, model, &[WireApi::Responses])
                .as_deref()
                == Some(model)
            && self
                .fresh_basis_points_access(account_id)
                .is_none_or(|access| access.model(model).is_some())
            && self
                .lock_scheduler()
                .account_text_ready(account_id, model, &scope, now_ms)
    }
}

impl GatewayRuntime {
    pub fn model_supports_service_tier(&self, model: &str, tier: DefaultServiceTier) -> bool {
        self.model_supported_service_tiers(model).contains(&tier)
    }

    pub(crate) fn model_supported_service_tiers(&self, model: &str) -> Vec<DefaultServiceTier> {
        self.service_tiers_for_model(model, || {
            let scope = CandidateScope::default();
            let candidate_ids = self
                .lock_scheduler()
                .candidates()
                .filter(|candidate| candidate.is_configured(model, &WireApi::ALL_NATIVE, &scope))
                .map(|candidate| candidate.id.clone())
                .collect::<Vec<_>>();
            candidate_ids
                .iter()
                .filter_map(|id| {
                    self.executor_route(id, model, &scope, &WireApi::ALL_NATIVE, false)
                })
                .collect()
        })
    }

    pub(crate) fn client_service_tiers(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        client: WireApi,
    ) -> Vec<DefaultServiceTier> {
        self.service_tiers_for_model(model, || {
            self.configured_executor_routes(key, model, &[client], false)
        })
    }

    pub(crate) fn account_service_tiers(
        &self,
        key: &AuthenticatedKey,
        model: &str,
    ) -> Vec<DefaultServiceTier> {
        self.service_tiers_for_model(model, || {
            let mut routes =
                self.configured_executor_routes(key, model, &[WireApi::Responses], false);
            routes.retain(|route| route.account_id.is_some());
            routes
        })
    }

    fn service_tiers_for_model(
        &self,
        model: &str,
        load_routes: impl FnOnce() -> Vec<ExecutorRoute>,
    ) -> Vec<DefaultServiceTier> {
        let mut tiers = crate::catalog::model_service_tiers(
            model,
            &self.model_capabilities(model).service_tiers,
        );
        // Standard is unconditional, so it doesn't require enumerating routes.
        if tiers
            .iter()
            .any(|tier| *tier != DefaultServiceTier::Standard)
        {
            let routes = load_routes();
            tiers.retain(|tier| {
                *tier == DefaultServiceTier::Standard
                    || routes
                        .iter()
                        .any(|route| Self::route_supports_service_tier(route, *tier))
            });
        }
        tiers
    }

    pub(crate) fn route_supports_service_tier(
        route: &ExecutorRoute,
        tier: DefaultServiceTier,
    ) -> bool {
        crate::catalog::transport_supports_service_tier(
            tier,
            route
                .adapter
                .upstream_protocol(route.client_wire_api)
                .wire_api(),
            route.account_transport == AccountTransport::ExcelBasisPoints,
            route
                .route_capability
                .as_ref()
                .and_then(|route| route.service_tiers.as_deref()),
        )
    }

    /// Applying a pool preference is a model policy. Retrying on another
    /// account or source never downgrades the selected mode.
    pub(crate) fn project_service_tier_for_model(
        &self,
        model: &str,
        requested: DefaultServiceTier,
    ) -> DefaultServiceTier {
        if self.model_supports_service_tier(model, requested) {
            requested
        } else {
            DefaultServiceTier::Standard
        }
    }
}
