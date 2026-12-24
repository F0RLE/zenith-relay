use crate::protocol::ClientWireApi;
use crate::runtime::{KeyAccess, RuntimeKey, model_rules, normalize_prefix, normalized_set};
use crate::{CandidateScope, Error, Result, RuntimeMixedLocalKey, UpstreamProtocolPolicy, WireApi};
use ring::hmac;
use std::collections::HashSet;
use std::sync::RwLock;

pub(super) fn build_keys(
    keys: Vec<RuntimeMixedLocalKey>,
    key_mac: &hmac::Key,
) -> Result<Vec<RuntimeKey>> {
    let mut runtime_keys = Vec::with_capacity(keys.len());
    let mut key_ids = HashSet::with_capacity(keys.len());
    for key in keys {
        key.key.validate()?;
        if !key_ids.insert(key.key.id.clone()) {
            return Err(Error::Validation(
                "gateway credential ids must be unique".to_string(),
            ));
        }
        let scope = CandidateScope {
            source_ids: key.source_ids.map(|ids| normalized_set(ids.iter())),
            account_ids: key.account_ids.map(|ids| normalized_set(ids.iter())),
            model_rules: Default::default(),
        };
        let client_protocols = key.wire_apis.map(client_protocols).transpose()?;
        runtime_keys.push(RuntimeKey {
            id: key.key.id,
            upstream_protocol: RwLock::new(UpstreamProtocolPolicy::Auto),
            enabled: key.enabled,
            secret_tag: hmac::sign(key_mac, key.key.secret.as_bytes()),
            access: KeyAccess::shared(
                scope,
                model_rules(&key.allowed_models, &key.excluded_models),
                normalize_prefix(key.model_prefix),
                client_protocols,
            ),
        });
    }
    Ok(runtime_keys)
}

fn client_protocols(configured: Vec<ClientWireApi>) -> Result<Box<[WireApi]>> {
    if configured.is_empty() {
        return Err(Error::Validation(
            "gateway credential protocol scope must not be empty".into(),
        ));
    }
    let mut protocols = configured
        .into_iter()
        .map(|api| match api {
            ClientWireApi::Responses => WireApi::Responses,
            // Old key records use `images` for the Chat Completions surface.
            ClientWireApi::ChatCompletions | ClientWireApi::Images => WireApi::ChatCompletions,
            ClientWireApi::Messages => WireApi::Messages,
            ClientWireApi::Gemini => WireApi::Gemini,
            ClientWireApi::GeminiInteractions => WireApi::GeminiInteractions,
        })
        .collect::<Vec<_>>();
    protocols.sort_unstable();
    protocols.dedup();
    Ok(protocols.into_boxed_slice())
}
