use crate::model_metadata::ModelMetadataCatalog;
use crate::runtime::basis_points_access::BasisPointsModelSnapshot;
use crate::runtime::{AuthenticatedKey, GatewayRuntime, UpstreamProtocolPolicy, is_image_model_id};
use crate::{CandidateScope, PoolScheduler, RuntimeCandidate, WireApi};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogView {
    Pool,
    AccountInventory,
}

struct CatalogVisibility<'a> {
    runtime: &'a GatewayRuntime,
    key: &'a AuthenticatedKey,
    protocols: &'a [WireApi],
    view: CatalogView,
    scope: CandidateScope,
    basis_points: BasisPointsModelSnapshot,
}

impl<'a> CatalogVisibility<'a> {
    fn new(
        runtime: &'a GatewayRuntime,
        key: &'a AuthenticatedKey,
        protocols: &'a [WireApi],
        view: CatalogView,
    ) -> Self {
        Self {
            runtime,
            key,
            protocols,
            view,
            scope: key.scope_snapshot(),
            // Credential guards must precede the scheduler lock.
            basis_points: runtime.basis_points_model_snapshot(),
        }
    }

    fn account_has_model(&self, candidate: &RuntimeCandidate, model: &str) -> bool {
        self.runtime
            .account_state
            .executors
            .get(&candidate.id)
            .is_some_and(|account| account.has_saved_model(model))
    }

    fn observe_route(
        &self,
        visible_in: &mut Option<CatalogView>,
        candidate: &RuntimeCandidate,
        model: &str,
    ) {
        if *visible_in == Some(self.view)
            || !self.basis_points.model_available(&candidate.id, model)
        {
            return;
        }
        *visible_in = Some(
            if self.view == CatalogView::AccountInventory
                && self.account_has_model(candidate, model)
            {
                CatalogView::AccountInventory
            } else {
                CatalogView::Pool
            },
        );
    }

    fn account_image_visible(
        &self,
        scheduler: &PoolScheduler,
        model: &str,
        visible_in: Option<CatalogView>,
    ) -> bool {
        // Native Images can execute saved IDs not advertised by that account.
        // An ID still needs a published route to appear in either catalog.
        self.view == CatalogView::AccountInventory
            && visible_in == Some(CatalogView::Pool)
            && is_image_model_id(model)
            && scheduler.candidates().any(|candidate| {
                self.account_has_model(candidate, model)
                    && candidate.is_catalog_visible(model, self.protocols, &self.scope)
            })
    }

    fn allows_upstream(&self, model: &str) -> bool {
        self.key.upstream_protocol == UpstreamProtocolPolicy::Auto
            || is_image_model_id(model)
            || !self
                .runtime
                .configured_executor_routes(self.key, model, self.protocols, false)
                .is_empty()
    }

    fn list(&self) -> Vec<String> {
        let runtime = self.runtime;
        let (mut models, account_models) = {
            let scheduler = runtime.lock_scheduler();
            let entries = crate::poison::mutex(&runtime.model_state.registry)
                .project_visible_models(
                    &scheduler,
                    &self.scope,
                    self.protocols,
                    |visibility, candidate, model| self.observe_route(visibility, candidate, model),
                );
            let mut account_models = HashSet::new();
            let mut models = Vec::with_capacity(entries.len());
            for (model, visible_in) in entries {
                if visible_in.is_none() || !runtime.catalog_model_allowed(self.key, &model) {
                    continue;
                }
                if visible_in == Some(CatalogView::AccountInventory)
                    || self.account_image_visible(&scheduler, &model, visible_in)
                {
                    account_models.insert(model.clone());
                }
                models.push(model);
            }
            (models, account_models)
        };
        models.retain(|model| self.allows_upstream(model));
        let order = crate::poison::mutex(&runtime.model_state.display_order);
        let catalog = runtime
            .reference_catalog_snapshot()
            .unwrap_or_else(|| Arc::new(ModelMetadataCatalog::empty()));
        catalog
            .merge_display_order(models, &order)
            .into_iter()
            // API source rows can be saved order anchors for the account view.
            .filter(|model| self.view == CatalogView::Pool || account_models.contains(model))
            .map(|model| match self.key.model_prefix.as_deref() {
                Some(prefix) => format!("{prefix}/{model}"),
                None => model,
            })
            .collect()
    }

    fn resolve(&self, requested: &str) -> Option<String> {
        self.runtime
            .requested_model_ids(self.key, requested)
            .find(|model| self.contains(model) && self.allows_upstream(model))
    }

    fn contains(&self, model: &str) -> bool {
        let scheduler = self.runtime.lock_scheduler();
        let mut visible_in = None;
        let found = crate::poison::mutex(&self.runtime.model_state.registry)
            .visible_model_candidates(&scheduler, &self.scope, self.protocols, model)
            .any(|candidate| {
                self.observe_route(&mut visible_in, candidate, model);
                visible_in == Some(self.view)
            });
        found || self.account_image_visible(&scheduler, model, visible_in)
    }
}

impl GatewayRuntime {
    pub(crate) fn visible_models(
        &self,
        key: &AuthenticatedKey,
        protocols: &[WireApi],
        _now_ms: u64,
    ) -> Vec<String> {
        CatalogVisibility::new(self, key, protocols, CatalogView::Pool).list()
    }

    pub(crate) fn visible_account_models(&self, key: &AuthenticatedKey) -> Vec<String> {
        CatalogVisibility::new(
            self,
            key,
            &[WireApi::Responses],
            CatalogView::AccountInventory,
        )
        .list()
    }

    pub(crate) fn resolve_visible_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        protocols: &[WireApi],
        _now_ms: u64,
    ) -> Option<String> {
        CatalogVisibility::new(self, key, protocols, CatalogView::Pool).resolve(model)
    }

    pub(crate) fn resolve_visible_account_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
    ) -> Option<String> {
        CatalogVisibility::new(
            self,
            key,
            &[WireApi::Responses],
            CatalogView::AccountInventory,
        )
        .resolve(model)
    }
}
