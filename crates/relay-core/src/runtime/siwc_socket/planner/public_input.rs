//! Carry a verified public delta into its own completed replay snapshot.
use super::{Fingerprint, RequestState};
use crate::json_fingerprint::sha256;
use crate::protocol::NativeReplayOrigin;
use serde_json::{Map, Value};
use std::sync::Arc;

pub(in crate::runtime) struct PublicInputProof {
    digest: Fingerprint,
    slots: Box<[u16]>,
}

impl RequestState {
    /// Only called after proving a public delta, before draining the old input.
    /// A full client replay may have no predecessor ID even on a live socket.
    pub(super) fn public_input_proof(
        &self,
        object: &Map<String, Value>,
        origin: Option<&NativeReplayOrigin>,
    ) -> Option<Arc<PublicInputProof>> {
        self.catalog_contract?;
        if self.prewarm || self.receipt.is_some() || self.witnessed_turns.is_empty() {
            return None;
        }
        let input = object.get("input")?.as_array()?;
        let mut witnessed = self.witnessed_turns.iter().copied().peekable();
        let mut slots = Vec::with_capacity(self.witnessed_turns.len());
        for (at, i) in self.public_indices(input.len())?.enumerate() {
            if witnessed.next_if_eq(&i).is_some() {
                slots.push(u16::try_from(at).ok()?);
                if witnessed.peek().is_none() {
                    break;
                }
            }
        }
        if witnessed.next().is_some() {
            return None;
        }
        // Ordinary materialized turns already inherit these exact positions.
        // Avoid hashing the whole conversation a second time on that path.
        if let Some(parent) = origin.and_then(NativeReplayOrigin::snapshot)
            && slots
                .iter()
                .all(|i| parent.public_outputs().binary_search(i).is_ok())
        {
            return None;
        }
        let model = object.get("model")?.as_str()?;
        let digest = if self.generated_slots.is_empty() {
            sha256(&(model, &input[self.header_len()..]))
        } else {
            let public: Vec<_> = self
                .public_indices(input.len())?
                .map(|i| &input[i])
                .collect();
            sha256(&(model, public))
        };
        Some(Arc::new(PublicInputProof {
            digest: digest.ok()?,
            slots: slots.into_boxed_slice(),
        }))
    }
}

impl PublicInputProof {
    /// No ID, tool declaration, or client-provided metadata can create a slot.
    pub(in crate::runtime) fn verified_slots(&self, model: &str, input: &Value) -> Option<&[u16]> {
        (sha256(&(model, input)).ok()? == self.digest).then_some(&self.slots)
    }
}
