use super::{
    Account, App, Pool, Store, Workspace, authorize, http, invalid, member_rules, operations,
    storage_error, supply,
};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};
use uuid::Uuid;
use zenith_relay_core::{
    MAX_MODEL_LIST_LEN, is_valid_model_id, model_id_key,
    model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogLoader},
};

pub(super) fn metadata(pool: &Pool) -> Arc<ModelMetadataCatalog> {
    static EMPTY: LazyLock<Arc<ModelMetadataCatalog>> =
        LazyLock::new(|| Arc::new(ModelMetadataCatalog::empty()));
    pool.model_reference
        .metadata
        .as_ref()
        .map_or_else(|| EMPTY.clone(), ModelMetadataCatalogLoader::snapshot)
}

pub(super) fn publisher(metadata: &ModelMetadataCatalog, model: &str) -> Option<String> {
    metadata.protocol_group_for(model).filter(|provider| {
        provider != "other"
            && provider.len() <= 64
            && provider
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && provider
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
    })
}

pub(super) struct CatalogModel {
    pub(super) model: String,
    pub(super) publisher: Option<String>,
    members: usize,
    enabled: bool,
}

#[derive(Serialize)]
struct AccessState {
    revision: Uuid,
    enabled: bool,
}

fn items(store: &Store, metadata: &ModelMetadataCatalog) -> Vec<CatalogModel> {
    let mut models = BTreeMap::<String, (&str, usize)>::new();
    for row in store.accounts.iter().filter(|row| {
        store.auth.account(row.method) && row.trash.is_none() && row.operating.in_pool
    }) {
        let mut seen = BTreeSet::new();
        for model in member_rules::models(row) {
            let key = model_id_key(model);
            if seen.insert(key.clone()) {
                models.entry(key).or_insert((model, 0)).1 += 1;
            }
        }
    }
    // The unified layout needs default catalog positions, never a second
    // application of the local workspace's old manual order.
    let ordered = metadata.order_model_ids(models.values().map(|(model, _)| model));
    ordered
        .into_iter()
        .map(|model| {
            let publisher = publisher(metadata, &model);
            let key = model_id_key(&model);
            CatalogModel {
                model,
                publisher,
                members: models[&key].1,
                enabled: store
                    .model_order
                    .enabled_models
                    .as_ref()
                    .is_some_and(|models| models.contains(&key)),
            }
        })
        .collect()
}

pub(super) fn known_models(store: &Store) -> BTreeSet<String> {
    store
        .accounts
        .iter()
        .filter(|row| row.trash.is_none() && row.operating.in_pool)
        .flat_map(member_rules::models)
        .map(model_id_key)
        .collect()
}

pub(in crate::auth::local_accounts) fn migrate_access(store: &mut Store) -> bool {
    if store.model_order.enabled_models.is_some() {
        return false;
    }
    let mut enabled = known_models(store);
    enabled.retain(|key| !store.model_order.excluded_models.contains(key));
    store.model_order.enabled_models = Some(enabled);
    true
}

pub(super) fn member_items<'a>(
    store: &Store,
    row: &Account,
    metadata: &'a ModelMetadataCatalog,
) -> impl Iterator<Item = CatalogModel> + use<'a> {
    metadata
        .merge_display_order(member_rules::models(row), &store.model_order.models)
        .into_iter()
        .map(|model| CatalogModel {
            publisher: publisher(metadata, &model),
            model,
            members: 1,
            enabled: false,
        })
}

pub(in crate::auth::local_accounts) fn snapshot(
    workspace: &Workspace,
) -> http::ResponseResult<Value> {
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    Ok(project(&workspace.pool, &store))
}

pub(super) fn project(pool: &Pool, store: &Store) -> Value {
    let metadata = metadata(pool);
    let legacy: BTreeMap<_, _> = store
        .model_order
        .models
        .iter()
        .enumerate()
        .map(|(index, id)| (model_id_key(id), index + 1))
        .collect();
    let models = items(store, &metadata)
        .into_iter()
        .map(|item| {
            let position = legacy.get(&model_id_key(&item.model));
            let mut view = json!({
                "model": item.model, "publisher": item.publisher, "members": item.members,
                "enabled": item.enabled, "legacy_position": position,
            });
            if pool.supply.is_some() && crate::inference::images::account::image_id(&item.model) {
                let price = store.model_order.image_prices.get(&item.model);
                view["image_price_micro_usd"] = json!(price);
                view["enabled"] = json!(item.enabled && price.is_some());
            }
            view
        })
        .collect::<Vec<_>>();
    json!({
        "revision": store.model_order.revision, "legacy_custom": !legacy.is_empty(), "items": models,
    })
}

fn changed() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "model_order_changed",
        "Reload the model catalog.",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct ModelAccess {
    operation_id: Option<Uuid>,
    expected_revision: Uuid,
    models: Vec<String>,
    enabled: bool,
    image_price_micro_usd: Option<u64>,
}

fn access_keys(input: &ModelAccess) -> http::ResponseResult<BTreeSet<String>> {
    if input.models.is_empty()
        || input.models.len() > MAX_MODEL_LIST_LEN
        || input
            .models
            .iter()
            .any(|model| !is_valid_model_id(model) || model.contains('*'))
    {
        return Err(invalid().into());
    }
    let keys: BTreeSet<_> = input
        .models
        .iter()
        .map(|model| model_id_key(model))
        .collect();
    if keys.len() != input.models.len() {
        return Err(invalid().into());
    }
    Ok(keys)
}

fn prepare_access(
    store: &Store,
    input: ModelAccess,
    keys: BTreeSet<String>,
    has_supply: bool,
) -> http::ResponseResult<operations::CatalogEdit> {
    if store.model_order.revision != input.expected_revision
        || !keys.is_subset(&known_models(store))
    {
        return Err(changed().into());
    }
    let current = store
        .model_order
        .enabled_models
        .as_ref()
        .ok_or_else(storage_error)?;
    let mut enabled_models = current.clone();
    if input.enabled {
        enabled_models.extend(keys);
    } else {
        enabled_models.retain(|key| !keys.contains(key));
    }
    if enabled_models.len() > MAX_MODEL_LIST_LEN && enabled_models.len() > current.len() {
        return Err(invalid().into());
    }
    let mut order = store.model_order.clone();
    if let Some(price) = input.image_price_micro_usd {
        order.image_prices.insert(input.models[0].clone(), price);
    }
    order.enabled_models = Some(enabled_models);
    order.excluded_models.clear();
    let mut images = Vec::new();
    if has_supply && input.enabled {
        for model in input
            .models
            .into_iter()
            .filter(|id| zenith_relay_core::is_image_model_id(id))
        {
            supply::images::validate(store, &model, input.image_price_micro_usd)?;
            images.push(model);
        }
        images.sort_unstable();
    }
    Ok(operations::CatalogEdit {
        order,
        images,
        groups: None,
    })
}

#[cfg(test)]
fn set_access(
    workspace: &Workspace,
    input: ModelAccess,
    keys: BTreeSet<String>,
) -> http::ResponseResult<AccessState> {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let enabled = input.enabled;
    let mut order = prepare_access(&store, input, keys, workspace.pool.supply.is_some())?.order;
    order.revision = Uuid::new_v4();
    store.save_model_order(order).map_err(|_| storage_error())?;
    workspace.pool.update_model_access(&store.model_order);
    Ok(AccessState {
        revision: store.model_order.revision,
        enabled,
    })
}

pub(in crate::auth::local_accounts) async fn access(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<ModelAccess>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let keys = access_keys(&input)?;
    if input.image_price_micro_usd.is_some()
        && (!input.enabled
            || input.models.len() != 1
            || !crate::inference::images::account::image_id(&input.models[0])
            || workspace.pool.supply.is_none())
    {
        return Err(invalid().into());
    }
    let enabled = input.enabled;
    let has_supply = workspace.pool.supply.is_some();
    let identity = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        operations::Identity::new(
            &store,
            input.operation_id,
            (
                "model-access",
                input.expected_revision,
                &keys,
                enabled,
                input.image_price_micro_usd,
            ),
        )?
    };
    let revision = operations::edit_catalog(&s, &workspace, &tag, identity, move |store| {
        prepare_access(store, input, keys, has_supply)
    })
    .await?;
    Ok(http::success(AccessState { revision, enabled }))
}

#[cfg(test)]
pub(super) fn enable_fixture_model(workspace: &Workspace, model: &str) {
    let expected_revision = workspace.store.lock().unwrap().model_order.revision;
    let input = ModelAccess {
        operation_id: None,
        expected_revision,
        models: vec![model.into()],
        enabled: true,
        image_price_micro_usd: None,
    };
    let keys = access_keys(&input).unwrap();
    set_access(workspace, input, keys).unwrap_or_else(|_| panic!("model access failed"));
}

#[cfg(test)]
mod tests;
