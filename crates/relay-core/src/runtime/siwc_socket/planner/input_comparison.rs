//! Observations only, after the planner has already selected a full send.
use super::{CatalogReplay, Checkpoint, ItemFingerprint, RequestState};
use crate::usage::{
    SocketHistoryRejection, SocketInputBoundary, SocketInputComparison, SocketInputDifference,
    SocketPublicInput,
};

fn boundary(old: Option<&ItemFingerprint>, new: Option<&ItemFingerprint>) -> SocketInputBoundary {
    match (old, new) {
        (None, _) => SocketInputBoundary::PriorPrefix,
        (_, None) => SocketInputBoundary::Shorter,
        (Some(a), Some(b)) if a.content == b.content => SocketInputBoundary::MarkersChanged,
        _ => SocketInputBoundary::ItemChanged,
    }
}

pub(super) fn compare(
    checkpoint: &Checkpoint,
    next: &RequestState,
    history_rejection: Option<SocketHistoryRejection>,
    first_unverified: Option<usize>,
) -> Option<SocketInputComparison> {
    let previous = &checkpoint.request;
    // Keep the original, header-only counters comparable with older exports.
    let shared = |a: &[ItemFingerprint], b: &[ItemFingerprint]| {
        a.iter().zip(b).take_while(|(a, b)| a == b).count()
    };
    let (left, right) = (previous.header_len(), next.header_len());
    let common = shared(&previous.input, &next.input);
    let (old, new) = (previous.input.get(left..)?, next.input.get(right..)?);
    let prefix = if left == right && common >= left {
        common - left
    } else {
        shared(old, new)
    };
    let matching_after_boundary = old
        .iter()
        .zip(new)
        .skip(prefix + 1)
        .filter(|(a, b)| a == b)
        .count();
    Some(SocketInputComparison {
        previous_items: previous.input.len() as u32,
        current_items: next.input.len() as u32,
        shared_items: common as u32,
        previous_catalog_header_items: left as u32,
        current_catalog_header_items: right as u32,
        shared_after_catalog_headers: prefix as u32,
        boundary: Some(boundary(old.get(prefix), new.get(prefix))),
        matching_after_boundary: Some(matching_after_boundary as u32),
        history_rejection,
        public_input: compare_public(checkpoint, next, first_unverified),
    })
}

fn compare_public(
    checkpoint: &Checkpoint,
    next: &RequestState,
    first_unverified: Option<usize>,
) -> Option<SocketPublicInput> {
    // Internal rounds are not new client histories. An unconfirmed lookup
    // cannot tell us which part of the previous request was public.
    if next.receipt.is_some() {
        return None;
    }
    let previous = &checkpoint.request;
    let (base, _) = CatalogReplay::replay_base(checkpoint).ok()?;
    let old_kinds = previous.observed_kinds.as_ref()?;
    let new_kinds = next.observed_kinds.as_ref()?;
    let old = previous.public_indices(base.len())?;
    let mut new = next.public_indices(next.input.len())?;
    let mut result = SocketPublicInput {
        previous_items: (base.len() - previous.header_len() - previous.generated_slots.len())
            as u32,
        current_items: (next.input.len() - next.header_len() - next.generated_slots.len()) as u32,
        previous_generated: previous.generated_slots.len() as u32,
        current_generated: next.generated_slots.len() as u32,
        shared_items: 0,
        marker_only_differences: 0,
        content_differences: 0,
        first_difference: None,
        first_unverified_difference: None,
        later_content_difference: None,
    };
    for i in old {
        let current = new.next();
        let before = &base[i];
        let after = current.map(|j| &next.input[j]);
        if let Some(after) = after {
            if before == after {
                if result.first_difference.is_none() {
                    result.shared_items += 1;
                }
                continue;
            }
            if before.content == after.content {
                result.marker_only_differences += 1;
            } else {
                result.content_differences += 1;
            }
        }
        let difference = boundary(Some(before), after);
        let first_content =
            difference == SocketInputBoundary::ItemChanged && result.content_differences == 1;
        if result.first_difference.is_none() || first_content || first_unverified == Some(i) {
            let [root_agent, completed_status, turn_id] = after
                .filter(|item| item.content == before.content)
                .map(|item| before.marker_changes(item))
                .unwrap_or_default();
            let detail = SocketInputDifference {
                boundary: difference,
                previous_index: i as u32,
                previous_kind: *old_kinds.get(i)?,
                current_index: current.map(|j| j as u32),
                current_kind: current.and_then(|j| new_kinds.get(j).copied()),
                root_agent,
                completed_status,
                turn_id,
            };
            if result.first_difference.is_none() {
                result.first_difference = Some(detail);
            } else if first_content {
                result.later_content_difference = Some(detail);
            }
            if first_unverified == Some(i) {
                result.first_unverified_difference = Some(detail);
            }
        }
        if after.is_none() {
            break;
        }
    }
    Some(result)
}
