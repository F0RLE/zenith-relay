use crate::local_pool::models::LocalAccountRecord;
use zenith_relay_core::{automations::WakeAdapterPolicy, quota::QuotaAdapterCapabilities};

pub(in crate::local_pool) fn codex_wake_policy(
    account: &LocalAccountRecord,
    capabilities: &QuotaAdapterCapabilities,
) -> WakeAdapterPolicy {
    WakeAdapterPolicy::countdown(
        capabilities.wake_windows.clone(),
        account.wake_model_inventory().allowed_ids(),
    )
}
