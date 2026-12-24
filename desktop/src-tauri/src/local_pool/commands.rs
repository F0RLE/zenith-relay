pub(crate) mod account_routes;
pub(crate) mod automations;
pub(crate) mod connections;
pub(crate) mod gateway;
pub(crate) mod oauth;
pub(crate) mod pool;
pub(crate) mod profiles;
pub(crate) mod proxies;
pub(crate) mod recovery;
pub(crate) mod state;
pub(crate) mod usage;

#[cfg(test)]
mod pricing_context_tests;
#[cfg(test)]
mod rotation_regression_test;
use super::runtime;

use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::{LocalAccountRecord, ProviderSourceRecord},
};
use std::{collections::BTreeMap, path::PathBuf};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use zenith_relay_core::{
    ApiModelPriceOverride, PricingContext, SourcePricingMetadata, SourceProtocolBinding,
    SourceProtocolResolution, cache_write_model_ids, model_metadata::ModelMetadataCatalog,
};

/// Move owned local I/O off both the window thread and async executor. Await
/// completion so callers retain the operation's result and error semantics.
pub(in crate::local_pool) async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> LocalResult<T> + Send + 'static,
) -> LocalResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "Local operation was interrupted"))?
}

pub(crate) fn pick_export_path(
    app: &AppHandle,
    filename: impl Into<String>,
    filter: &str,
    extension: &str,
) -> LocalResult<Option<PathBuf>> {
    app.dialog()
        .file()
        .add_filter(filter, &[extension])
        .set_file_name(filename)
        .blocking_save_file()
        .map(|path| {
            path.into_path()
                .map_err(|_| LocalPoolError::invalid_state("selected export path is invalid"))
        })
        .transpose()
}

pub(super) fn account_pricing_families(
    accounts: &[LocalAccountRecord],
) -> impl ExactSizeIterator<Item = (String, String)> {
    accounts.iter().map(|account| {
        (
            account.account.id.clone(),
            account
                .provider_family
                .clone()
                .unwrap_or_else(|| "openai".to_owned()),
        )
    })
}

pub(super) fn account_pricing_context(
    model_price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
    families: impl IntoIterator<Item = (String, String)>,
) -> PricingContext {
    let mut context = PricingContext::from_global_manual_prices(model_price_overrides);
    context.account_provider_families = families.into_iter().collect();
    context
}

pub(super) fn insert_source_pricing(
    context: &mut PricingContext,
    source: &ProviderSourceRecord,
    bindings: &[SourceProtocolBinding],
) {
    context.source_metadata.insert(
        source.id.clone(),
        SourcePricingMetadata {
            pricing_provider: source.pricing_provider.clone(),
            official_provider_family: source.official_provider_family.clone(),
            cache_write_models: cache_write_model_ids(bindings),
        },
    );
    context.insert_source_model_prices(
        source.id.clone(),
        &source.detected_model_prices,
        &source.model_price_overrides,
    );
}

/// Build pricing for usage reads that do not already have projected sources.
pub(super) fn pricing_context(
    model_price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
    sources: &[ProviderSourceRecord],
    account_pricing_families: impl IntoIterator<Item = (String, String)>,
    reference_catalog: &ModelMetadataCatalog,
) -> PricingContext {
    let mut context = account_pricing_context(model_price_overrides, account_pricing_families);
    for source in sources {
        let bindings = source
            .resolved_protocol_bindings_with_catalog(Some(reference_catalog))
            .unwrap_or_default();
        insert_source_pricing(&mut context, source, &bindings);
    }
    context
}

pub(in crate::local_pool) use runtime::{
    apply_local_gateway_key_scope, apply_source_policies_if_running, core_error, current_time_ms,
    fail_closed, fence_runtime_candidates, queue_active_client_catalog_refresh,
    record_catalog_refresh_result, refresh_local_gateway_key_scope_if_running,
    restart_after_secret_change, restart_or_rollback, runtime_account_policy, runtime_from_store,
    sync_gateway_or_rollback, sync_running_account_states,
};

#[cfg(test)]
mod blocking_command_tests {
    use super::*;
    use std::{
        future::Future,
        sync::mpsc,
        task::{Context, Poll, Waker},
        time::Duration,
    };

    #[tokio::test(flavor = "current_thread")]
    async fn local_io_yields_without_waiting_on_the_calling_thread() {
        let caller = std::thread::current().id();
        let (release, wait) = mpsc::channel();
        let mut operation = Box::pin(run_blocking(move || {
            // The watchdog prevents a synchronous regression from hanging CI.
            let released = wait.recv_timeout(Duration::from_secs(2)).is_ok();
            Ok((std::thread::current().id(), released))
        }));
        let first_poll = operation
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        let yielded = first_poll.is_pending();
        let _ = release.send(());
        let result = match first_poll {
            Poll::Ready(result) => result,
            Poll::Pending => operation.await,
        }
        .unwrap();
        assert!(
            yielded,
            "local I/O must yield while the operation is blocked"
        );
        assert_ne!(result.0, caller);
        assert!(
            result.1,
            "the caller must run before the operation finishes"
        );
    }

    #[tokio::test]
    async fn local_io_preserves_structured_errors() {
        let error = run_blocking(|| {
            Err::<(), _>(LocalPoolError::new(
                ErrorCode::Conflict,
                "synthetic conflict",
            ))
        })
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(error.message, "synthetic conflict");
    }
}
