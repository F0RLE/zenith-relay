use super::{
    DesktopState, accounts::proxy::ProxyPool, models::ProviderSourceRecord, store::secret_store,
};
use crate::storage_paths::StoragePaths;
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zenith_relay_core::{SourceProtocolResolution, WireApi, model_metadata::ModelMetadataCatalog};
use zenith_relay_hosted_device::{
    CopyInput, CopyKey, CopyPlan, CopyProxy, Destination, MAX_COPY_BATCH, MAX_REVIEW_CODE,
    valid_copy_plans,
};
use zeroize::Zeroizing;

const SLOT: &str = "hosted:copy:v1";
const STORAGE: &str = "device_storage_unavailable";
pub(crate) const UNAVAILABLE: &str = "copy_source_unavailable";

#[derive(Serialize)]
pub(crate) struct SourceChoice {
    id: Uuid,
    label: String,
}

fn id(source: &ProviderSourceRecord) -> Option<Uuid> {
    let raw = source.id.strip_prefix("source_")?;
    Uuid::parse_str(raw)
        .ok()
        .filter(|u| !u.is_nil() && u.simple().to_string() == raw)
}

fn plan(
    source: &ProviderSourceRecord,
    target: &Destination,
    operation_id: Uuid,
    proxy: Option<CopyProxy>,
    catalog: &ModelMetadataCatalog,
) -> Option<CopyPlan> {
    if source.personal_subscription() || source.expiring_grant() {
        return None;
    }
    let bindings = source
        .resolved_protocol_bindings_with_catalog(Some(catalog))
        .ok()?;
    // A physical Responses endpoint can also have local client-side adapters.
    // Copy the native route, not an adapter that only looks like Responses.
    if !bindings
        .iter()
        .any(|b| b.wire_api == WireApi::Responses && b.adapter.is_passthrough())
    {
        return None;
    }
    let result = CopyPlan {
        origin: target.origin().to_owned(),
        installation_id: target.installation(),
        device_id: target.device(),
        operation_id,
        source_id: id(source)?,
        label: source.name.clone(),
        endpoint: source
            .base_url
            .strip_suffix('/')
            .unwrap_or(&source.base_url)
            .to_owned(),
        proxy,
    };
    result.valid().then_some(result)
}

pub(crate) fn choices(
    state: &DesktopState,
    target: &Destination,
) -> Result<Vec<SourceChoice>, &'static str> {
    let catalog = state.model_metadata_catalog();
    let store = state.store().map_err(|_| STORAGE)?;
    Ok(store
        .sources()
        .iter()
        .filter_map(|source| {
            // The list is intentionally metadata only; the selected source resolves its actual route.
            let p = plan(source, target, target.device(), None, &catalog)?;
            Some(SourceChoice {
                id: p.source_id,
                label: p.label,
            })
        })
        .collect())
}

fn proxy_binding(target: &Destination, local_id: &str) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(b"relay-desktop-proxy-binding-v1");
    digest.update(target.installation().as_bytes());
    digest.update(target.device().as_bytes());
    digest.update(local_id.as_bytes());
    Uuid::from_bytes(digest.finalize()[..16].try_into().expect("128-bit binding"))
}

/// Called under the local setup guard, with no network or mutation.
pub(crate) fn snapshot(
    state: &DesktopState,
    target: &Destination,
    operation: Uuid,
    source_id: Uuid,
    preserve_binding: bool,
) -> Result<CopyInput, &'static str> {
    let source = state
        .store()
        .map_err(|_| STORAGE)?
        .source(&format!("source_{}", source_id.simple()))
        .cloned()
        .ok_or(UNAVAILABLE)?;
    let root = StoragePaths::from_root(&state.root).vault_root();
    // API sources use the source resolver, not the account/common-proxy selection policy.
    let (route, proxy) = if let Some(id) = source.proxy_id.as_deref() {
        let url = ProxyPool::load_read_only(&root)
            .and_then(|pool| pool.source_url(Some(id)))
            .ok()
            .flatten()
            .map(Zeroizing::new)
            .ok_or(UNAVAILABLE)?;
        let mut route = CopyProxy::from_route(&url).ok_or(UNAVAILABLE)?;
        route.binding_id = preserve_binding.then(|| proxy_binding(target, id));
        (Some(route), Some(url))
    } else {
        (None, None)
    };
    let plan = plan(
        &source,
        target,
        operation,
        route,
        &state.model_metadata_catalog(),
    )
    .ok_or(UNAVAILABLE)?;
    let provider = Zeroizing::new(
        secret_store::load_read_only(&root, &source.secret_ref)
            .map_err(|_| STORAGE)?
            .ok_or(UNAVAILABLE)?,
    );
    if zenith_relay_core::providers::keys::not_metered_key(provider.as_bytes()) {
        return Err(UNAVAILABLE);
    }
    Ok(CopyInput {
        plan,
        provider,
        proxy,
    })
}

pub(crate) fn load(state: &DesktopState) -> Result<Vec<CopyKey>, &'static str> {
    let root = StoragePaths::from_root(&state.root).vault_root();
    match secret_store::load_read_only(&root, SLOT).map_err(|_| STORAGE)? {
        Some(value) => restore(&Zeroizing::new(value)),
        None => Ok(Vec::new()),
    }
}

fn restore(raw: &str) -> Result<Vec<CopyKey>, &'static str> {
    if let Some(key) = CopyKey::restore(raw) {
        return Ok(vec![key]);
    }
    let payload = raw.strip_prefix("copy-batch1\n").ok_or(STORAGE)?;
    if payload.len() > MAX_COPY_BATCH * (MAX_REVIEW_CODE + 256) {
        return Err(STORAGE);
    }
    let keys = payload
        .split("\n\n")
        .take(MAX_COPY_BATCH + 1)
        .map(|record| CopyKey::restore(record).ok_or(STORAGE))
        .collect::<Result<Vec<_>, _>>()?;
    valid_copy_plans(keys.iter().map(|key| &key.review().plan))
        .then_some(keys)
        .ok_or(STORAGE)
}

fn protected_batch(keys: &[CopyKey]) -> Zeroizing<String> {
    if let [key] = keys {
        return key.protected_record();
    }
    let mut value = Zeroizing::new(String::with_capacity(keys.len() * (MAX_REVIEW_CODE + 256)));
    value.push_str("copy-batch1\n");
    for (index, key) in keys.iter().enumerate() {
        if index != 0 {
            value.push_str("\n\n");
        }
        value.push_str(&key.protected_record());
    }
    value
}

pub(crate) fn save(keys: &[CopyKey]) -> Result<(), &'static str> {
    if keys.is_empty() {
        return secret_store::delete(SLOT).map_err(|_| STORAGE);
    }
    if !valid_copy_plans(keys.iter().map(|key| &key.review().plan)) {
        return Err(STORAGE);
    }
    secret_store::save(SLOT, &protected_batch(keys)).map_err(|_| STORAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::{
        accounts::proxy::PROXY_POOL_SECRET_REF, models::synthetic_responses_source,
    };

    #[test]
    fn pending_copy_batch_round_trips_and_retains_legacy_single_records() {
        let target = Destination::parse(&format!(
            "https://fixture.example/admin/connections#relay-device={}.{}",
            Uuid::from_u128(1),
            Uuid::from_u128(2),
        ))
        .unwrap();
        let key = |n: u128| {
            CopyKey::create(
                &target,
                CopyPlan {
                    origin: target.origin().to_owned(),
                    installation_id: target.installation(),
                    device_id: target.device(),
                    operation_id: Uuid::from_u128(10 + n),
                    source_id: Uuid::from_u128(100 + n),
                    label: "Fixture source".into(),
                    endpoint: "https://source.example/v1".into(),
                    proxy: None,
                },
                "fixture-provider-key",
                None,
            )
            .unwrap()
        };
        let keys = [key(0), key(1)];
        let stored = protected_batch(&keys);
        assert!(!stored.contains("fixture-provider-key"));
        let mut reopened = restore(&stored).unwrap();
        for (key, restored) in keys.iter().zip(&reopened) {
            assert!(restored.belongs_to(&target));
            assert!(restored.protected_record().as_str() == key.protected_record().as_str());
        }
        reopened.remove(0);
        let legacy = protected_batch(&reopened);
        assert!(legacy.starts_with("copy1."));
        let last = restore(&legacy).unwrap();
        assert!(last[0].review().plan == keys[1].review().plan);
        assert!(restore(&protected_batch(&[key(0), key(0)])).is_err());
        assert!(restore(&stored[..stored.len() - 1]).is_err());
    }

    #[tokio::test]
    async fn read_only_copy_snapshot_keeps_the_saved_source_and_uses_its_explicit_route() {
        let root = crate::files::test_temp_root("hosted-copy");
        let state = DesktopState::open(root.clone()).unwrap();
        let target = Destination::parse(&format!(
            "https://fixture.example/admin/connections#relay-device={}.{}",
            Uuid::new_v4(),
            Uuid::new_v4(),
        ))
        .unwrap();
        let source_id = Uuid::new_v4();
        let mut record = ProviderSourceRecord {
            id: format!("source_{}", source_id.simple()),
            secret_ref: format!("source:{}", source_id.simple()),
            ..synthetic_responses_source()
        };
        let _setup = state.setup_guard().await;
        state
            .store()
            .unwrap()
            .upsert_source(record.clone())
            .unwrap();
        secret_store::save(&record.secret_ref, "fixture-local-api-key").unwrap();

        let proxy_url = "http://fixture-user:fixture-password@127.0.0.1:19000/";
        let other_url = "http://fixture-user:other-password@127.0.0.1:19000/";
        let mut pool = ProxyPool::default();
        assert_eq!(
            pool.import(&[proxy_url.to_owned(), other_url.to_owned()], 1)
                .unwrap(),
            (2, 0)
        );
        pool.save().unwrap();
        let incoming = || snapshot(&state, &target, Uuid::from_u128(7), source_id, true);
        assert_eq!(choices(&state, &target).unwrap().len(), 1);
        assert!(record.effective_protocol_bindings().unwrap().len() > 1);
        let direct = incoming().unwrap();
        assert!(direct.proxy.is_none() && direct.plan.proxy.is_none());
        assert!(direct.provider.as_str() == "fixture-local-api-key");

        record.proxy_id = Some(pool.summary().entries[0].id.clone());
        state
            .store()
            .unwrap()
            .upsert_source(record.clone())
            .unwrap();
        let routed = incoming().unwrap();
        let binding = routed
            .plan
            .proxy
            .as_ref()
            .and_then(|p| p.binding_id)
            .unwrap();
        assert!(
            routed
                .proxy
                .as_ref()
                .is_some_and(|v| v.as_str() == proxy_url)
        );
        assert!(
            routed
                .plan
                .proxy
                .is_some_and(|p| p.authenticated && p.endpoint == "http://127.0.0.1:19000")
        );
        let legacy = snapshot(&state, &target, Uuid::from_u128(7), source_id, false).unwrap();
        assert!(legacy.plan.proxy.is_some_and(|p| p.binding_id.is_none()));

        let peer_id = Uuid::new_v4();
        let mut peer = ProviderSourceRecord {
            id: format!("source_{}", peer_id.simple()),
            secret_ref: format!("source:{}", peer_id.simple()),
            ..record.clone()
        };
        let peer_binding = || {
            snapshot(&state, &target, Uuid::from_u128(8), peer_id, true)
                .unwrap()
                .plan
                .proxy
                .unwrap()
                .binding_id
                .unwrap()
        };
        secret_store::save(&peer.secret_ref, "fixture-peer-api-key").unwrap();
        state.store().unwrap().upsert_source(peer.clone()).unwrap();
        assert_eq!(peer_binding(), binding);
        peer.proxy_id = pool.id_for_url(other_url);
        state.store().unwrap().upsert_source(peer.clone()).unwrap();
        assert_ne!(peer_binding(), binding);
        assert_eq!(state.store().unwrap().source(&record.id), Some(&record));
        assert!(ProxyPool::load().unwrap() == pool);
        assert!(
            secret_store::load(&record.secret_ref).unwrap().as_deref()
                == Some("fixture-local-api-key")
        );

        record.proxy_id = Some("proxy_missing".to_owned());
        state
            .store()
            .unwrap()
            .upsert_source(record.clone())
            .unwrap();
        assert_eq!(incoming().err(), Some(UNAVAILABLE));
        assert_eq!(state.store().unwrap().source(&record.id), Some(&record));
        record.proxy_id = None;
        record.wire_api = WireApi::ChatCompletions;
        assert!(
            record
                .effective_protocol_bindings()
                .unwrap()
                .iter()
                .any(|r| r.wire_api == WireApi::Responses && !r.adapter.is_passthrough())
        );
        state
            .store()
            .unwrap()
            .upsert_source(record.clone())
            .unwrap();
        assert_eq!(choices(&state, &target).unwrap()[0].id, peer_id);
        assert_eq!(incoming().err(), Some(UNAVAILABLE));
        secret_store::delete(&record.secret_ref).unwrap();
        secret_store::delete(&peer.secret_ref).unwrap();
        secret_store::delete(PROXY_POOL_SECRET_REF).unwrap();
        drop(_setup);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}
