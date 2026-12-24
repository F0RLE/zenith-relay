use super::errors::UpstreamEvent;
use crate::catalog::model_leaf;
use crate::protocol::response_models::declared;
use serde_json::Value;

pub(super) fn served_model_is_rejected(payload: &Value, expected: &str) -> bool {
    // A provider refusal must not become a model mismatch that permits rotation.
    served_model_mismatch(payload, expected) && !UpstreamEvent::new(payload).has_payload_failure()
}

/// Compare only provider-declared identities, never the public alias or generated text.
pub(super) fn served_model_mismatch(payload: &Value, expected: &str) -> bool {
    let mut models = declared(payload).peekable();
    if models.peek().is_none() {
        return false;
    }
    let expected = model_identity(expected);
    models.any(|served| {
        if crate::is_degraded_route_model(served) {
            return true;
        }
        let served = model_identity(served);
        !expected.is_empty() && !served.is_empty() && !served.eq_ignore_ascii_case(expected)
    })
}

/// Provider prefixes and dated snapshots do not change the serving identity.
fn model_identity(model_id: &str) -> &str {
    let leaf = model_leaf(model_id);
    let suffix_start = [11, 9].into_iter().find_map(|length| {
        let start = leaf.len().checked_sub(length)?;
        let suffix = leaf.get(start..)?;
        suffix
            .bytes()
            .enumerate()
            .all(|(index, byte)| match index {
                0 => byte == b'-',
                5 | 8 if length == 11 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
            .then_some(start)
    });
    &leaf[..suffix_start.unwrap_or(leaf.len())]
}
