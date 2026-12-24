use super::{
    Account, App, Store, Target, account_catalog, authorize, catalog, changed, find, http, invalid,
    not_found, selected_account, storage_error,
};
use axum::{extract::State, http::HeaderMap};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;
use zenith_relay_core::{
    MAX_MODEL_LIST_LEN,
    accounts::MAX_PURCHASE_COST_MICRO_USD,
    is_valid_model_id, model_id_key,
    model_metadata::ModelMetadataCatalog,
    pricing::{AccountSalePricing, PricingCatalog, PricingCatalogLoader, TokenPrice},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct Update {
    #[serde(skip_serializing)]
    pub(super) operation_id: Option<Uuid>,
    pub(super) revision: Uuid,
    pub(super) rules_revision: Uuid,
    changes: Vec<ModelChange>,
    pub(super) draining: bool,
    pub(super) purchase_cost_micro_usd: Option<u64>,
    #[serde(default, deserialize_with = "read_sale_pricing")]
    pub(super) sale_pricing: Option<AccountSalePricing>,
}

// AccountChange's internal tag buffers map keys as strings. Decode this field
// with JSON's integer-key support for the shared tier -> threshold -> rates map.
fn read_sale_pricing<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AccountSalePricing>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ModelChange {
    model: String,
    allowed: bool,
}

impl Update {
    // Fingerprint exactly the edit that will be applied. Validate the original
    // spelling first so normalization cannot hide a control character.
    pub(super) fn normalize(&mut self) -> http::ResponseResult<()> {
        if self.changes.len() > MAX_MODEL_LIST_LEN
            || self.revision.is_nil()
            || self.rules_revision.is_nil()
            || self
                .purchase_cost_micro_usd
                .is_some_and(|cost| cost > MAX_PURCHASE_COST_MICRO_USD)
            || self.sale_pricing.as_ref().is_some_and(|p| !p.is_valid())
        {
            return Err(invalid().into());
        }
        self.purchase_cost_micro_usd = self.purchase_cost_micro_usd.filter(|&cost| cost > 0);
        for change in &mut self.changes {
            if !is_valid_model_id(&change.model) {
                return Err(invalid().into());
            }
            change.model = model_id_key(&change.model);
        }
        self.changes.sort_unstable_by(|a, b| a.model.cmp(&b.model));
        if self.changes.windows(2).any(|p| p[0].model == p[1].model) {
            return Err(invalid().into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct ModelFlag {
    model: String,
    publisher: Option<String>,
    allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<TokenPrice>,
}

#[derive(Serialize)]
pub(super) struct Settings {
    revision: Uuid,
    rules_revision: Uuid,
    draining: bool,
    purchase_cost_micro_usd: Option<u64>,
}

pub(super) fn settings(row: &Account) -> Settings {
    let rules = &row.operating.member_rules;
    Settings {
        revision: row.operating.revision,
        rules_revision: rules.revision,
        draining: rules.draining,
        purchase_cost_micro_usd: rules.purchase_cost_micro_usd,
    }
}

pub(super) fn allowed(row: &Account, key: &str) -> bool {
    !row.operating.member_rules.excluded_models.contains(key)
}

#[derive(Serialize)]
pub(super) struct View {
    #[serde(flatten)]
    settings: Settings,
    sale_pricing: AccountSalePricing,
    pool_discounts: super::super::store::SaleDiscounts,
    items: Vec<ModelFlag>,
}

pub(super) fn models(row: &Account) -> impl Iterator<Item = &str> {
    account_catalog(row)
        .into_iter()
        .flat_map(|catalog| catalog.model_ids())
        // The scheduler treats a trailing star as a pattern, not a model ID.
        .filter(move |model| {
            is_valid_model_id(model)
                && !model.contains('*')
                && (!zenith_relay_core::is_image_model_id(model)
                    || zenith_relay_core::account_images_available(row.method, row.plan.as_deref()))
        })
}

pub(super) fn view(
    store: &Store,
    row: &Account,
    metadata: &ModelMetadataCatalog,
    pricing: Option<&PricingCatalog>,
) -> View {
    let rules = &row.operating.member_rules;
    View {
        settings: settings(row),
        sale_pricing: rules.sale_pricing.clone(),
        pool_discounts: store.model_order.sale_discounts.clone(),
        items: catalog::member_items(store, row, metadata)
            .map(
                |catalog::CatalogModel {
                     model, publisher, ..
                 }| ModelFlag {
                    allowed: allowed(row, &model_id_key(&model)),
                    reference: pricing
                        .and_then(|catalog| catalog.resolve_account(&model, Some("openai")).quote),
                    publisher,
                    model,
                },
            )
            .collect(),
    }
}

pub(in crate::auth::local_accounts) async fn read(
    State(app): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&app, &headers, false).await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    let row = store
        .active_account(id)
        .filter(|_| store.is_selected(id))
        .ok_or_else(not_found)?;
    let pricing = workspace
        .pool
        .model_reference
        .pricing
        .as_ref()
        .map(PricingCatalogLoader::snapshot);
    Ok(http::success(view(
        &store,
        row,
        &catalog::metadata(&workspace.pool),
        pricing.as_deref(),
    )))
}

#[cfg(test)]
pub(super) fn apply(
    workspace: &super::Workspace,
    id: Uuid,
    mut input: Update,
) -> http::ResponseResult<()> {
    input.normalize()?;
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let next = prepare(&store, id, input)?;
    workspace.pool.commit(&mut store, next, &[id], false)
}

pub(super) fn prepare(
    store: &Store,
    id: Uuid,
    input: Update,
) -> http::ResponseResult<Vec<Account>> {
    let target = Target {
        id,
        revision: input.revision,
    };
    let row = selected_account(store, &target)?;
    let current = &row.operating.member_rules;
    if current.revision != input.rules_revision {
        return Err(changed().into());
    }
    let mut next_rules = current.clone();
    if !input.changes.is_empty() {
        let known: BTreeSet<_> = models(row).map(model_id_key).collect();
        for change in input.changes {
            let key = change.model;
            if !known.contains(&key) {
                return Err(changed().into());
            }
            if change.allowed {
                next_rules.excluded_models.remove(&key);
            } else {
                next_rules.excluded_models.insert(key);
            }
        }
        if next_rules.excluded_models.len() > MAX_MODEL_LIST_LEN {
            return Err(invalid().into());
        }
    }
    next_rules.draining = input.draining;
    next_rules.purchase_cost_micro_usd = input.purchase_cost_micro_usd;
    if let Some(prices) = input.sale_pricing {
        next_rules.sale_pricing = prices;
    }
    if next_rules.draining == current.draining
        && next_rules.purchase_cost_micro_usd == current.purchase_cost_micro_usd
        && next_rules.excluded_models == current.excluded_models
        && next_rules.sale_pricing == current.sale_pricing
    {
        return Ok(store.accounts.clone());
    }
    // Keep the grant/observation revision; publish the new policy in place.
    next_rules.revision = Uuid::new_v4();
    let mut next = store.accounts.clone();
    find(&mut next, &target)?.operating.member_rules = next_rules;
    Ok(next)
}
