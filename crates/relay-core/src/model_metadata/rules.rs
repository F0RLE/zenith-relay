//! Desktop rules describe a model, not a new route, identity or tariff.
use super::{ModelCapabilities, ModelMetadataCatalog, ReasoningMethod, order};
use crate::WireApi;
use crate::protocol::request_controls::{MESSAGES_MIN_BUDGET, MESSAGES_REPLY_RESERVE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize)]
pub struct BudgetLimits {
    min: u64,
    max: Option<u64>,
    default: Option<u64>,
}

#[derive(Default, Serialize)]
pub struct BudgetOptions {
    messages: Option<BudgetLimits>,
    gemini: Option<BudgetLimits>,
}

impl BudgetOptions {
    /// The stricter Messages bounds also cover Gemini when both bridges exist.
    pub fn route(
        snapshot: &crate::sources::SourceProtocolSnapshot,
        model: &str,
        official: bool,
    ) -> Option<(WireApi, Option<u64>)> {
        if official {
            return None;
        }
        let mut selected = None;
        let mut max = None;
        for binding in snapshot.bindings.as_ref().ok()? {
            if binding.adapter.is_passthrough()
                || !binding
                    .model_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(model))
            {
                continue;
            }
            let wire = binding
                .adapter
                .upstream_protocol(binding.wire_api)
                .wire_api();
            let reserve = match wire {
                WireApi::Messages => MESSAGES_REPLY_RESERVE,
                WireApi::Gemini => 1,
                _ => continue,
            };
            let endpoint =
                snapshot.config.capabilities.iter().find(|e| {
                    e.upstream_wire_api == wire && e.model_id.eq_ignore_ascii_case(model)
                });
            if endpoint.is_some_and(|e| {
                e.status == crate::CapabilityStatus::Unsupported
                    || e.features.get(&crate::ProtocolFeature::Reasoning)
                        == Some(&crate::CapabilityStatus::Unsupported)
            }) {
                continue;
            }
            if let Some(limit) = endpoint.and_then(|e| e.token_limits.validated().output) {
                max = max.into_iter().chain([limit.saturating_sub(reserve)]).min();
            }
            if selected.is_none() || wire == WireApi::Messages {
                selected = Some(wire);
            }
        }
        Some((selected?, max))
    }

    pub(super) fn new(original: &ModelCapabilities, reference: Option<&ModelCapabilities>) -> Self {
        let model = reference.unwrap_or(original);
        let supports = |c: &ModelCapabilities| {
            c.reasoning_method == Some(ReasoningMethod::BudgetTokens)
                || c.reasoning_methods.contains(&ReasoningMethod::BudgetTokens)
        };
        let known = |m: &ReasoningMethod| *m != ReasoningMethod::Unknown;
        if original.reasoning == Some(false)
            || model.reasoning == Some(false)
            || !supports(model)
            || (!supports(original)
                && (original.reasoning_methods.iter().any(known)
                    || original.reasoning_method.as_ref().is_some_and(known)
                    || !original.reasoning_effort_levels.is_empty()))
        {
            return Self::default();
        }
        let limits = |floor: u64, reserve: u64| {
            let min = original
                .reasoning_budget_min_tokens
                .into_iter()
                .chain(model.reasoning_budget_min_tokens)
                .fold(floor, u64::max);
            let output = model
                .token_limits()
                .constrained_by(original.token_limits())
                .output;
            let max = original
                .reasoning_budget_max_tokens
                .into_iter()
                .chain(model.reasoning_budget_max_tokens)
                .chain(output.map(|n| n.saturating_sub(reserve)))
                .min();
            let default = original
                .reasoning_budget_default_tokens
                .or(model.reasoning_budget_default_tokens)
                .filter(|n| *n >= min && max.is_none_or(|m| *n <= m));
            max.is_none_or(|m| m >= min)
                .then_some(BudgetLimits { min, max, default })
        };
        // Zero explicitly disables Gemini thinking. Absence of a minimum
        // does not establish that the model permits disabling it.
        let zero_allowed = model.reasoning_budget_min_tokens == Some(0)
            && model.reasoning_mandatory != Some(true)
            && original.reasoning_mandatory != Some(true);
        Self {
            messages: limits(MESSAGES_MIN_BUDGET, MESSAGES_REPLY_RESERVE),
            gemini: limits(u64::from(!zero_allowed), 1),
        }
    }

    pub fn allows(&self, wire: WireApi, n: u64) -> bool {
        let limits = match wire {
            WireApi::Messages => &self.messages,
            WireApi::Gemini => &self.gemini,
            _ => return false,
        };
        limits
            .as_ref()
            .is_some_and(|r| n >= r.min && r.max.is_none_or(|max| n <= max))
    }
}

impl RouteProfile {
    pub fn budget_options(&self, catalog: &ModelMetadataCatalog, model: &str) -> BudgetOptions {
        self.options(Some(catalog), &catalog.capabilities_for(model))
    }

    fn options(
        &self,
        catalog: Option<&ModelMetadataCatalog>,
        original: &ModelCapabilities,
    ) -> BudgetOptions {
        let reference = match &self.reference {
            Some(id) => match catalog.and_then(|c| c.entries.get(id)) {
                Some(row) => Some(&row.capabilities),
                None => return BudgetOptions::default(),
            },
            None => None,
        };
        BudgetOptions::new(original, reference)
    }

    pub fn supports_wire(&self, wire: WireApi, official_deepseek: bool) -> bool {
        if self.budget_tokens.is_some() {
            return !official_deepseek && matches!(wire, WireApi::Messages | WireApi::Gemini);
        }
        match self.reasoning {
            Some(ReasoningMethod::BudgetTokens) if official_deepseek => false,
            Some(ReasoningMethod::BudgetTokens) => match wire {
                WireApi::Messages => self.budgets.values().all(|n| *n >= MESSAGES_MIN_BUDGET),
                WireApi::Gemini => true,
                _ => false,
            },
            Some(ReasoningMethod::Toggle | ReasoningMethod::Adaptive) => wire == WireApi::Messages,
            _ => true,
        }
    }

    pub(crate) fn for_wire(
        &self,
        catalog: Option<&ModelMetadataCatalog>,
        original: ModelCapabilities,
        account: bool,
        wire: WireApi,
        official_deepseek: bool,
    ) -> ModelCapabilities {
        let manual = self.budget_tokens.filter(|n| {
            !account && !official_deepseek && self.options(catalog, &original).allows(wire, *n)
        });
        if !self.budgets.is_empty() {
            let options = self.options(catalog, &original);
            if self.budgets.values().any(|n| !options.allows(wire, *n)) {
                return original;
            }
        }
        let mut caps = self.apply(catalog, original, account);
        caps.profile_budget_tokens = manual;
        if self.budget_tokens.is_none() && !self.supports_wire(wire, official_deepseek) {
            caps.reasoning = Some(false);
            caps.reasoning_effort_levels.clear();
        }
        caps
    }
}

pub type ModelRulesMap = BTreeMap<String, ModelProfile>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelProfile {
    pub publisher: Option<String>,
    pub api: RouteProfile,
    pub sources: BTreeMap<String, RouteProfile>,
    pub subscriptions: BTreeMap<String, RouteProfile>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteProfile {
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u64>,
    pub reasoning: Option<ReasoningMethod>,
    pub levels: Option<Vec<String>>,
    pub budgets: BTreeMap<String, u64>,
    pub web_search: Option<bool>,
    pub tool_search: Option<bool>,
    pub functions: Option<bool>,
    pub parallel: Option<bool>,
    pub images: Option<bool>,
    pub structured: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceChoice<'a> {
    id: &'a str,
    name: Option<&'a str>,
    publisher: &'a str,
    levels: &'a [String],
    budget: BudgetOptions,
}

impl ModelMetadataCatalog {
    /// Editor hint only: never use decorated IDs for automatic capability resolution.
    fn suggested_reference(&self, model: &str) -> Option<&str> {
        if self.resolve(model).is_some() {
            return None;
        }
        let leaf = order::model_leaf(model);
        let publisher = order::inferred_provider(leaf);
        let mut best = None;
        let mut choice = None;
        for (id, row) in self.entries.iter() {
            if super::catalog::subscription_namespace(&row.provider) {
                continue;
            }
            // A whole catalog ID must precede the variant suffix. Matching a
            // family word or part of a decimal version is not sufficient.
            let Some(base) = std::iter::once(id.as_str())
                .chain(row.canonical_model_id.as_deref())
                .chain(row.aliases.iter().map(String::as_str))
                .map(order::model_leaf)
                .filter(|base| {
                    base.contains(['-', '_', '.'])
                        && leaf
                            .get(..base.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(base))
                        && matches!(
                            leaf.as_bytes().get(base.len()),
                            Some(b'-' | b'_' | b':' | b'@')
                        )
                })
                .max_by_key(|base| base.len())
            else {
                continue;
            };
            // Several editions can share a canonical ID. Prefer the publisher's
            // own matching release; leave ties to explicit search.
            let first_party = publisher.as_deref() == Some(&row.provider)
                || row
                    .canonical_model_id
                    .as_deref()
                    .and_then(|s| s.split_once('/'))
                    .is_some_and(|(owner, _)| owner == row.provider);
            let name_matches = row
                .name
                .as_deref()
                .is_some_and(|name| name.replace(' ', "-").eq_ignore_ascii_case(base));
            // A bare canonical record may lack the controls published under
            // the provider's API alias for the very same release.
            let caps = &row.capabilities;
            let controls = !caps.reasoning_effort_levels.is_empty()
                || caps.reasoning_method == Some(ReasoningMethod::BudgetTokens)
                || caps
                    .reasoning_methods
                    .contains(&ReasoningMethod::BudgetTokens);
            let rank = (
                base.len(),
                first_party,
                name_matches,
                controls,
                order::model_leaf(id) == base,
            );
            if best.is_none_or(|old| rank > old) {
                best = Some(rank);
                choice = Some(id.as_str());
            } else if best == Some(rank) {
                choice = None;
            }
        }
        choice
    }

    pub fn search_references(&self, model: &str, query: &str) -> Vec<ReferenceChoice<'_>> {
        let query = query.trim().to_ascii_lowercase();
        let rows = if query.is_empty() {
            self.suggested_reference(model)
                .and_then(|id| self.entries.get_key_value(id))
                .into_iter()
                .collect()
        } else {
            if !(2..=256).contains(&query.len()) {
                return Vec::new();
            }
            let mut rows = self
                .entries
                .iter()
                .filter(|(id, row)| {
                    id.contains(&query)
                        || row
                            .canonical_model_id
                            .as_ref()
                            .is_some_and(|s| s.contains(&query))
                        || row
                            .name
                            .as_ref()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&query))
                })
                .collect::<Vec<_>>();
            rows.sort_by_key(|(id, row)| {
                let exact_name = row
                    .name
                    .as_ref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&query));
                (
                    *id != &query,
                    !exact_name,
                    !id.starts_with(&query),
                    !id.contains(&query),
                    id.len(),
                )
            });
            rows
        };
        let original = self.capabilities_for(model);
        rows.into_iter()
            .take(40)
            .map(|(id, row)| ReferenceChoice {
                id,
                name: row.name.as_deref(),
                publisher: &row.provider,
                levels: &row.capabilities.reasoning_effort_levels,
                budget: BudgetOptions::new(&original, Some(&row.capabilities)),
            })
            .collect()
    }

    pub fn has_exact_reference(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }
}

impl ModelProfile {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.publisher.as_ref().is_some_and(|name| {
            name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        }) {
            return Err("invalid display publisher");
        }
        self.api.validate(false)?;
        for (id, profile) in &self.sources {
            if id.is_empty() || id.len() > 256 {
                return Err("invalid source id");
            }
            profile.validate(false)?;
        }
        for (method, profile) in &self.subscriptions {
            if !matches!(method.as_str(), "codex" | "siwc" | "excel") {
                return Err("unknown subscription method");
            }
            profile.validate(true)?;
        }
        Ok(())
    }
}

impl RouteProfile {
    fn validate(&self, account: bool) -> Result<(), &'static str> {
        if self
            .reference
            .as_ref()
            .is_some_and(|id| !crate::is_valid_model_id(id))
            || self.reasoning == Some(ReasoningMethod::Unknown)
        {
            return Err("invalid reference or reasoning method");
        }
        if account
            && (self.reference.is_some()
                || self.reasoning.is_some()
                || self.budget_tokens.is_some()
                || [
                    self.images,
                    self.functions,
                    self.parallel,
                    self.structured,
                    self.tool_search,
                    self.web_search,
                ]
                .contains(&Some(true)))
        {
            return Err("subscriptions can only narrow declared capabilities");
        }
        let levels = self.levels.as_deref().unwrap_or_default();
        if levels.len() > 7
            || levels.iter().any(|l| {
                !matches!(
                    l.as_str(),
                    "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            })
            || crate::canonicalize_reasoning_levels(levels).len() != levels.len()
        {
            return Err("invalid reasoning levels");
        }
        if self.web_search == Some(true) || self.tool_search == Some(true) {
            return Err("provider search cannot be enabled by a model rule");
        }
        if self.budget_tokens.is_some() && (self.reasoning.is_some() || self.levels.is_some()) {
            return Err("a manual reasoning budget must be independent of effort levels");
        }
        if self.reasoning == Some(ReasoningMethod::BudgetTokens) {
            if self.budgets.is_empty()
                || self.budgets.len() > 6
                || self
                    .budgets
                    .iter()
                    .any(|(l, n)| l == "none" || !levels.contains(l) || *n == 0)
                || levels
                    .iter()
                    .any(|l| l != "none" && !self.budgets.contains_key(l))
            {
                return Err("each enabled effort needs a valid token budget");
            }
        } else if !self.budgets.is_empty() {
            return Err("unexpected reasoning budgets");
        }
        if self.reasoning == Some(ReasoningMethod::Toggle) && levels != ["none", "high"] {
            return Err("toggle requires off and on");
        }
        Ok(())
    }

    pub fn apply(
        &self,
        catalog: Option<&ModelMetadataCatalog>,
        original: ModelCapabilities,
        account: bool,
    ) -> ModelCapabilities {
        let mut caps = original.clone();
        if !account {
            if let Some(row) = self
                .reference
                .as_ref()
                .and_then(|id| catalog?.entries.get(id))
            {
                caps = row.capabilities.clone();
                caps.service_tiers.clone_from(&original.service_tiers);
                original.token_limits().constrain(&mut caps);
                if original.reasoning_mandatory == Some(true) {
                    caps.reasoning_mandatory = Some(true);
                }
                if let Some(min) = original.reasoning_budget_min_tokens {
                    caps.reasoning_budget_min_tokens =
                        Some(caps.reasoning_budget_min_tokens.unwrap_or(min).max(min));
                }
                if let Some(max) = original.reasoning_budget_max_tokens {
                    caps.reasoning_budget_max_tokens =
                        Some(caps.reasoning_budget_max_tokens.unwrap_or(max).min(max));
                }
            }
            if let Some(method) = self.reasoning {
                caps.reasoning = Some(true);
                caps.reasoning_methods = vec![method];
                caps.reasoning_method = Some(method);
                caps.adaptive_thinking = Some(method == ReasoningMethod::Adaptive);
                caps.effort_budgets.clone_from(&self.budgets);
                caps.explicit_toggle = method == ReasoningMethod::Toggle;
            }
        }
        if let Some(levels) = &self.levels {
            if account {
                caps.reasoning_effort_levels
                    .retain(|level| levels.contains(level));
            } else {
                caps.reasoning_effort_levels.clone_from(levels);
            }
            if caps.reasoning_effort_levels.is_empty() {
                caps.reasoning = Some(false);
            }
        }
        if let Some(images) = self.images {
            caps.attachment = Some(images);
            caps.input_modalities.retain(|mode| mode != "image");
            if images {
                caps.input_modalities.push("image".into());
            }
        }
        caps.tool_call = self.functions.or(caps.tool_call);
        caps.parallel_tool_call = self.parallel.or(caps.parallel_tool_call);
        caps.structured_output = self.structured.or(caps.structured_output);
        // A profile can fill missing metadata but not revive hard exclusions
        // from the actual model. The endpoint veto is applied next.
        let preserve = |old, new| if old == Some(false) { old } else { new };
        caps.streaming = preserve(original.streaming, caps.streaming);
        caps.reasoning = preserve(original.reasoning, caps.reasoning);
        caps.tool_call = preserve(original.tool_call, caps.tool_call);
        caps.tool_choice = preserve(original.tool_choice, caps.tool_choice);
        caps.parallel_tool_call = preserve(original.parallel_tool_call, caps.parallel_tool_call);
        caps.structured_output = preserve(original.structured_output, caps.structured_output);
        caps.temperature = preserve(original.temperature, caps.temperature);
        caps.interleaved_system = preserve(original.interleaved_system, caps.interleaved_system);
        if original.attachment == Some(false) {
            caps.attachment = Some(false);
            caps.input_modalities.retain(|mode| mode != "image");
        }
        caps.with_defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_hint_prefers_the_named_publisher_release_without_resolving_the_variant() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({
                "deepseek/deepseek-v4.1-flash-1214": {"name":"DeepSeek V4.1 Flash 1214"},
                "deepseek/deepseek-flash": {
                    "canonical_model_id":"deepseek/deepseek-v4.1-flash-1214",
                    "name":"DeepSeek V4.1 Flash 1214",
                    "reasoning_options":[{"type":"effort","values":["low","high","max"]}]
                },
                "deepseek/deepseek-v4-flash-vision-exp": {
                    "canonical_model_id":"deepseek/deepseek-v4.1-flash-1214",
                    "name":"DeepSeek V4 Flash Vision Exp"
                },
                "host/deepseek-v4.1-flash-1214":{"name":"DeepSeek V4.1 Flash 1214"},
                "host/deepseek-v4.1-flash":{"name":"DeepSeek V4.1 Flash"}
            })
            .to_string(),
        )
        .unwrap();
        let variant = "local/DeepSeek-v4.1-flash-1214-uncensored";
        let hints = catalog.search_references(variant, "");
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].id, "deepseek/deepseek-flash");
        assert_eq!(hints[0].name, Some("DeepSeek V4.1 Flash 1214"));
        for query in ["DeepSeek V4.1 Flash", "deepseek-v4.1-flash-1214"] {
            assert!(
                catalog
                    .search_references(variant, query)
                    .iter()
                    .any(|row| row.id == hints[0].id)
            );
        }
        assert_eq!(hints[0].levels, ["low", "high", "max"]);
        assert!(catalog.resolve(variant).is_none());
        assert!(
            catalog
                .search_references("deepseek/deepseek-flash", "")
                .is_empty()
        );
        assert!(
            catalog.search_references(variant, "vision")[0]
                .id
                .ends_with("vision-exp")
        );
    }

    #[test]
    fn profile_hint_ignores_ties_partial_versions_and_unrelated_ids() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({
                "a/lab-v2":{"reasoning":true}, "b/lab-v2":{"reasoning":true},
                "a/lab-v3":{"reasoning":true}, "openai-codex/lab-v4":{"reasoning":true}
            })
            .to_string(),
        )
        .unwrap();
        for model in [
            "lab-v2-custom",
            "lab-v3.1",
            "lab-v30",
            "lab-v4-custom",
            "unrelated",
        ] {
            assert!(catalog.search_references(model, "").is_empty(), "{model}");
        }
        assert_eq!(
            catalog.search_references("lab-v3-custom", "")[0].id,
            "a/lab-v3"
        );
    }

    #[test]
    fn profile_zero_requires_an_explicit_optional_gemini_budget() {
        let mut caps = ModelCapabilities {
            reasoning_method: Some(ReasoningMethod::BudgetTokens),
            ..Default::default()
        };
        assert!(!BudgetOptions::new(&caps, None).allows(WireApi::Gemini, 0));
        caps.reasoning_budget_min_tokens = Some(0);
        let options = BudgetOptions::new(&caps, None);
        assert!(options.allows(WireApi::Gemini, 0));
        assert!(!options.allows(WireApi::Messages, 0));
        caps.reasoning_mandatory = Some(true);
        assert!(!BudgetOptions::new(&caps, None).allows(WireApi::Gemini, 0));
    }

    #[test]
    fn profile_budget_route_requires_a_bridge_and_obeys_endpoint_limits() {
        use crate::sources::SourceProtocolSnapshot;
        let mut snapshot = SourceProtocolSnapshot {
            config: serde_json::from_value(json!({"capabilities":[{
                "modelId":"lab","upstreamWireApi":"messages","status":"declared",
                "origin":"catalog","checkedAtMs":1,"tokenLimits":{"output":7000}
            }]}))
            .unwrap(),
            bindings: Ok(vec![crate::SourceProtocolBinding::legacy(
                WireApi::Messages,
                &["lab".into()],
            )]),
        };
        assert_eq!(BudgetOptions::route(&snapshot, "lab", false), None);
        snapshot.bindings.as_mut().unwrap().push(
            serde_json::from_value(json!({
                "wireApi":"responses","adapter":"responses_to_messages","modelIds":["lab"]
            }))
            .unwrap(),
        );
        assert_eq!(
            BudgetOptions::route(&snapshot, "lab", false),
            Some((WireApi::Messages, Some(5976)))
        );
        let saved = ModelCapabilities {
            reasoning_method: Some(ReasoningMethod::BudgetTokens),
            profile_budget_tokens: Some(5977),
            ..Default::default()
        };
        assert_eq!(
            saved
                .for_route(snapshot.config.capabilities.first())
                .profile_budget_tokens,
            None
        );
        assert_eq!(BudgetOptions::route(&snapshot, "lab", true), None);
        snapshot.config.capabilities[0].status = crate::CapabilityStatus::Unsupported;
        assert_eq!(BudgetOptions::route(&snapshot, "lab", false), None);
        snapshot.config.capabilities[0].status = crate::CapabilityStatus::Declared;
        snapshot.config.capabilities[0].features.insert(
            crate::ProtocolFeature::Reasoning,
            crate::CapabilityStatus::Unsupported,
        );
        assert_eq!(BudgetOptions::route(&snapshot, "lab", false), None);
    }

    #[test]
    fn profile_vercel_budget_survives_catalog_merge_without_inventing_levels() {
        let direct = super::super::direct::project(
            Some(json!({"data":[{
                "id":"lab/test","type":"language","reasoning_options":[
                    {"type":"budget_tokens","budgetTokens":{"min":1397,"max":17431,"default":5657}}
                ]
            }]})),
            None,
        );
        let merged =
            super::super::reasoning::merge_catalog(json!({}), None, None, None, None, direct)
                .unwrap();
        let catalog = ModelMetadataCatalog::from_models_dev_json(&merged.to_string()).unwrap();
        let choices = catalog.search_references("alias", "vercel/lab/test");
        assert!(choices[0].levels.is_empty());
        let limits = choices[0].budget.messages.as_ref().unwrap();
        assert_eq!(
            (limits.min, limits.max, limits.default),
            (1397, Some(17431), Some(5657))
        );
    }

    #[test]
    fn profile_manual_budget_obeys_both_models_and_current_wire() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({
                "lab/both":{"reasoning_options":[{"type":"effort","values":["high"]},
                    {"type":"budget_tokens","min":470,"max":19001,"default":7500}]},
                "lab/effort":{"reasoning_options":[{"type":"effort","values":["low","high"]}]},
                "lab/actual":{"reasoning_options":[{"type":"budget_tokens","min":1300}],
                    "limit":{"output":7600}},
                "lab/partial":{"reasoning_options":[{"type":"budget_tokens","min":2457}]}
            })
            .to_string(),
        )
        .unwrap();
        let rule = RouteProfile {
            reference: Some("lab/both".into()),
            budget_tokens: Some(6576),
            ..Default::default()
        };
        assert!(rule.validate(true).is_err());
        let options = rule.budget_options(&catalog, "lab/actual");
        assert!(!options.allows(WireApi::Messages, 1299));
        assert!(options.allows(WireApi::Messages, 6576));
        assert!(!options.allows(WireApi::Messages, 6577));
        assert_eq!(options.messages.unwrap().default, None);
        assert_eq!(options.gemini.unwrap().default, Some(7500));
        assert!(
            rule.budget_options(&catalog, "lab/effort")
                .messages
                .is_none()
        );
        assert!(
            RouteProfile::default()
                .budget_options(&catalog, "unknown")
                .messages
                .is_none()
        );
        assert_eq!(
            RouteProfile::default()
                .budget_options(&catalog, "lab/partial")
                .messages
                .unwrap()
                .max,
            None
        );
        for (id, wire, account, official) in [
            ("lab/effort", WireApi::Messages, false, false),
            ("lab/actual", WireApi::Messages, true, false),
            ("lab/actual", WireApi::Messages, false, true),
            ("lab/actual", WireApi::Responses, false, false),
        ] {
            let caps = rule.for_wire(
                Some(&catalog),
                catalog.capabilities_for(id),
                account,
                wire,
                official,
            );
            assert_eq!(caps.profile_budget_tokens, None);
        }
    }

    #[test]
    fn profile_token_budget_is_wire_specific() {
        let mut profile = RouteProfile {
            reasoning: Some(ReasoningMethod::BudgetTokens),
            levels: Some(vec!["high".into()]),
            budgets: BTreeMap::from([("high".into(), 1024)]),
            ..Default::default()
        };
        assert!(profile.validate(false).is_ok());
        assert!(profile.supports_wire(WireApi::Messages, false));
        assert!(!profile.supports_wire(WireApi::Messages, true));
        assert!(!profile.supports_wire(WireApi::Responses, false));
        profile.budgets.insert("high".into(), 512);
        assert!(!profile.supports_wire(WireApi::Messages, false));
        assert!(profile.supports_wire(WireApi::Gemini, false));
    }

    #[test]
    fn profile_requires_exact_reference_and_preserves_actual_limits() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({
                "a/flash":{"reasoning_effort_levels":["low","high"],"tool_call":true},
                "b/flash":{"reasoning":false}
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(catalog.search_references("alias", "FLASH").len(), 2);
        assert!(!catalog.has_exact_reference("flash"));
        let profile = RouteProfile {
            reference: Some("a/flash".into()),
            ..Default::default()
        };
        let caps = profile.apply(
            Some(&catalog),
            ModelCapabilities {
                context_limit: Some(12345),
                tool_call: Some(false),
                ..Default::default()
            },
            false,
        );
        assert_eq!(caps.reasoning_effort_levels, ["low", "high"]);
        assert_eq!(caps.context_limit, Some(12345));
        assert_eq!(caps.tool_call, Some(false));
        assert!(profile.validate(true).is_err());
    }
}
