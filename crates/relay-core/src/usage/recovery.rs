use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::LazyLock};

/// Guidance for a failed request, not proof of execution or permission to retry.
/// A disconnected client or an uncertain outcome takes priority over the category.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestRecovery {
    Queue,
    Limit,
    Quota,
    Spending,
    Balance,
    Budget,
    SignIn,
    Refresh,
    Storage,
    Credentials,
    Catalog,
    CatalogConnection,
    Update,
    Restore,
    Verify,
    Access,
    AccessMode,
    Pool,
    Model,
    Size,
    Tool,
    FullHistory,
    LatestMessage,
    WaitForMessage,
    ThreadSettings,
    History,
    Parameters,
    Encoding,
    Policy,
    Socket,
    Reconnect,
    Connection,
    Transport,
    Partial,
    Cancelled,
    LocalApi,
    TokenCount,
}

impl RequestRecovery {
    pub fn for_category(category: &str) -> Option<Self> {
        static BY_CATEGORY: LazyLock<HashMap<&str, RequestRecovery>> = LazyLock::new(|| {
            let groups: HashMap<RequestRecovery, Vec<&str>> =
                serde_json::from_str(include_str!("request-recovery.json"))
                    .expect("valid built-in request recovery catalog");
            groups
                .into_iter()
                .flat_map(|(action, codes)| codes.into_iter().map(move |code| (code, action)))
                .collect()
        });
        BY_CATEGORY.get(category).copied()
    }
}
