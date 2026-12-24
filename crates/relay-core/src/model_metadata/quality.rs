//! Quality is about reference evidence, never authorization or route health.
use super::{MetadataFieldProvenance, ModelMetadata, ModelMetadataCatalog, ReasoningMethod};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldConfidence {
    Policy,
    Unverified,
    Stale,
    Disputed,
    VersionAlias,
    Direct,
    Corroborated,
    Reference,
}

impl ModelMetadataCatalog {
    /// Optional text-request features with current reference evidence. A host
    /// must still restrict this set to its adapter and authorized routes.
    pub fn current_text_features(&self, model: &str) -> BTreeSet<crate::ProtocolFeature> {
        use crate::ProtocolFeature::{FunctionTools, Images, Reasoning, ToolChoice};

        let current = |field| match self.field_confidence(model, field) {
            Some(FieldConfidence::Stale) => false,
            Some(FieldConfidence::Unverified) | None => !self.stale && self.sources.is_empty(),
            Some(_) => true,
        };
        let caps = self.capabilities_for(model);
        let declared = caps.protocol_features();
        let mut features = BTreeSet::new();
        if declared[&Images].available()
            && current("capabilities.inputModalities")
            && caps.input_modalities.iter().any(|v| v == "image")
        {
            features.insert(Images);
        }
        if declared[&FunctionTools].available() && current("capabilities.toolCall") {
            features.insert(FunctionTools);
            if declared[&ToolChoice].available() && current("capabilities.toolChoice") {
                features.insert(ToolChoice);
            }
        }
        if declared[&Reasoning].available()
            && (current("capabilities.reasoning")
                || !caps.reasoning_effort_levels.is_empty()
                    && current("capabilities.reasoningEffortLevels"))
        {
            features.insert(Reasoning);
        }
        features
    }

    /// Evaluate against this snapshot, not the time the shared field was built.
    /// A 304 or a failed refresh can change freshness without changing its value.
    pub fn field_confidence(&self, model: &str, field: &str) -> Option<FieldConfidence> {
        let row = self.resolve(model)?;
        self.evidence(row, field, row.field_provenance.get(field)?)
    }

    pub(super) fn evidence(
        &self,
        row: &ModelMetadata,
        field: &str,
        origin: &MetadataFieldProvenance,
    ) -> Option<FieldConfidence> {
        // Raw provenance can survive semantic validation (e.g. an output
        // larger than the merged context). Never grade a rejected value.
        let c = &row.capabilities;
        let accepted = match field {
            "capabilities.contextLimit" => c.context_limit.is_some(),
            "capabilities.inputLimit" => c.input_limit.is_some(),
            "capabilities.outputLimit" => c.output_limit.is_some(),
            "capabilities.reasoning" => c.reasoning.is_some(),
            "capabilities.reasoningMethod" => c.reasoning_method.is_some(),
            "capabilities.reasoningMethods" => !c.reasoning_methods.is_empty(),
            "capabilities.reasoningEffortLevels" => !c.reasoning_effort_levels.is_empty(),
            "capabilities.reasoningMandatory" => c.reasoning_mandatory.is_some(),
            "capabilities.reasoningDefaultEnabled" => c.reasoning_default_enabled.is_some(),
            "capabilities.reasoningBudgetMinTokens" => c.reasoning_budget_min_tokens.is_some(),
            "capabilities.reasoningBudgetMaxTokens" => c.reasoning_budget_max_tokens.is_some(),
            "capabilities.reasoningBudgetDefaultTokens" => {
                c.reasoning_budget_default_tokens.is_some()
            }
            "capabilities.defaultReasoningEffort" => c.default_reasoning_effort.is_some(),
            "capabilities.adaptiveThinking" => c.adaptive_thinking.is_some(),
            "capabilities.serviceTiers" => !c.service_tiers.is_empty(),
            "details.description" => row
                .details
                .as_ref()
                .is_some_and(|d| d.description.is_some()),
            _ => true,
        };
        accepted.then(|| self.grade(row, origin))
    }

    fn grade(&self, row: &ModelMetadata, origin: &MetadataFieldProvenance) -> FieldConfidence {
        if origin.source == "relay_protocol_policy" {
            return FieldConfidence::Policy;
        }
        let Some(status) = self.sources.get(origin.source.as_ref()) else {
            return FieldConfidence::Unverified;
        };
        if status.revision.is_none() || status.revision.as_deref() != origin.revision.as_deref() {
            return FieldConfidence::Unverified;
        }
        if status.stale {
            return FieldConfidence::Stale;
        }
        let fresh = |source: &str| {
            self.sources
                .get(source)
                .is_some_and(|s| !s.stale && s.revision.is_some())
        };
        if origin.conflicts.iter().any(|c| fresh(&c.source)) {
            return FieldConfidence::Disputed;
        }
        if origin
            .source_model_id
            .as_deref()
            .is_some_and(|id| !id.eq_ignore_ascii_case(&row.source_model_id))
        {
            return FieldConfidence::VersionAlias;
        }
        if matches!(origin.source.as_ref(), "openrouter" | "vercel" | "cerebras")
            && origin.source == row.provider
        {
            return FieldConfidence::Direct;
        }
        if origin.corroborated_by.iter().any(|source| fresh(source)) {
            return FieldConfidence::Corroborated;
        }
        FieldConfidence::Reference
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogQuality {
    pub providers: usize,
    pub all: CatalogCoverage,
    pub chat_and_responses: CatalogCoverage,
    pub conflicts_by_field: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogCoverage {
    pub records: usize,
    pub named: usize,
    pub context_limit: usize,
    pub input_limit: usize,
    pub output_limit: usize,
    pub tool_call_known: usize,
    pub reasoning_known: usize,
    pub reasoning_supported: usize,
    pub reasoning_method_known: usize,
    pub limit_conflicts: usize,
}

impl CatalogCoverage {
    fn observe(&mut self, row: &ModelMetadata, limit_conflict: bool) {
        let c = &row.capabilities;
        self.records += 1;
        self.named += usize::from(row.name.is_some());
        self.context_limit += usize::from(c.context_limit.is_some());
        self.input_limit += usize::from(c.input_limit.is_some());
        self.output_limit += usize::from(c.output_limit.is_some());
        self.tool_call_known += usize::from(c.tool_call.is_some());
        self.reasoning_known += usize::from(c.reasoning.is_some());
        if c.reasoning == Some(true) {
            self.reasoning_supported += 1;
            self.reasoning_method_known += usize::from(
                c.reasoning_methods
                    .iter()
                    .any(|m| *m != ReasoningMethod::Unknown),
            );
        }
        self.limit_conflicts += usize::from(limit_conflict);
    }
}

impl CatalogQuality {
    pub(super) fn measure<'a>(rows: impl Iterator<Item = &'a ModelMetadata>) -> Self {
        let mut quality = Self::default();
        let mut providers = BTreeSet::new();
        for row in rows {
            if !row.provider.is_empty() {
                providers.insert(row.provider.as_str());
            }
            let mut limit_conflict = false;
            for (field, origin) in row.field_provenance.iter() {
                if !origin.conflicts.is_empty() {
                    *quality
                        .conflicts_by_field
                        .entry(field.to_owned())
                        .or_default() += 1;
                    limit_conflict |= matches!(
                        field,
                        "capabilities.contextLimit"
                            | "capabilities.inputLimit"
                            | "capabilities.outputLimit"
                    );
                }
            }
            quality.all.observe(row, limit_conflict);
            if matches!(
                row.details.as_ref().and_then(|d| d.model_type.as_deref()),
                Some("chat" | "responses")
            ) {
                quality.chat_and_responses.observe(row, limit_conflict);
            }
        }
        quality.providers = providers.len();
        quality
    }
}

/// Deltas count scoped records, not fields. The small samples contain public
/// reference IDs only. Changes are observations, not claims of regressions.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogChange {
    pub previous_revision: Option<String>,
    pub revision: Option<String>,
    pub added: usize,
    pub removed: usize,
    pub lost_limits: usize,
    pub large_limit_changes: usize,
    pub lost_capabilities: usize,
    pub removed_examples: Vec<String>,
    pub limit_examples: Vec<String>,
    pub capability_examples: Vec<String>,
}

impl CatalogChange {
    pub(super) fn between(before: &ModelMetadataCatalog, after: &ModelMetadataCatalog) -> Self {
        let mut result = Self {
            previous_revision: before.revision.clone(),
            revision: after.revision.clone(),
            ..Default::default()
        };
        let sample = |ids: &mut Vec<String>, id: &str| {
            if ids.len() < 8 {
                ids.push(id.to_owned());
            }
        };
        for (id, row) in before.entries.iter() {
            let Some(next) = after.entries.get(id) else {
                result.removed += 1;
                sample(&mut result.removed_examples, id);
                continue;
            };
            let a = &row.capabilities;
            let b = &next.capabilities;
            let limits = [
                (a.context_limit, b.context_limit),
                (a.input_limit, b.input_limit),
                (a.output_limit, b.output_limit),
            ];
            let lost = limits
                .iter()
                .any(|(old, new)| old.is_some() && new.is_none());
            let jump = limits
                .into_iter()
                .any(|(old, new)| old.zip(new).is_some_and(|(x, y)| x.max(y) / 2 >= x.min(y)));
            result.lost_limits += usize::from(lost);
            result.large_limit_changes += usize::from(jump);
            if lost || jump {
                sample(&mut result.limit_examples, id);
            }
            if [
                (a.reasoning, b.reasoning),
                (a.tool_call, b.tool_call),
                (a.structured_output, b.structured_output),
                (a.streaming, b.streaming),
                (a.parallel_tool_call, b.parallel_tool_call),
                (a.tool_choice, b.tool_choice),
                (a.prompt_caching, b.prompt_caching),
                (a.attachment, b.attachment),
                (a.adaptive_thinking, b.adaptive_thinking),
            ]
            .into_iter()
            .any(|(old, new)| old == Some(true) && new != Some(true))
                || a.reasoning_effort_levels
                    .iter()
                    .any(|level| !b.reasoning_effort_levels.contains(level))
                || a.reasoning_methods
                    .iter()
                    .any(|m| *m != ReasoningMethod::Unknown && !b.reasoning_methods.contains(m))
                || a.input_modalities
                    .iter()
                    .any(|m| !b.input_modalities.contains(m))
                || a.output_modalities
                    .iter()
                    .any(|m| !b.output_modalities.contains(m))
                || a.service_tiers
                    .iter()
                    .any(|tier| !b.service_tiers.contains(tier))
            {
                result.lost_capabilities += 1;
                sample(&mut result.capability_examples, id);
            }
        }
        result.added = after.entries.len() + result.removed - before.entries.len();
        result
    }
}
