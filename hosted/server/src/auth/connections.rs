use super::*;
use axum::extract::RawQuery;
use serde::Deserialize;
use uuid::Uuid;
use zenith_relay_core::providers::{
    keys::KeyConnector,
    partner::{Access, Application, ConnectorInfo},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    after: Option<Uuid>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum InventoryView {
    #[default]
    All,
    Api,
    Proxies,
    Trash,
}

impl InventoryView {
    fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Api => "api",
            Self::Proxies => "proxies",
            Self::Trash => "trash",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerQuery {
    after: Option<Uuid>,
    #[serde(default)]
    view: InventoryView,
}

pub(super) fn cursor(q: Option<&str>) -> Result<Option<Uuid>, ()> {
    http::parse_bounded_query::<Cursor>(q, 64).map(|v| v.after)
}

#[derive(serde::Serialize)]
struct PartnerAuthorization {
    #[serde(flatten)]
    info: ConnectorInfo,
    connector: KeyConnector,
    endpoint: String,
}

fn partner_authorization(app: &Application) -> Option<PartnerAuthorization> {
    Some(PartnerAuthorization {
        info: app.connector_info(Access::Hosted)?,
        connector: KeyConnector::Partner(app.provider),
        endpoint: crate::outbound::partner_target(app)?,
    })
}

pub(super) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    let Ok(OwnerQuery { after, view }) = http::parse_bounded_query(q.as_deref(), 96) else {
        return Err(http::error(
            StatusCode::BAD_REQUEST,
            "invalid_cursor",
            "Invalid connection query.",
        )
        .into());
    };
    let mut page = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_connections($1,$4,$5,$6)"),
            |query| query.bind(after).bind(view.as_str()),
        )
        .await?;
    // Key intake is independent of the private account controller. Return
    // the catalog once per listing, even if there are no saved sources.
    if owner.admin.source_intake_enabled
        && after.is_none()
        && matches!(view, InventoryView::All | InventoryView::Api)
    {
        page["key_connectors"] = serde_json::json!(crate::outbound::key_connectors());
        // Readiness describes issuer setup, not permission to write to the vault.
        page["authorization_methods"] = serde_json::json!(owner.admin.authorization_methods);
        if !owner.admin.subscription_keys.is_empty() {
            page["subscription_authorizations"] = serde_json::json!(
                crate::outbound::subscription_routes(&owner.admin.subscription_keys)
            );
        }
        let mut methods = Vec::new();
        for (enabled, connector) in [
            (owner.admin.openrouter_sign_in, KeyConnector::Openrouter),
            (owner.admin.huggingface_sign_in, KeyConnector::Huggingface),
            (owner.admin.vertex_sign_in, KeyConnector::Vertex),
        ] {
            if enabled && let Some(method) = connector.sign_in_method() {
                methods.push(serde_json::json!({
                    "connector": connector, "method": method, "route": "direct"
                }));
            }
        }
        if !methods.is_empty() {
            page["source_authorizations"] = methods.into();
        }
        if !owner.admin.partner_sign_ins.is_empty() {
            let methods: Vec<_> = owner
                .admin
                .partner_sign_ins
                .iter()
                .filter_map(partner_authorization)
                .collect();
            page["partner_authorizations"] = serde_json::json!(methods);
        }
    }
    Ok(http::success(page))
}
