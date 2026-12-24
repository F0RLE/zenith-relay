use crate::model_metadata::ModelCapabilities;
use crate::runtime::{AccountTransport, ExecutorRoute};
use crate::{GatewayRuntime, WireApi};
use serde_json::Value;

#[derive(Default)]
pub(super) struct CodexModes<'a> {
    pub(super) ultra: Option<&'a Value>,
    pub(super) persistent: bool,
    account_ultra: bool,
}

impl<'a> CodexModes<'a> {
    /// Read the raw account card before the reference catalog replaces its
    /// effort list. Every requirement must hold on this one streaming route.
    pub(super) fn for_route(
        runtime: &GatewayRuntime,
        route: &ExecutorRoute,
        capabilities: &ModelCapabilities,
        cards: impl Iterator<Item = &'a Value>,
        installed: Option<&'a Value>,
        policy: Option<&[String]>,
    ) -> Self {
        let permits = |effort: &str| {
            !matches!(effort, "ultra" | "persistent")
                && capabilities
                    .reasoning_effort_levels
                    .iter()
                    .any(|e| e == effort)
                && policy.is_none_or(|levels| levels.iter().any(|e| e == effort))
                && route.adapter.supports_reasoning_effort_for_model(
                    route.reasoning_mode,
                    effort,
                    capabilities,
                )
        };
        if route.account_transport == AccountTransport::ExcelBasisPoints
            || route.client_wire_api != WireApi::Responses
            || capabilities.streaming == Some(false)
            || capabilities.tool_call == Some(false)
            || capabilities.tool_choice == Some(false)
            || !permits("max")
        {
            return Self::default();
        }

        let exact = |card: &&Value| {
            card["slug"]
                .as_str()
                .is_some_and(|slug| slug.eq_ignore_ascii_case(&route.source_model))
        };
        let mut matching = cards.filter(exact);
        let account = matching.next().filter(|_| route.account_id.is_some());
        if let Some(card) = account
            && (matching.next().is_some()
                || (card["visibility"] != "list"
                    && (card.get("visibility").is_some()
                        || route.account_transport == AccountTransport::Siwc)))
        {
            return Self::default();
        }

        // A missing effort field is not an empty list. A bundled mode can
        // fill the former, but never override an explicit account list.
        let declared = account.filter(|card| card.get("supported_reasoning_levels").is_some());
        let modes = declared.or_else(|| installed.filter(exact));
        // Persistent changes the upstream contract. Unlike Ultra, it also
        // requires a current matching account card, not just a source slug.
        let persistent = account.is_some()
            && route.adapter.is_passthrough()
            && capabilities.tool_call == Some(true)
            && modes.is_some_and(crate::catalog::declares_persistent)
            && !runtime.siwc_clock_refused(route);
        let ultra = modes.filter(|card| {
            crate::catalog::declares_ultra(card)
                && account.is_none_or(|row| row["multi_agent_version"] != "disabled")
                && card["multi_agent_version"] != "disabled"
                && (card["multi_agent_reasoning_effort"].is_null()
                    || card["multi_agent_reasoning_effort"]
                        .as_str()
                        .is_some_and(permits))
        });
        Self {
            ultra,
            persistent,
            account_ultra: declared.is_some() && ultra.is_some(),
        }
    }

    pub(super) fn include(&mut self, route: Self) {
        self.persistent |= route.persistent;
        if self.ultra.is_none() || (!self.account_ultra && route.account_ultra) {
            self.ultra = route.ultra;
            self.account_ultra = route.account_ultra;
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::gateway) enum CodexMode {
    Ultra,
    Persistent,
}

impl CodexMode {
    pub(in crate::gateway) fn diagnostic_level(self) -> crate::usage::ReasoningLevel {
        match self {
            Self::Ultra => crate::usage::ReasoningLevel::Ultra,
            Self::Persistent => crate::usage::ReasoningLevel::Persistent,
        }
    }

    /// An old picker or another account's card is not a routing permission.
    pub(in crate::gateway) fn allowed_on(
        self,
        runtime: &GatewayRuntime,
        route: &ExecutorRoute,
        capabilities: &ModelCapabilities,
        policy: Option<&[String]>,
        effort: Option<&str>,
    ) -> bool {
        let manifest = route
            .account_id
            .as_deref()
            .and_then(|id| runtime.current_codex_model_manifest(id));
        let cards = manifest
            .as_ref()
            .and_then(|doc| doc["models"].as_array())
            .into_iter()
            .flatten();
        let installed = runtime.official_codex_modes(&route.source_model);
        let modes = CodexModes::for_route(
            runtime,
            route,
            capabilities,
            cards,
            installed.as_ref(),
            policy,
        );
        match self {
            Self::Persistent => modes.persistent,
            Self::Ultra => modes.ultra.is_some_and(|card| {
                let expected = card["multi_agent_reasoning_effort"]
                    .as_str()
                    .unwrap_or("max");
                effort == Some(expected)
            }),
        }
    }
}
