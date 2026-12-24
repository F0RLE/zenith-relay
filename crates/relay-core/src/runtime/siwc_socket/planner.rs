use crate::json_fingerprint::JsonFingerprinter;
use crate::providers::chatgpt::SiwcToolTurn;
use crate::usage::{
    FullRequestReason, SocketCacheBaseline, SocketFrameBytes, SocketHistoryRejection,
    SocketOutputMismatch, SocketOutputReconciliation, SocketReplayItemKind, SocketSettingsChange,
};
use serde_json::{Value, json};

mod catalog;
pub(crate) use catalog::{CatalogReplay, NativeCatalog, SocketCatalogTools};
mod frame;
mod input_comparison;
#[cfg(debug_assertions)]
mod local_probe;
mod output_proof;
mod public_input;
pub(in crate::runtime) use public_input::PublicInputProof;
mod replay_item;
mod settings;
use replay_item::{CompletedItem, ItemFingerprint, ReplayItem};

const MAX_ITEMS: usize = 16_384;

pub(super) type Fingerprint = [u8; 32];

pub(super) fn fingerprint(value: &Value) -> Fingerprint {
    crate::json_fingerprint::canonical_sha256(value).expect("JSON serializes")
}

pub(crate) fn duplicate_turn(item: &Value) -> bool {
    ReplayItem::new(item).duplicate_turn()
}

/// Content-free proof of the complete native history, after all adapters.
pub(super) struct RequestState {
    settings: Fingerprint,
    non_tool_settings: Fingerprint,
    observed_settings: Option<Box<settings::Proof>>,
    observed_kinds: Option<Vec<SocketReplayItemKind>>,
    tool_turn: SiwcToolTurn,
    catalog_contract: Option<Fingerprint>,
    generated_slots: Vec<usize>,
    /// Sorted prepared positions of exact public outputs with a provider-proven
    /// duplicate turn trace. Client input alone can never establish one.
    witnessed_turns: Vec<usize>,
    verified_lookup_chain: bool,
    pub(super) web_search_declared: Option<bool>,
    inert_search: Option<catalog::InertSearch>,
    pub(super) catalog_disabled: bool,
    // Inactive schema proofs only. Never expose these as callable tools on
    // a disabled turn or carry them across a socket/authority boundary.
    disabled_proofs: Option<(Fingerprint, SocketCatalogTools)>,
    pub(super) catalog_tools: SocketCatalogTools,
    receipt: Option<catalog::Receipt>,
    input: Vec<ItemFingerprint>,
    prewarm: bool,
    diagnostics: bool,
    #[cfg(debug_assertions)]
    field_probe: Option<local_probe::FieldProbe>,
}

pub(super) struct Checkpoint {
    pub(super) catalog_approval: Option<super::CatalogCheckpointApproval>,
    pub(super) response_id: String,
    request: RequestState,
    cache_read: Option<CacheRead>,
    output: Vec<CompletedItem>,
    function_projections: Vec<(usize, Fingerprint, SocketOutputReconciliation)>,
    output_proofs: Vec<output_proof::OutputProof>,
}

#[derive(Default)]
pub(super) struct FrameMeasurement {
    pub(super) parts: SocketFrameBytes,
    root_tools: Option<u64>,
}

pub(super) struct Plan {
    pub(super) payload: String,
    pub(super) frame_bytes: Option<FrameMeasurement>,
    pub(super) public_input: Option<std::sync::Arc<PublicInputProof>>,
    pub(super) previous_web_search_declared: Option<bool>,
    pub(super) source_model: Option<String>,
    pub(super) state: RequestState,
    pub(super) full_request_reason: Option<FullRequestReason>,
    pub(super) settings_changes: Vec<SocketSettingsChange>,
    pub(super) input_comparison: Option<crate::usage::SocketInputComparison>,
    pub(super) prior_turn_omissions: Option<u32>,
    pub(super) materialized_turns: Option<u32>,
    pub(super) restored_tools: Option<u32>,
    pub(super) cache_baseline: Option<Box<SocketCacheBaseline>>,
    pub(super) output_mismatch: Option<SocketOutputMismatch>,
    pub(super) output_reconciled: Option<SocketOutputReconciliation>,
}

impl Plan {
    pub(super) fn repeated_tools_bytes(&self) -> Option<u64> {
        // Ordinary continuation requires equal settings, including root tools.
        // A text-only transition is the exception and can rewrite that array.
        if self.full_request_reason.is_some() || self.state.catalog_disabled {
            return None;
        }
        self.frame_bytes.as_ref()?.root_tools
    }
}

pub(super) struct PreparedRequest {
    request: Value,
    state: RequestState,
}

#[cfg(test)]
pub(super) fn parse(bytes: &[u8]) -> Option<PreparedRequest> {
    parse_observed(bytes, true)
}

pub(super) fn parse_observed(bytes: &[u8], diagnostics: bool) -> Option<PreparedRequest> {
    let mut request = crate::strict_json::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    let object = request.as_object_mut()?;
    if object.get("store") != Some(&Value::Bool(false))
        || object.get("stream") != Some(&Value::Bool(true))
        || object.contains_key("previous_response_id")
        || object.contains_key("background")
        || object.contains_key("stream_id")
        || object.contains_key("type")
        || object.contains_key("generate")
    {
        return None;
    }
    let input = object.remove("input")?;
    let items = input.as_array()?;
    if items.len() > MAX_ITEMS {
        return None;
    }
    object.remove("stream");
    let prewarm = object
        .get("prompt_cache_options")
        .and_then(|v| v.get("prewarm"))
        == Some(&Value::Bool(true));
    if prewarm
        && let Some(options) = object
            .get_mut("prompt_cache_options")
            .and_then(Value::as_object_mut)
    {
        options.remove("prewarm");
        if options.is_empty() {
            object.remove("prompt_cache_options");
        }
    }
    let (settings, non_tool_settings, observed_settings) =
        settings::fingerprints(object, diagnostics);
    // A single scratch buffer for the whole history, with an independent
    // canonical digest per item and per turn marker.
    let mut batch = JsonFingerprinter::new(&[], usize::MAX);
    let mut observed_kinds = diagnostics.then(|| Vec::with_capacity(items.len()));
    let input_proofs = items
        .iter()
        .map(|item| {
            let replay = ReplayItem::new(item);
            if let Some(kinds) = &mut observed_kinds {
                kinds.push(replay.input_kind());
            }
            replay.proof(&mut batch)
        })
        .collect();
    let state = RequestState {
        settings,
        non_tool_settings,
        observed_settings,
        observed_kinds,
        tool_turn: SiwcToolTurn::Other,
        catalog_contract: None,
        generated_slots: Vec::new(),
        witnessed_turns: Vec::new(),
        verified_lookup_chain: false,
        web_search_declared: None,
        inert_search: None,
        catalog_disabled: false,
        disabled_proofs: None,
        catalog_tools: SocketCatalogTools::default(),
        receipt: None,
        input: input_proofs,
        prewarm,
        diagnostics: false,
        #[cfg(debug_assertions)]
        field_probe: None,
    };
    object.insert("input".into(), input);
    if prewarm {
        object.insert("generate".into(), Value::Bool(false));
    }
    Some(PreparedRequest { request, state })
}

impl PreparedRequest {
    pub(super) fn with_tool_turn(mut self, turn: SiwcToolTurn) -> Self {
        self.state.tool_turn = turn;
        self
    }

    pub(super) fn is_prewarm(&self) -> bool {
        self.state.prewarm
    }

    pub(super) fn restore_http_catalog(
        mut self,
        catalog: Option<&dyn NativeCatalog>,
        remembered: Option<&SocketCatalogTools>,
    ) -> Option<(Vec<u8>, SocketCatalogTools)> {
        let input = self.request["input"]
            .as_array_mut()
            .expect("parsed input array");
        let (declaration, tools) = catalog_declaration(input, catalog, remembered)?;
        input.push(declaration);
        self.request["stream"] = Value::Bool(true);
        Some((
            serde_json::to_vec(&self.request).expect("JSON serializes"),
            tools,
        ))
    }

    pub(super) fn web_search_enabled(&self) -> bool {
        crate::tool_policy::responses_web_search_enabled(&self.request)
    }

    pub(super) fn session_key(
        &self,
        local_key: &str,
        candidate: &str,
        context: &str,
        url: &url::Url,
        workload: super::SocketScope,
    ) -> Option<Fingerprint> {
        let model = self.request.get("model")?.as_str()?;
        if model.trim().is_empty() {
            return None;
        }
        Some(fingerprint(&json!([
            local_key,
            candidate,
            context,
            url.as_str(),
            workload,
            model
        ])))
    }

    pub(super) fn with_diagnostics(mut self, enabled: bool, _client_context: Option<&str>) -> Self {
        self.state.diagnostics = enabled;
        #[cfg(debug_assertions)]
        {
            self.state.field_probe = _client_context
                .filter(|_| enabled)
                .and_then(local_probe::FieldProbe::for_context);
        }
        self
    }

    #[cfg(test)]
    pub(super) fn plan(self, previous: Option<&Checkpoint>) -> Plan {
        self.plan_catalog(previous, None, None)
    }

    #[cfg(test)]
    pub(super) fn plan_catalog(
        self,
        previous: Option<&Checkpoint>,
        native_catalog: Option<&dyn NativeCatalog>,
        remembered: Option<&SocketCatalogTools>,
    ) -> Plan {
        self.plan_with_origin(previous, native_catalog, remembered, None)
    }

    pub(super) fn plan_with_origin(
        self,
        previous: Option<&Checkpoint>,
        native_catalog: Option<&dyn NativeCatalog>,
        remembered: Option<&SocketCatalogTools>,
        origin: Option<&crate::protocol::NativeReplayOrigin>,
    ) -> Plan {
        let Self {
            mut request,
            mut state,
        } = self;
        let catalog = native_catalog.map(NativeCatalog::replay);
        // Discovery replaces the ordinary prepared body and owns its own
        // declaration positions, lookup receipts and approval checks.
        if catalog.is_some() || state.prewarm {
            state.tool_turn = SiwcToolTurn::Other;
        }
        state.catalog_contract = catalog.map(CatalogReplay::contract);
        state.generated_slots = catalog
            .map(CatalogReplay::generated_slots)
            .unwrap_or_default();
        state.catalog_tools = catalog.map(CatalogReplay::lookup_tools).unwrap_or_default();
        state.receipt = catalog.and_then(CatalogReplay::receipt);
        let object = request.as_object_mut().expect("parsed request object");
        state.inert_search = catalog.and_then(|_| catalog::InertSearch::from_root(object));
        let replayed = object["input"].as_array().expect("parsed input array");
        let internal = catalog.is_some_and(CatalogReplay::is_lookup_round);
        let previous = previous.filter(|checkpoint| {
            checkpoint
                .catalog_approval
                .as_ref()
                .is_none_or(|approval| approval.permits_continuation(internal))
        });
        // Ordinary tools can stay on this socket only for Codex's explicit
        // text compaction. This signal never proves any part of the history.
        let compact_ordinary = state.tool_turn == SiwcToolTurn::TextCompaction
            && previous
                .is_some_and(|old| matches!(old.request.tool_turn, SiwcToolTurn::Ordinary { .. }));
        let text_transition = previous.filter(|old| {
            catalog.is_none()
                && !state.prewarm
                && !old.request.prewarm
                && (compact_ordinary
                    || old.request.catalog_disabled
                    || old.request.disabled_proofs.is_some()
                    || (old.request.catalog_contract.is_some()
                        && old.catalog_approval.as_ref().is_some_and(|a| a.is_public())))
                && state.non_tool_settings == old.request.non_tool_settings
                && catalog::text_only(object, replayed)
        });
        // A history mismatch still requires the full, unmodified text request.
        // Keep only inactive hashes for a later return, not the old authority,
        // previous_response_id, or an assumption that the history matched.
        state.disabled_proofs = text_transition.and_then(|old| {
            old.request
                .disabled_proofs
                .clone()
                .or_else(|| old.reusable_catalog())
        });
        let disable_catalog = text_transition.is_some_and(|old| {
            compact_ordinary
                || old.request.catalog_disabled
                || old.request.catalog_contract.is_some()
        });
        let mut mismatch_index = None;
        let mut history_rejection = None;
        let mut prior_input = catalog::PriorInputCheck::default();
        let mut reject_history = |stage| {
            history_rejection = Some(stage);
            FullRequestReason::SocketHistoryChanged
        };
        let continuation = previous
            .ok_or(FullRequestReason::SocketCheckpointUnavailable)
            .and_then(|previous| {
                if !disable_catalog
                    && (previous.request.catalog_disabled
                        || state.settings != previous.request.settings
                        || state.catalog_contract != previous.request.catalog_contract)
                {
                    return Err(FullRequestReason::SocketSettingsChanged);
                }
                let loaded = &previous.request.catalog_tools;
                let (mut offset, mut witnesses) = if internal {
                    if !catalog.is_some_and(|c| c.follows_lookup(&previous.response_id)) {
                        return Err(reject_history(SocketHistoryRejection::LookupParent));
                    }
                    let prior = &previous.request;
                    let len = prior.input.len();
                    state
                        .input
                        .starts_with(&prior.input)
                        .then(|| (len, prior.inherited_turns(len, replayed)))
                        .ok_or(SocketHistoryRejection::LookupPrefix)
                } else if !loaded.reusable() {
                    Err(SocketHistoryRejection::ToolLimit)
                } else {
                    CatalogReplay::public_prefix(
                        previous,
                        &state,
                        replayed,
                        disable_catalog && !previous.request.catalog_disabled,
                        &mut prior_input,
                    )
                }
                .map_err(&mut reject_history)?;
                let public_output = !internal
                    && (catalog.is_some() || disable_catalog)
                    && previous
                        .catalog_approval
                        .as_ref()
                        .is_some_and(|a| a.is_public());
                let mut reconciled = prior_input
                    .omissions
                    .filter(|&count| state.diagnostics && count > 0)
                    .map(|_| SocketOutputReconciliation::OmittedDuplicateTurnMetadata);
                for (index, expected) in previous.output.iter().enumerate() {
                    if !internal && let Some(catalog) = catalog {
                        let stage = SocketHistoryRejection::GeneratedDeclaration;
                        offset = catalog
                            .before_output(offset, replayed, loaded)
                            .ok_or_else(|| reject_history(stage))?;
                    }
                    let at = offset;
                    offset += 1;
                    let Some((replay, omitted_turn)) = state.input.get(at).and_then(|replay| {
                        Some((replay, expected.match_metadata(replay, &replayed[at])?))
                    }) else {
                        mismatch_index = Some((index, at));
                        return Err(FullRequestReason::SocketOutputChanged);
                    };
                    if replay.content != expected.proof.content {
                        let Some((_, _, reason)) = previous
                            .function_projections
                            .iter()
                            .find(|(i, proof, _)| *i == index && replay.content == *proof)
                        else {
                            mismatch_index = Some((index, at));
                            return Err(FullRequestReason::SocketOutputChanged);
                        };
                        reconciled = Some(merge_reconciliation(reconciled, *reason));
                    }
                    if public_output && expected.witnesses_turn(replay, &replayed[at]) {
                        witnesses.push(at);
                    }
                    if state.diagnostics && omitted_turn {
                        prior_input.output_turn_omissions += 1;
                        reconciled = Some(merge_reconciliation(
                            reconciled,
                            SocketOutputReconciliation::OmittedDuplicateTurnMetadata,
                        ));
                    }
                    if state.diagnostics
                        && let Some(omission) = expected.proof.markers.omission(replay.markers)
                    {
                        reconciled = Some(merge_reconciliation(reconciled, omission));
                    }
                    if state.diagnostics
                        && let Some(omission) =
                            previous.output_proofs.get(index).and_then(|proof| {
                                proof.recognized_omission(&replayed[at], omitted_turn)
                            })
                    {
                        reconciled = Some(merge_reconciliation(reconciled, omission));
                    }
                }
                // A new client declaration can replace a live namespace. Don't
                // carry private definitions across an unproven override.
                if !internal
                    && !loaded.is_empty()
                    && replayed[offset..].iter().any(|item| {
                        matches!(
                            item["type"].as_str(),
                            Some("additional_tools" | "tool_search_output")
                        )
                    })
                {
                    return Err(reject_history(SocketHistoryRejection::ToolOverride));
                }
                let prewarmed =
                    previous.request.prewarm && previous.output.is_empty() && !state.prewarm;
                if state.input.len() <= offset && !(prewarmed && state.input.len() == offset) {
                    return Err(FullRequestReason::SocketNoNewInput);
                }
                Ok((offset, previous, reconciled, witnesses))
            });
        let full_request_reason = continuation.as_ref().err().copied();
        let input_comparison = previous
            .filter(|old| {
                state.diagnostics && old.request.diagnostics && full_request_reason.is_some()
            })
            .and_then(|old| {
                input_comparison::compare(
                    old,
                    &state,
                    history_rejection,
                    prior_input.first_unverified,
                )
            });
        let settings_changes = previous
            .filter(|_| {
                state.diagnostics
                    && (disable_catalog
                        || full_request_reason == Some(FullRequestReason::SocketSettingsChanged))
            })
            .map(|old| settings::changes(&old.request, &state))
            .unwrap_or_default();
        let output_mismatch = (state.diagnostics
            && full_request_reason == Some(FullRequestReason::SocketOutputChanged))
        .then(|| {
            let previous = previous?;
            let (index, at) = mismatch_index?;
            let replay = replayed.get(at);
            let mismatch = previous.output_proofs.get(index)?.mismatch(index, replay);
            #[cfg(debug_assertions)]
            if state.field_probe.is_some()
                && let Some(probe) = &previous.request.field_probe
                && let Some(name) = probe.removed_name(&mismatch, replay)
            {
                local_probe::show_once(name);
            }
            Some(mismatch)
        })
        .flatten();
        let mut output_reconciled = None;
        let mut cache_baseline = None;
        let mut materialized_turns = None;
        let mut restored_tools = None;
        let mut public_input = None;
        if let Ok((offset, previous, reconciled, witnesses)) = continuation {
            state.witnessed_turns = witnesses;
            state.verified_lookup_chain =
                internal && catalog.is_some_and(|catalog| catalog.extends_lookup_chain(previous));
            // Returning to a parked socket can send several intervening public
            // turns. Only the new suffix can add witnesses, never the old prefix.
            if !previous.request.prewarm
                && previous
                    .catalog_approval
                    .as_ref()
                    .is_some_and(|a| a.is_public())
            {
                materialized_turns = state.record_materialized_turns(origin, object, offset);
            }
            if state.verified_lookup_chain {
                // A private lookup tail cannot certify any additional items.
                public_input = previous
                    .catalog_approval
                    .as_ref()
                    .and_then(|a| a.public_input.clone());
            } else if !internal && !previous.request.prewarm {
                public_input = state.public_input_proof(object, origin);
            }
            // A delta retains that socket's private definitions. A full send
            // starts with only the definitions declared in its own history.
            if disable_catalog {
                state.catalog_disabled = true;
                // Preserve a cacheable declaration, never permission to call it.
                // The client's parallel restriction remains binding.
                state.inert_search = catalog::InertSearch::continuation(previous, replayed, offset);
                let tools = state
                    .inert_search
                    .map_or_else(|| json!([]), catalog::InertSearch::tools);
                object.insert("tools".into(), tools);
                object.insert("tool_choice".into(), json!("none"));
            } else {
                let mut loaded = previous.request.catalog_tools.clone();
                loaded.extend(&state.catalog_tools);
                state.catalog_tools = loaded;
            }
            if state.diagnostics {
                output_reconciled = reconciled;
                // The exact public prefix fast path needs no second scan. A
                // private lookup round did not run the public replay checks.
                let output_omissions = (!internal).then(|| {
                    prior_input.omissions.get_or_insert(0);
                    prior_input.output_turn_omissions
                });
                cache_baseline = previous.cache_baseline(&state, object, offset, output_omissions);
            }
            object.insert("previous_response_id".into(), json!(previous.response_id));
            object
                .get_mut("input")
                .and_then(Value::as_array_mut)
                .expect("parsed input array")
                .drain(..offset);
        } else {
            // A full frame replaces the entire prefix even on a reused socket
            // (e.g. when tools return). Start from the exact scoped snapshot,
            // not the previous socket's witnesses or response identifier.
            materialized_turns = state.record_materialized_turns(origin, object, 0);
            // Reactivation stays a full send. Rebuild only exact, still
            // declared definitions from this request, just as on reconnect.
            let returning = previous
                .filter(|_| !internal && !state.prewarm)
                .and_then(|old| old.request.disabled_proofs.as_ref())
                .filter(|(contract, _)| Some(*contract) == state.catalog_contract)
                .map(|(_, proofs)| proofs);
            if let Some((declaration, proofs)) =
                catalog_declaration(replayed, native_catalog, returning.or(remembered))
            {
                // Only the wire gets this declaration. Logical replay still uses
                // the client history, with proofs for the socket's extra tools.
                restored_tools = state.diagnostics.then(|| proofs.count());
                state.catalog_tools.extend(&proofs);
                object["input"].as_array_mut().unwrap().push(declaration);
            }
        }
        object.insert("type".into(), json!("response.create"));
        let prior_turn_omissions = prior_input.omissions.filter(|_| state.diagnostics);
        let source_model = object
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned);
        state.web_search_declared = state
            .diagnostics
            .then(|| crate::tool_policy::responses_web_search_declared(&request));
        let (payload, frame_bytes) = frame::encode(&request, state.diagnostics);
        Plan {
            source_model,
            public_input,
            previous_web_search_declared: previous
                .filter(|_| settings_changes.contains(&SocketSettingsChange::CatalogRemoved))
                .and_then(|old| old.request.web_search_declared),
            payload,
            frame_bytes,
            state,
            full_request_reason,
            settings_changes,
            input_comparison,
            prior_turn_omissions,
            materialized_turns,
            restored_tools,
            cache_baseline,
            output_mismatch,
            output_reconciled,
        }
    }
}

fn catalog_declaration(
    input: &[Value],
    catalog: Option<&dyn NativeCatalog>,
    remembered: Option<&SocketCatalogTools>,
) -> Option<(Value, SocketCatalogTools)> {
    if input.len() >= MAX_ITEMS {
        return None;
    }
    catalog?.restore_tools(remembered?, input)
}

struct CacheRead {
    input: u64,
    cached: u64,
    prefix_mismatch_count: Option<u32>,
    completed: std::time::Instant,
}

impl CacheRead {
    fn observed(response: &Value) -> Option<Self> {
        // Only the native terminal usage pair belongs to this physical parent.
        // A sparse terminal or inconsistent counters cannot seed a comparison.
        let usage = response.get("usage")?;
        let input = usage["input_tokens"].as_u64()?;
        let cached = usage["input_tokens_details"]["cached_tokens"].as_u64()?;
        (cached <= input).then(|| Self {
            input,
            cached,
            prefix_mismatch_count: response["input_transformations"]
                .as_array()
                .and_then(|items| {
                    crate::usage::ReasoningRemovals::observe(items).exact_prefix_mismatch_count()
                }),
            completed: std::time::Instant::now(),
        })
    }
}

impl Checkpoint {
    pub(super) fn prewarm_only(&self) -> bool {
        self.request.prewarm
    }

    fn cache_baseline(
        &self,
        next: &RequestState,
        object: &serde_json::Map<String, Value>,
        offset: usize,
        output_turn_omissions: Option<u32>,
    ) -> Option<Box<SocketCacheBaseline>> {
        let prior = self.cache_read.as_ref()?;
        let suffix = next.observed_kinds.as_ref()?.get(offset..)?;
        let changes = |state: &RequestState| {
            state
                .observed_settings
                .as_ref()
                .filter(|_| next.catalog_disabled && self.request.catalog_contract.is_some())
                .map(|proof| proof.catalog_wire_changes(object))
        };
        Some(Box::new(SocketCacheBaseline {
            previous_input_tokens: prior.input,
            previous_cached_input_tokens: prior.cached,
            previous_prefix_mismatch_count: prior.prefix_mismatch_count,
            age_ms: prior.completed.elapsed().as_millis() as u64,
            suffix_items: suffix.len() as u32,
            first_suffix_kind: *suffix.first()?,
            second_suffix_kind: suffix
                .get(1)
                .copied()
                .filter(|_| next.catalog_disabled && self.request.catalog_contract.is_some()),
            lookup_round: next.receipt.is_some(),
            previous_lookup_round: self.request.receipt.is_some(),
            output_turn_omissions,
            catalog_wire_changes: changes(&self.request),
            catalog_frame_rewrites: changes(next),
            comparison_matches_checkpoint: object
                .get("prompt_cache_options")
                .and_then(|options| options.get("comparison_response_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(|id| id == self.response_id),
        }))
    }

    pub(super) fn can_attest_output(&self) -> bool {
        !self.request.prewarm
            && (self.request.receipt.is_none() || self.request.verified_lookup_chain)
    }

    pub(super) fn reusable_catalog(&self) -> Option<(Fingerprint, SocketCatalogTools)> {
        let tools = &self.request.catalog_tools;
        if tools.is_empty() || !tools.reusable() {
            return None;
        }
        Some((self.request.catalog_contract?, tools.clone()))
    }
}

fn merge_reconciliation(
    previous: Option<SocketOutputReconciliation>,
    next: SocketOutputReconciliation,
) -> SocketOutputReconciliation {
    use SocketOutputReconciliation::*;
    match (previous, next) {
        (None, _) => next,
        (Some(prior), _) if prior == next => prior,
        (Some(prior), _) => {
            let function_only = |reason| {
                matches!(
                    reason,
                    OmittedCompletedFunctionStatus
                        | OmittedParsedFunctionArguments
                        | OmittedOptionalFunctionFields
                )
            };
            if function_only(prior) && function_only(next) {
                OmittedOptionalFunctionFields
            } else {
                OmittedAllowlistedOutputFields
            }
        }
    }
}

impl RequestState {
    pub(super) fn complete(self, response: &Value) -> Option<Checkpoint> {
        if crate::protocol::completion::ResponseCompletion::for_protocol(
            crate::WireApi::Responses,
            response,
        ) != crate::protocol::completion::ResponseCompletion::Completed
        {
            return None;
        }
        let id = response.get("id")?.as_str()?;
        let output = response.get("output")?.as_array()?;
        if id.is_empty()
            || id.len() > 256
            || (output.is_empty() && !self.prewarm)
            || output.len() > MAX_ITEMS
        {
            return None;
        }
        let mut checkpoint = Checkpoint {
            catalog_approval: None,
            cache_read: if self.diagnostics && !self.prewarm {
                CacheRead::observed(response)
            } else {
                None
            },
            request: self,
            output: Vec::with_capacity(output.len()),
            function_projections: Vec::new(),
            output_proofs: Vec::new(),
            response_id: id.to_owned(),
        };
        #[cfg(debug_assertions)]
        if let Some(probe) = &mut checkpoint.request.field_probe
            && let Some(first) = output.first()
        {
            probe.capture(first);
        }
        for (index, item) in output.iter().enumerate() {
            let replay = ReplayItem::new(item);
            checkpoint.output.push(replay.completed());
            if checkpoint.request.diagnostics && index < output_proof::MAX_ITEMS {
                checkpoint
                    .output_proofs
                    .push(output_proof::OutputProof::new(&replay));
            }
            let remaining = 3 * output_proof::MAX_ITEMS - checkpoint.function_projections.len();
            if remaining != 0 {
                checkpoint.function_projections.extend(
                    output_proof::function_projections(&replay)
                        .take(remaining)
                        .map(|(proof, reason)| (index, proof, reason)),
                );
            }
        }
        Some(checkpoint)
    }
}
