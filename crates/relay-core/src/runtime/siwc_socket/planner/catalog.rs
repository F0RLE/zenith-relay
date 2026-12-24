use super::{CompletedItem, Fingerprint, ItemFingerprint, ReplayItem, RequestState};
use crate::usage::SocketHistoryRejection;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

// A public turn can inherit at most this many tools. Internal rounds may add
// up to another turn's lookup budget before the next public turn starts fresh.
const MAX_REUSABLE_TOOLS: usize = 64;
const MAX_VISIBLE_ITEMS: usize = 128;

/// The only root declaration we can reconstruct without retaining client
/// content. Never carry filters, locations, arbitrary schemas or other tools.
#[derive(Clone, Copy)]
pub(super) struct InertSearch {
    external: Option<bool>,
    size: Option<&'static str>,
}

impl InertSearch {
    pub(super) fn from_root(object: &Map<String, Value>) -> Option<Self> {
        let [tool] = object.get("tools")?.as_array()?.as_slice() else {
            return None;
        };
        if tool["type"] != "web_search" {
            return None;
        }
        let external = match tool.get("external_web_access") {
            None => None,
            Some(value) => Some(value.as_bool()?),
        };
        let size = match tool.get("search_context_size") {
            None => None,
            Some(value) => Some(match value.as_str()? {
                "low" => "low",
                "medium" => "medium",
                "high" => "high",
                _ => return None,
            }),
        };
        let expected = 1 + usize::from(external.is_some()) + usize::from(size.is_some());
        (tool.as_object()?.len() == expected).then_some(Self { external, size })
    }

    /// Called only after proving the public prefix and every output item.
    /// The first disabled turn must return a call from that exact output.
    pub(super) fn continuation(
        previous: &super::Checkpoint,
        input: &[Value],
        offset: usize,
    ) -> Option<Self> {
        let search = previous.request.inert_search?;
        if previous.request.catalog_disabled {
            return Some(search);
        }
        let result = input.get(offset)?;
        let kind = match result["type"].as_str()? {
            "function_call_output" => "function_call",
            "custom_tool_call_output" => "custom_tool_call",
            _ => return None,
        };
        let id = result["call_id"].as_str().filter(|id| !id.is_empty())?;
        let output = input.get(offset.checked_sub(previous.output.len())?..offset)?;
        output
            .iter()
            .any(|item| item["type"] == kind && item["call_id"] == id)
            .then_some(search)
    }

    pub(super) fn tools(self) -> Value {
        let mut search = serde_json::json!({"type":"web_search"});
        if let Some(external) = self.external {
            search["external_web_access"] = Value::Bool(external);
        }
        if let Some(size) = self.size {
            search["search_context_size"] = Value::String(size.into());
        }
        Value::Array(vec![search])
    }
}

/// Exact definitions proven by Relay's native catalog dispatch.
/// Only hashes survive the request, not schemas or client tool names.
#[derive(Clone, Default)]
pub(crate) struct SocketCatalogTools(Arc<BTreeMap<Fingerprint, Fingerprint>>);

impl SocketCatalogTools {
    pub(crate) fn proof(
        tool: &Map<String, Value>,
        namespace: Option<(&str, Option<&Map<String, Value>>)>,
    ) -> Fingerprint {
        let schema = fingerprint_fields(
            tool.iter()
                .filter(|(key, _)| key.as_str() != "defer_loading"),
        );
        let group = namespace.map(|(name, header)| {
            let fields = fingerprint_fields(
                header
                    .into_iter()
                    .flatten()
                    .filter(|(key, _)| !matches!(key.as_str(), "type" | "name" | "tools")),
            );
            (name, fields)
        });
        crate::json_fingerprint::sha256(&(group, schema)).expect("tool proof serializes")
    }

    pub(crate) fn key(name: &str, namespace: Option<&str>) -> Fingerprint {
        let mut hash = Sha256::new();
        hash.update(
            namespace
                .map_or(0, |name| name.len() as u64 + 1)
                .to_le_bytes(),
        );
        if let Some(namespace) = namespace {
            hash.update(namespace.as_bytes());
        }
        hash.update(name.as_bytes());
        hash.finalize().into()
    }

    pub(crate) fn get(&self, name: &str, namespace: Option<&str>) -> Option<Fingerprint> {
        self.0.get(&Self::key(name, namespace)).copied()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn count(&self) -> u32 {
        self.0.len() as u32
    }

    pub(super) fn reusable(&self) -> bool {
        self.0.len() <= MAX_REUSABLE_TOOLS
    }

    pub(super) fn extend(&mut self, other: &Self) {
        if self.is_empty() {
            self.0 = other.0.clone();
        } else if !other.is_empty() {
            Arc::make_mut(&mut self.0).extend(other.0.iter().map(|(&key, &proof)| (key, proof)));
        }
    }

    pub(crate) fn from_proofs(
        proofs: impl IntoIterator<Item = (Fingerprint, Fingerprint)>,
    ) -> Self {
        Self(Arc::new(proofs.into_iter().collect()))
    }

    pub(super) fn accounts_for(&self, declaration: &Value) -> bool {
        let Some([tool]) = declaration["tools"].as_array().map(Vec::as_slice) else {
            return false;
        };
        let (tool, namespace) = if tool["type"] == "namespace" {
            let Some((name, [member])) = tool["name"]
                .as_str()
                .zip(tool["tools"].as_array().map(Vec::as_slice))
            else {
                return false;
            };
            (member, Some((name, tool.as_object())))
        } else {
            (tool, None)
        };
        tool["name"]
            .as_str()
            .and_then(|name| self.get(name, namespace.map(|(name, _)| name)))
            .zip(tool.as_object())
            .is_some_and(|(proof, tool)| proof == Self::proof(tool, namespace))
    }
}

fn fingerprint_fields<'a>(fields: impl Iterator<Item = (&'a String, &'a Value)>) -> Fingerprint {
    // Schema property order belongs to the provider-visible definition.
    crate::json_fingerprint::sha256(&fields.collect::<Vec<_>>()).expect("tool fields serialize")
}

pub(crate) trait NativeCatalog: Sync {
    fn replay(&self) -> &CatalogReplay;
    fn restore_tools(
        &self,
        remembered: &SocketCatalogTools,
        input: &[Value],
    ) -> Option<(Value, SocketCatalogTools)>;
}

/// Local metadata from native catalog preparation, never parsed from client JSON.
pub(crate) struct CatalogReplay {
    pub(super) contract: Fingerprint,
    generated: Vec<usize>,
    lookup: Option<Lookup>,
}

struct Lookup {
    base_len: usize,
    last_response_id: Option<String>,
    tools: SocketCatalogTools,
    supported: bool,
    parent_receipt: Option<Receipt>,
    receipt: Receipt,
}

#[derive(Default)]
pub(super) struct PriorInputCheck {
    pub(super) omissions: Option<u32>,
    pub(super) output_turn_omissions: u32,
    pub(super) first_unverified: Option<usize>,
}

impl PriorInputCheck {
    /// Indices are the entire prepared prefix for an unchanged catalog. Only
    /// removal projects away the headers and generated declaration slots.
    fn verify(
        &mut self,
        prior: &RequestState,
        indices: impl Iterator<Item = usize>,
        input: &[ItemFingerprint],
        raw: &[Value],
    ) -> Result<usize, SocketHistoryRejection> {
        let mut next = 0;
        let mut omissions = 0;
        for i in indices {
            let Some(replay) = input.get(next) else {
                self.first_unverified.get_or_insert(i);
                return Err(SocketHistoryRejection::PriorInput);
            };
            let original = &prior.input[i];
            if replay != original {
                if prior.witnessed_turns.binary_search(&i).is_ok()
                    && original.differs_only_by_turn(replay, &raw[next])
                {
                    omissions += 1;
                } else {
                    self.first_unverified.get_or_insert(i);
                }
            }
            next += 1;
        }
        // Keep the count even if a later, independent change blocks reuse.
        self.omissions = Some(omissions);
        if self.first_unverified.is_some() {
            return Err(SocketHistoryRejection::PriorInput);
        }
        Ok(next)
    }
}

pub(super) type Receipt = Arc<OnceLock<PublicHistory>>;

pub(super) struct PublicHistory {
    response_id: String,
    base_len: usize,
    visible: Vec<CompletedItem>,
}

impl CatalogReplay {
    /// The eager declaration and index inserted by native discovery preparation.
    pub(crate) const HEADER_ITEMS: usize = 2;

    pub(crate) fn new(tools: &Value) -> Self {
        Self {
            contract: crate::json_fingerprint::sha256(tools).expect("catalog serializes"),
            generated: Vec::new(),
            lookup: None,
        }
    }

    pub(in crate::runtime::siwc_socket) fn contract(&self) -> Fingerprint {
        self.contract
    }

    pub(crate) fn generated_declaration(&mut self, index: usize) {
        self.generated.push(index);
    }

    pub(super) fn generated_slots(&self) -> Vec<usize> {
        self.generated.clone()
    }

    pub(crate) fn record_lookup(
        &mut self,
        input_len: usize,
        response_id: Option<&str>,
        tools: impl IntoIterator<Item = (Fingerprint, Fingerprint)>,
        supported: bool,
    ) {
        // Only the last, publicly completed generation may certify its socket.
        if let Some(lookup) = &mut self.lookup {
            lookup.parent_receipt = Some(std::mem::take(&mut lookup.receipt));
        }
        let lookup = self.lookup.get_or_insert_with(|| Lookup {
            base_len: input_len,
            last_response_id: None,
            tools: SocketCatalogTools::default(),
            supported: true,
            parent_receipt: None,
            receipt: Receipt::default(),
        });
        lookup.last_response_id = response_id.filter(|id| id.len() <= 256).map(str::to_owned);
        lookup.supported &= supported;
        Arc::make_mut(&mut lookup.tools.0).extend(tools);
    }

    pub(super) fn lookup_tools(&self) -> SocketCatalogTools {
        self.lookup
            .as_ref()
            .map(|l| l.tools.clone())
            .unwrap_or_default()
    }

    pub(super) fn is_lookup_round(&self) -> bool {
        self.lookup.is_some()
    }

    pub(super) fn follows_lookup(&self, response_id: &str) -> bool {
        self.lookup
            .as_ref()
            .and_then(|lookup| lookup.last_response_id.as_deref())
            == Some(response_id)
    }

    /// Only a successful private delta can extend the proof. A full send
    /// midway through discovery can still have a valid public receipt, but
    /// cannot attest to the origin of all the earlier visible outputs.
    pub(super) fn extends_lookup_chain(&self, previous: &super::Checkpoint) -> bool {
        let Some(lookup) = &self.lookup else {
            return false;
        };
        let prior = &previous.request;
        previous
            .catalog_approval
            .as_ref()
            .is_some_and(|a| a.is_lookup())
            && match (&lookup.parent_receipt, &prior.receipt) {
                (None, None) => lookup.base_len == prior.input.len(),
                (Some(parent), Some(receipt)) => {
                    prior.verified_lookup_chain && Arc::ptr_eq(parent, receipt)
                }
                _ => false,
            }
    }

    pub(crate) fn confirm(&self, response: &Value, visible: &[Value]) {
        let Some(lookup) = self.lookup.as_ref().filter(|l| l.supported) else {
            return;
        };
        let Some(id) = response["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            return;
        };
        if visible.len() <= MAX_VISIBLE_ITEMS {
            let _ = lookup.receipt.set(PublicHistory {
                response_id: id.to_owned(),
                base_len: lookup.base_len,
                visible: visible
                    .iter()
                    .map(|i| ReplayItem::new(i).completed())
                    .collect(),
            });
        }
    }

    pub(super) fn receipt(&self) -> Option<Receipt> {
        Some(Arc::clone(&self.lookup.as_ref()?.receipt))
    }

    pub(in crate::runtime::siwc_socket) fn public_receipt_confirmed(&self) -> bool {
        self.lookup
            .as_ref()
            .is_none_or(|lookup| lookup.receipt.get().is_some())
    }

    pub(super) fn replay_base(
        previous: &super::Checkpoint,
    ) -> Result<(&[ItemFingerprint], &[CompletedItem]), SocketHistoryRejection> {
        let prior = &previous.request;
        let Some(receipt) = &prior.receipt else {
            return Ok((&prior.input, &[]));
        };
        let history = receipt
            .get()
            .filter(|h| h.response_id == previous.response_id)
            .ok_or(SocketHistoryRejection::LookupReceipt)?;
        let base = prior
            .input
            .get(..history.base_len)
            .ok_or(SocketHistoryRejection::LookupReceipt)?;
        Ok((base, &history.visible))
    }

    pub(super) fn public_prefix(
        previous: &super::Checkpoint,
        current: &RequestState,
        raw: &[Value],
        drop_catalog: bool,
        check: &mut PriorInputCheck,
    ) -> Result<(usize, Vec<usize>), SocketHistoryRejection> {
        use SocketHistoryRejection::*;
        let (base, visible) = Self::replay_base(previous)?;
        let prior = &previous.request;
        let input = &current.input;
        let (mut index, mut witnesses) = if drop_catalog {
            let indices = prior
                .public_indices(base.len())
                .ok_or(GeneratedDeclaration)?;
            let mut retained = Vec::new();
            let projected = indices.enumerate().map(|(at, i)| {
                // The disabled checkpoint has no headers or generated slots.
                // Project only proofs still present in this exact public replay.
                if prior.witnessed_turns.binary_search(&i).is_ok()
                    && raw.get(at).is_some_and(retains_turn)
                {
                    retained.push(at);
                }
                i
            });
            (check.verify(prior, projected, input, raw)?, retained)
        } else {
            if !input.starts_with(base) {
                // Only an approved catalog or its already restricted chain
                // can lose a witnessed duplicate. Never elide declarations.
                let unchanged = current.catalog_contract.is_some()
                    && current.catalog_contract == prior.catalog_contract
                    && previous
                        .catalog_approval
                        .as_ref()
                        .is_some_and(|a| a.is_public());
                if current.prewarm
                    || prior.prewarm
                    || !(unchanged || prior.catalog_disabled && current.catalog_contract.is_none())
                {
                    return Err(PriorInput);
                }
                check.verify(prior, 0..base.len(), input, raw)?;
            }
            (base.len(), prior.inherited_turns(base.len(), raw))
        };
        let witness_visible = prior.verified_lookup_chain
            && previous
                .catalog_approval
                .as_ref()
                .is_some_and(|a| a.is_public());
        for expected in visible {
            let replay = input.get(index).ok_or(VisibleLookupOutput)?;
            let item = &raw[index];
            if replay.content != expected.proof.content {
                return Err(VisibleLookupOutput);
            }
            let omitted = expected
                .match_metadata(replay, item)
                .ok_or(VisibleLookupOutput)?;
            if current.diagnostics && omitted {
                check.output_turn_omissions += 1;
            }
            // The receipt exposes only public items, in public replay order.
            // Never copy positions from the private lookup tail.
            if witness_visible && expected.witnesses_turn(replay, item) {
                witnesses.push(index);
            }
            index += 1;
        }
        Ok((index, witnesses))
    }

    pub(super) fn before_output(
        &self,
        index: usize,
        raw: &[Value],
        loaded: &SocketCatalogTools,
    ) -> Option<usize> {
        if self.generated.binary_search(&index).is_err() {
            return Some(index);
        }
        // Never elide a client declaration. This one was reconstructed by
        // Relay for standalone replay and the same definition is on the socket.
        loaded.accounts_for(raw.get(index)?).then_some(index + 1)
    }
}

fn retains_turn(item: &Value) -> bool {
    item.get("metadata").is_some() && super::replay_item::consistent_turn(item)
}

impl RequestState {
    /// Recheck the whole public snapshot but attest only newly sent positions.
    /// The planner has already decided what to send. Nothing is usable until
    /// this generation completes and the public catalog output is approved.
    pub(super) fn record_materialized_turns(
        &mut self,
        origin: Option<&crate::protocol::NativeReplayOrigin>,
        object: &Map<String, Value>,
        offset: usize,
    ) -> Option<u32> {
        self.catalog_contract?;
        if self.prewarm || self.receipt.is_some() {
            return None;
        }
        let snapshot = origin?.snapshot()?;
        let slots = snapshot.public_outputs();
        // On the normal one-turn path the last proven output precedes the
        // suffix. Avoid scanning the history again, even with large catalogs.
        let overhead = self.header_len() + self.generated_slots.len();
        if usize::from(*slots.last()?) + overhead < offset
            || !snapshot
                .model()
                .eq_ignore_ascii_case(object.get("model")?.as_str()?)
        {
            return None;
        }
        let raw = object["input"].as_array()?;
        let mut slots = slots.iter().copied().map(usize::from).peekable();
        let mut witnessed = Vec::new();
        let public = self.public_indices(raw.len())?.enumerate().map(|(i, at)| {
            if slots.next_if_eq(&i).is_some() && at >= offset {
                witnessed.push(at);
            }
            &raw[at]
        });
        if !snapshot.matches_public_prefix(public) || slots.next().is_some() || witnessed.is_empty()
        {
            return None;
        }
        let count = witnessed.len() as u32;
        self.witnessed_turns.extend(witnessed);
        Some(count)
    }

    /// Never carry a consumed witness or a private lookup tail into public replay.
    pub(super) fn inherited_turns(&self, end: usize, raw: &[Value]) -> Vec<usize> {
        self.witnessed_turns
            .iter()
            .copied()
            .take_while(|&i| i < end)
            .filter(|&i| retains_turn(&raw[i]))
            .collect()
    }

    pub(super) fn header_len(&self) -> usize {
        if self.catalog_contract.is_some() {
            CatalogReplay::HEADER_ITEMS
        } else {
            usize::from(matches!(
                self.tool_turn,
                super::SiwcToolTurn::Ordinary { prepended: true }
            ))
        }
    }

    /// One ordered pass over certified positions. No client-supplied item is
    /// recognized by its role, name or resemblance to a generated declaration.
    pub(super) fn public_indices(&self, end: usize) -> Option<impl Iterator<Item = usize> + '_> {
        let start = self.header_len();
        self.input.get(start..end)?;
        if !self.generated_slots.is_empty()
            && (self.catalog_contract.is_none()
                || self.generated_slots[0] < start
                || *self.generated_slots.last()? >= end
                || !self.generated_slots.windows(2).all(|w| w[0] < w[1]))
        {
            return None;
        }
        let mut generated = self.generated_slots.iter().copied().peekable();
        Some((start..end).filter(move |i| generated.next_if_eq(i).is_none()))
    }
}

/// Do not silently disable an explicit tool, a forced choice or a later
/// configuration update. Unknown input kinds keep the ordinary full request.
pub(super) fn text_only(object: &Map<String, Value>, items: &[Value]) -> bool {
    object
        .get("tools")
        .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty))
        && object
            .get("tool_choice")
            .is_none_or(|choice| choice == "auto" || choice == "none")
        && object
            .get("parallel_tool_calls")
            .is_none_or(|value| value == false)
        && items.iter().all(|item| match item.get("type") {
            None => matches!(
                item["role"].as_str(),
                Some("user" | "assistant" | "developer")
            ),
            Some(kind) => matches!(
                kind.as_str(),
                Some(
                    "message"
                        | "reasoning"
                        | "function_call"
                        | "custom_tool_call"
                        | "function_call_output"
                        | "custom_tool_call_output"
                        | "web_search_call"
                )
            ),
        })
}
