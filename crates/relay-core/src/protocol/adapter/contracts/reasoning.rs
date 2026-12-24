use super::{AdapterError, AdapterResult};
use crate::WireApi;
use crate::model_metadata::{ModelCapabilities, ReasoningMethod};
use crate::protocol::request_controls::{
    MESSAGES_MIN_BUDGET, MESSAGES_REPLY_RESERVE, bridge_budget_for_effort,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[cfg(test)]
mod tests;

/// The internal upstream thinking contract used by a Messages bridge.
/// Persisted source bindings normalize to `Adaptive`; the enum remains part of
/// the adapter contract and focused protocol tests.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagesReasoningMode {
    #[default]
    Disabled,
    Budget,
    Adaptive,
}

impl MessagesReasoningMode {
    /// Returns whether the Responses-to-Messages bridge can represent the
    /// requested Codex effort on this upstream route.
    ///
    /// The bridge may advertise only efforts it can actually translate. Native
    /// Responses routes do not use this list: they preserve a provider's
    /// confirmed effort value verbatim.
    pub(crate) fn supports_effort(self, effort: &str) -> bool {
        let effort = crate::catalog::canonical_reasoning_level(effort);
        match self {
            _ if effort == "none" => true,
            Self::Disabled => false,
            Self::Budget => bridge_budget_for_effort(&effort).is_some(),
            Self::Adaptive => {
                matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
            }
        }
    }
}

/// One renderer for both the generic converter and the Responses bridges.
/// Model metadata narrows the configured dialect; missing controls keep provider defaults.
pub(in crate::protocol::adapter) struct ReasoningPolicy<'a> {
    protocol: WireApi,
    mode: MessagesReasoningMode,
    capabilities: Option<&'a ModelCapabilities>,
}

impl<'a> ReasoningPolicy<'a> {
    pub(in crate::protocol::adapter) fn new(
        protocol: WireApi,
        mode: MessagesReasoningMode,
        capabilities: Option<&'a ModelCapabilities>,
    ) -> Self {
        Self {
            protocol,
            mode,
            capabilities,
        }
    }

    fn has_method(&self, method: ReasoningMethod) -> bool {
        self.capabilities.is_some_and(|caps| {
            caps.reasoning_methods.contains(&method) || caps.reasoning_method == Some(method)
        })
    }

    fn mandatory(&self) -> bool {
        self.capabilities
            .is_some_and(|caps| caps.reasoning_mandatory == Some(true))
    }

    fn budget_allowed(&self) -> bool {
        self.has_method(ReasoningMethod::BudgetTokens)
            || !(self.has_method(ReasoningMethod::Effort)
                || self.has_method(ReasoningMethod::Adaptive)
                || self.has_method(ReasoningMethod::Toggle))
    }

    fn validate(&self) -> AdapterResult<()> {
        if self
            .capabilities
            .is_some_and(|capabilities| capabilities.reasoning == Some(false))
        {
            return Err(AdapterError::reasoning_unsupported());
        }
        Ok(())
    }

    pub(in crate::protocol::adapter) fn apply_effort(
        &self,
        fields: &mut Map<String, Value>,
        effort: &str,
        explicit_max_tokens: bool,
    ) -> AdapterResult<()> {
        let effort = crate::catalog::canonical_reasoning_level(effort);
        if effort == "none" && self.mandatory() {
            return Err(AdapterError::reasoning_unsupported());
        }
        if self
            .capabilities
            .is_some_and(|capabilities| capabilities.reasoning_effort_conflict)
        {
            return Err(AdapterError::reasoning_metadata_conflict());
        }
        // A model without reasoning already satisfies an explicit disable.
        // Do not emit an unsupported upstream control for this no-op.
        if effort == "none"
            && self
                .capabilities
                .is_some_and(|capabilities| capabilities.reasoning == Some(false))
        {
            return self.apply_disabled(fields);
        }
        self.validate()
            .map_err(|error| error.with_parameter("reasoning.effort"))?;
        if effort == "none"
            && self.has_method(ReasoningMethod::Toggle)
            && matches!(self.protocol, WireApi::Messages | WireApi::Gemini)
        {
            return self.apply_disabled(fields);
        }
        if self.capabilities.is_some_and(|capabilities| {
            !capabilities.reasoning_effort_levels.is_empty()
                && !capabilities.reasoning_effort_levels.contains(&effort)
        }) {
            return Err(AdapterError::reasoning_unsupported());
        }
        match self.protocol {
            WireApi::GeminiInteractions => {
                if !crate::protocol::interactions::supports_thinking_level(&effort) {
                    return Err(AdapterError::reasoning_unsupported());
                }
                // Interactions exposes levels even on Gemini models whose
                // GenerateContent endpoint uses a token budget.
                fields.insert("thinking_level".into(), effort.into());
            }
            WireApi::Responses => {
                fields.insert("reasoning".into(), json!({"effort": effort}));
            }
            WireApi::ChatCompletions => {
                fields.insert("reasoning_effort".into(), effort.into());
            }
            WireApi::Messages | WireApi::Gemini => {
                if effort == "none" {
                    return self.apply_disabled(fields);
                }
                if self.mode == MessagesReasoningMode::Disabled {
                    return Err(AdapterError::reasoning_unsupported());
                }
                if let Some(caps) = self.capabilities {
                    if let Some(budget) = caps.effort_budgets.get(&effort) {
                        return self.apply_budget(fields, *budget, explicit_max_tokens);
                    }
                    if caps.explicit_toggle
                        && self.protocol == WireApi::Messages
                        && effort == "high"
                    {
                        fields.insert("thinking".into(), json!({"type":"enabled"}));
                        return self.validate_messages_controls(fields, explicit_max_tokens);
                    }
                }
                if !self.has_method(ReasoningMethod::Effort)
                    && !self.has_method(ReasoningMethod::Adaptive)
                    && (self.has_method(ReasoningMethod::BudgetTokens)
                        || self.has_method(ReasoningMethod::Toggle))
                {
                    // A model's token limits do not define a mapping from effort levels.
                    // Accept an explicit budget instead of inventing one for that model.
                    return Err(AdapterError::reasoning_unsupported());
                }
                if self.mode == MessagesReasoningMode::Budget
                    && self.capabilities.is_none_or(|caps| {
                        caps.reasoning_method.is_none() && caps.reasoning_methods.is_empty()
                    })
                {
                    let budget = bridge_budget_for_effort(&effort)
                        .ok_or_else(AdapterError::reasoning_unsupported)?;
                    return self.apply_budget(fields, budget, explicit_max_tokens);
                }
                match self.protocol {
                    WireApi::Messages => {
                        if !matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
                            return Err(AdapterError::reasoning_unsupported());
                        }
                        if self.has_method(ReasoningMethod::Adaptive)
                            || self
                                .capabilities
                                .is_some_and(|caps| caps.adaptive_thinking == Some(true))
                            || (self.capabilities.is_none()
                                && self.mode == MessagesReasoningMode::Adaptive)
                        {
                            fields.insert("thinking".into(), json!({"type": "adaptive"}));
                        }
                        fields.entry("output_config").or_insert_with(|| json!({}))["effort"] =
                            effort.into();
                    }
                    WireApi::Gemini => {
                        if !matches!(effort.as_str(), "minimal" | "low" | "medium" | "high") {
                            return Err(AdapterError::reasoning_unsupported());
                        }
                        fields.insert("thinkingConfig".into(), json!({"thinkingLevel": effort}));
                    }
                    _ => unreachable!(),
                }
            }
        }
        self.validate_messages_controls(fields, explicit_max_tokens)
    }

    pub(in crate::protocol::adapter) fn apply_budget(
        &self,
        fields: &mut Map<String, Value>,
        budget: u64,
        explicit_max_tokens: bool,
    ) -> AdapterResult<()> {
        if budget == 0
            && self
                .capabilities
                .is_some_and(|capabilities| capabilities.reasoning == Some(false))
        {
            return self.apply_disabled(fields);
        }
        self.validate()?;
        if !self.budget_allowed() || (budget == 0 && self.mandatory()) {
            return Err(AdapterError::reasoning_unsupported());
        }
        if self.capabilities.is_some_and(|capabilities| {
            capabilities
                .reasoning_budget_min_tokens
                .is_some_and(|minimum| budget < minimum)
                || capabilities
                    .reasoning_budget_max_tokens
                    .is_some_and(|maximum| budget > maximum)
        }) {
            return Err(AdapterError::reasoning_unsupported());
        }
        match self.protocol {
            WireApi::Messages if budget >= MESSAGES_MIN_BUDGET => {
                fields.insert(
                    "thinking".into(),
                    json!({"type": "enabled", "budget_tokens": budget}),
                );
            }
            WireApi::Gemini => {
                fields.insert("thinkingConfig".into(), json!({"thinkingBudget": budget}));
            }
            _ => return Err(AdapterError::reasoning_unsupported()),
        }
        self.validate_messages_controls(fields, explicit_max_tokens)
    }

    fn apply_disabled(&self, fields: &mut Map<String, Value>) -> AdapterResult<()> {
        if self.mandatory() {
            return Err(AdapterError::reasoning_unsupported());
        }
        if self
            .capabilities
            .is_some_and(|capabilities| capabilities.reasoning == Some(false))
        {
            return Ok(());
        }
        match self.protocol {
            WireApi::Messages => {
                fields.insert("thinking".into(), json!({"type": "disabled"}));
                Ok(())
            }
            WireApi::Gemini => self.apply_budget(fields, 0, false),
            _ => Err(AdapterError::reasoning_unsupported()),
        }
    }

    pub(in crate::protocol::adapter) fn apply_dynamic_budget(
        &self,
        fields: &mut Map<String, Value>,
    ) -> AdapterResult<()> {
        self.validate()?;
        if self.protocol != WireApi::Gemini || !self.budget_allowed() {
            return Err(AdapterError::reasoning_unsupported());
        }
        fields.insert("thinkingConfig".into(), json!({"thinkingBudget": -1}));
        Ok(())
    }

    fn validate_messages_controls(
        &self,
        fields: &mut Map<String, Value>,
        explicit_max_tokens: bool,
    ) -> AdapterResult<()> {
        if self.protocol != WireApi::Messages {
            return Ok(());
        }
        let thinking_enabled = fields
            .get("thinking")
            .and_then(|thinking| thinking.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "disabled");
        if thinking_enabled
            && ["temperature", "top_p"]
                .iter()
                .any(|field| fields.get(*field).is_some_and(|value| !value.is_null()))
        {
            return Err(AdapterError::parameter_unsupported());
        }
        if thinking_enabled
            && fields
                .get("tool_choice")
                .and_then(|choice| choice.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|kind| matches!(kind, "any" | "tool"))
        {
            return Err(AdapterError::parameter_unsupported_for("tool_choice"));
        }
        if let Some(budget) = fields
            .get("thinking")
            .and_then(|thinking| thinking.get("budget_tokens"))
            .and_then(Value::as_u64)
        {
            if explicit_max_tokens {
                if fields
                    .get("max_tokens")
                    .and_then(Value::as_u64)
                    .is_none_or(|limit| limit <= budget)
                {
                    return Err(AdapterError::parameter_unsupported_for("max_tokens"));
                }
            } else {
                let limit = budget
                    .checked_add(MESSAGES_REPLY_RESERVE)
                    .ok_or_else(|| AdapterError::parameter_unsupported_for("max_tokens"))?
                    .max(
                        fields
                            .get("max_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or_default(),
                    );
                if self
                    .capabilities
                    .and_then(|capabilities| capabilities.output_limit)
                    .is_some_and(|maximum| limit > maximum)
                {
                    return Err(AdapterError::parameter_unsupported_for("max_tokens"));
                }
                fields.insert("max_tokens".into(), limit.into());
            }
        }
        Ok(())
    }
}
