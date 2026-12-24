//! Detect structurally valid but truncated feeds before retiring good data.
use super::{ModelMetadataError, SourceEnvelope, SourceState};
use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub(super) struct Profile {
    records: usize,
    context: usize,
    input: usize,
    output: usize,
    tools: usize,
    reasoning: usize,
}

impl Profile {
    // Recompute on cache load; cached diagnostics must not control admission.
    pub(super) fn measure(source: usize, payload: &Value) -> Self {
        let mut profile = Self::default();
        let mut observe = |row: &Value| {
            profile.records += 1;
            let (context, input, output, tools, reasoning) = match source {
                2 => (
                    &row["context_length"],
                    &Value::Null,
                    &row["top_provider"]["max_completion_tokens"],
                    &row["supported_parameters"],
                    &row["reasoning"],
                ),
                3 => (
                    &Value::Null,
                    &row["max_input_tokens"],
                    &row["max_output_tokens"],
                    &row["supports_function_calling"],
                    &row["supports_reasoning"],
                ),
                4 => (
                    &row["limit"]["context"],
                    &row["limit"]["input"],
                    &row["limit"]["output"],
                    &row["capabilities"]["tools"]["supported"],
                    &row["capabilities"]["reasoning"]["supported"],
                ),
                5 => (
                    &row["context_window"],
                    &Value::Null,
                    &row["max_tokens"],
                    &row["tags"],
                    &row["reasoning_options"],
                ),
                6 => (
                    &row["limits"]["max_context_length"],
                    &Value::Null,
                    &row["limits"]["max_completion_tokens"],
                    &row["capabilities"]["tools"],
                    &row["capabilities"]["reasoning"],
                ),
                _ => (
                    &row["limit"]["context"],
                    &row["limit"]["input"],
                    &row["limit"]["output"],
                    &row["tool_call"],
                    &row["reasoning"],
                ),
            };
            let positive = |value: &Value| usize::from(value.as_u64().is_some_and(|n| n > 0));
            let present = |value: &Value| {
                usize::from(
                    value.is_boolean()
                        || value.as_array().is_some_and(|items| !items.is_empty())
                        || value.as_object().is_some_and(|fields| !fields.is_empty()),
                )
            };
            profile.context += positive(context);
            profile.input += positive(input);
            profile.output += positive(output);
            profile.tools += present(tools);
            profile.reasoning += present(reasoning);
        };
        match source {
            0 => {
                if let Ok((_, rows)) = super::super::parsing::metadata_records(payload) {
                    rows.map(|(_, row)| row).for_each(observe);
                }
            }
            1 | 4 => {
                for provider in payload.as_object().expect("validated providers").values() {
                    provider["models"]
                        .as_object()
                        .expect("validated models")
                        .values()
                        .for_each(&mut observe);
                }
            }
            3 => {
                for (id, row) in payload.as_object().expect("validated models") {
                    if id != "sample_spec" && row["litellm_provider"].is_string() {
                        observe(row);
                    }
                }
            }
            _ => payload["data"]
                .as_array()
                .expect("validated models")
                .iter()
                .for_each(observe),
        }
        profile
    }

    fn collapsed(&self, next: &Self) -> bool {
        // A small provider retiring a handful of models is normal. For a
        // substantial baseline, require a second download after a >=50% loss.
        [
            (self.records, next.records),
            (self.context, next.context),
            (self.input, next.input),
            (self.output, next.output),
            (self.tools, next.tools),
            (self.reasoning, next.reasoning),
        ]
        .into_iter()
        .any(|(old, new)| old >= 20 && new <= old / 2)
    }
}

pub(super) fn check(
    state: &mut SourceState,
    candidate: SourceEnvelope,
) -> Result<SourceEnvelope, ModelMetadataError> {
    if let Some(prior) = &state.envelope
        && state.error != Some(ModelMetadataError::InvalidCache)
        && prior.revision != candidate.revision
        && prior.profile.collapsed(&candidate.profile)
        && state.pending_revision.as_ref() != Some(&candidate.revision)
    {
        // Retain only the candidate hash. Retry with the accepted validators;
        // a 304 validates the old revision, never the held replacement.
        state.pending_revision = Some(candidate.revision);
        return Err(ModelMetadataError::SuspiciousReplacement);
    }
    Ok(candidate)
}
