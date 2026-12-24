use super::{account_pricing_families, pricing_context};
use crate::local_pool::{
    error::{CommandError, ErrorCode, LocalPoolError},
    state::DesktopState,
    store::telemetry_db::{
        CacheSession, CacheSessionScope, LocalUsagePage, WeeklyCapacityQuery, WeeklyCapacityReport,
    },
    weekly_capacity::WeeklyCapacityInputs,
};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;
use zenith_relay_core::protocol::UsageQuery;

#[tauri::command]
pub async fn get_local_weekly_capacity(
    input: Option<WeeklyCapacityQuery>,
    state: State<'_, DesktopState>,
) -> Result<WeeklyCapacityReport, CommandError> {
    let state = state.inner().clone();
    super::run_blocking(move || {
        let now = zenith_relay_core::unix_time_ms();
        let mut query = input.unwrap_or_default();
        let (coverage, inventory) = {
            let store = state.store()?;
            if let Some(id) = &query.account_id
                && let Some(group) = store.gateway().account_route_group(id)
            {
                query.linked_ids.clone_from(&group.account_ids);
            }
            (
                store.gateway().weekly_capacity_coverage.clone(),
                query.to_ms.is_none_or(|to| to >= now).then(|| {
                    (
                        store.accounts().to_vec(),
                        store.gateway().account_routes.clone(),
                    )
                }),
            )
        };
        let Some((accounts, routes)) = inventory else {
            return state
                .telemetry
                .weekly_capacity_report(query, now, &[], &coverage);
        };
        let facts = match state.cached_account_credential_facts(&accounts) {
            Ok(facts) => facts,
            // A locked credential store prevents current attribution, not a history read.
            Err(error) if error.code == ErrorCode::SecretStoreUnavailable => {
                return state
                    .telemetry
                    .weekly_capacity_report(query, now, &[], &coverage);
            }
            Err(error) => return Err(error),
        };
        let catalog = state.pricing_catalog();
        let capacity =
            WeeklyCapacityInputs::new(&accounts, &routes, &facts, &coverage, &catalog, now);
        let observations = capacity.observations().collect::<Vec<_>>();
        state
            .telemetry
            .weekly_capacity_report(query, now, &observations, &coverage)
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn get_local_usage_page(
    input: Option<UsageQuery>,
    include_report: Option<bool>,
    account_card_id: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<LocalUsagePage, CommandError> {
    // SQLite and pricing must not occupy the desktop event-loop thread.
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        load_local_usage_page(
            input,
            include_report.unwrap_or(true),
            account_card_id,
            &state,
        )
    })
    .await
    .map_err(|_| LocalPoolError::new(ErrorCode::Io, "Local usage read was interrupted"))?
}

fn load_local_usage_page(
    usage_query: Option<UsageQuery>,
    include_report: bool,
    account_card_id: Option<String>,
    state: &DesktopState,
) -> Result<LocalUsagePage, CommandError> {
    let (model_price_overrides, sources, account_families, card_ids) = {
        let store = state.store()?;
        (
            store.gateway().model_price_overrides.clone(),
            store.sources().to_vec(),
            account_pricing_families(store.accounts()).collect::<Vec<_>>(),
            account_card_id.as_deref().map_or_else(Vec::new, |id| {
                store
                    .gateway()
                    .account_route_scope(id)
                    .connection_ids()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            }),
        )
    };
    let catalog = state.pricing_catalog();
    let reference_catalog = state.model_metadata_catalog();
    let context = pricing_context(
        &model_price_overrides,
        &sources,
        account_families,
        &reference_catalog,
    );
    let query = normalize_usage_query(usage_query.unwrap_or_default());
    let mut page = state
        .telemetry
        .read_usage_page(&query, &catalog, &context, include_report, &card_ids)
        .map_err(CommandError::from)?;
    page.pricing.catalog_status = state.pricing_status();
    Ok(page)
}

#[tauri::command]
pub async fn clear_local_usage(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    let telemetry = state.telemetry.clone();
    super::run_blocking(move || telemetry.clear())
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn get_local_cache_sessions(
    input: Option<UsageQuery>,
    scope: Option<CacheSessionScope>,
    state: State<'_, DesktopState>,
) -> Result<Vec<CacheSession>, CommandError> {
    // Session history may scan SQLite. Never block the desktop event loop
    // while opening request details, even when another query owns the DB lock.
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state
            .telemetry
            .cache_sessions(
                &normalize_usage_query(input.unwrap_or_default()),
                scope.as_ref(),
            )
            .map_err(CommandError::from)
    })
    .await
    .map_err(|_| LocalPoolError::new(ErrorCode::Io, "Cache session read was interrupted"))?
}

pub(super) fn normalize_usage_query(mut query: UsageQuery) -> UsageQuery {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_default();
    query.normalize_at(now);
    query
}
