use super::{BAD_WIRE, Result, Rpc, Value, devin, strict};
use crate::{
    CapabilityStatus, ModelEndpointCapability, ModelTokenLimits, ProtocolFeature, WireApi,
};
use std::collections::HashSet;

pub(crate) struct Catalog {
    pub ids: Vec<String>,
    pub capabilities: Vec<ModelEndpointCapability>,
}

impl Rpc<'_> {
    pub(crate) fn models(self, bytes: &[u8]) -> Result<Catalog> {
        match self {
            Self::Google { .. } => google(&strict(bytes)?),
            Self::Devin { .. } => {
                let mut ids = devin::models(bytes)?;
                ids.sort_unstable();
                if ids.is_empty() || ids.windows(2).any(|pair| pair[0] == pair[1]) {
                    return Err(BAD_WIRE);
                }
                Ok(Catalog {
                    ids,
                    capabilities: Vec::new(),
                })
            }
        }
    }
}

// Cloud Code's project catalog can include internal and unavailable entries.
// A conflicting flag must not let another spelling of that ID restore access.
fn visible(info: &Value) -> bool {
    let agrees = |names: &[&str], expected: bool| {
        names.iter().all(|name| {
            let flag = &info[*name];
            flag.is_null() || flag.as_bool() == Some(expected)
        })
    };
    agrees(
        &[
            "disabled",
            "internal",
            "isInternal",
            "is_internal",
            "internalOnly",
            "internal_only",
        ],
        false,
    ) && agrees(
        &[
            "authorized",
            "available",
            "enabled",
            "isEnabled",
            "is_enabled",
            "public",
            "isPublic",
            "is_public",
        ],
        true,
    ) && match &info["visibility"] {
        Value::Null => true,
        Value::String(value) => ["public", "authorized"]
            .iter()
            .any(|allowed| value.trim().eq_ignore_ascii_case(allowed)),
        _ => false,
    }
}

fn google(reply: &Value) -> Result<Catalog> {
    let models = reply["models"].as_object().ok_or(BAD_WIRE)?;
    if models.is_empty()
        || models.len() > crate::MAX_MODEL_LIST_LEN
        || ["nextPageToken", "next_page_token"]
            .iter()
            .any(|key| !reply[*key].is_null() && reply[*key] != "")
    {
        return Err(BAD_WIRE);
    }
    let mut denied = HashSet::new();
    for (id, info) in models {
        if !info.is_object() || !crate::is_hosted_bare_model_id(id) {
            return Err(BAD_WIRE);
        }
        if !visible(info) {
            denied.insert(crate::model_id_key(id));
        }
    }
    let mut ids: Vec<_> = models
        .keys()
        .filter(|id| denied.is_empty() || !denied.contains(&crate::model_id_key(id)))
        .cloned()
        .collect();
    ids.sort_unstable();
    let now = crate::unix_time_ms();
    let capabilities = ids
        .iter()
        .filter_map(|id| facts(id, &models[id], now))
        .collect();
    // A complete, all-disabled inventory retires the previous routes. It is
    // not a transient read failure and must not reuse the last good list.
    Ok(Catalog { ids, capabilities })
}

fn facts(id: &str, info: &Value, now: u64) -> Option<ModelEndpointCapability> {
    let mut row = ModelEndpointCapability::catalog_observation(id, WireApi::Gemini, now);
    // Only this RPC describes the input limit with maxTokens. Never interpret
    // a generic request default as a context limit, or quotaInfo as a balance.
    let limit = |keys: &[&str]| {
        ModelTokenLimits::catalog_limit(info, keys).filter(|&value| value <= i32::MAX as u64)
    };
    row.token_limits.input = limit(&["maxTokens", "max_tokens"]);
    row.token_limits.output = limit(&["maxOutputTokens", "max_output_tokens"]);
    if info["supportsAdaptiveThinking"] == true {
        row.features
            .insert(ProtocolFeature::Reasoning, CapabilityStatus::Declared);
    }
    let image = |types: &Value| {
        types.as_object().is_some_and(|map| {
            map.iter().any(|(mime, enabled)| {
                *enabled == true
                    && mime.split_once('/').is_some_and(|(kind, format)| {
                        kind.eq_ignore_ascii_case("image") && !format.trim().is_empty()
                    })
            })
        })
    };
    let mut declarations = ["supportedMimeTypes", "supported_mime_types"]
        .into_iter()
        .filter_map(|key| info.get(key))
        .filter(|value| !value.is_null())
        .peekable();
    if declarations.peek().is_some() && declarations.all(image) {
        row.features
            .insert(ProtocolFeature::Images, CapabilityStatus::Declared);
    }
    (!row.token_limits.is_empty() || !row.features.is_empty()).then_some(row)
}
