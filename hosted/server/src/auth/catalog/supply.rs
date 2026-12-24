use super::*;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Primary {
    Api,
    Subscription,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SupplyRequest {
    operation_id: Uuid,
    expected_revision: String,
    primary: Primary,
    backup_sources: Vec<Uuid>,
}

struct Change {
    item: Uuid,
    operation: Uuid,
    revision: i64,
    primary: Primary,
    backup: Vec<Uuid>,
}

impl Change {
    fn prepare(item: Uuid, request: SupplyRequest) -> Option<Self> {
        if request.operation_id.is_nil()
            || !valid_member_order(&request.backup_sources)
            || (matches!(request.primary, Primary::Api) && !request.backup_sources.is_empty())
        {
            return None;
        }
        Some(Self {
            item,
            operation: request.operation_id,
            revision: parse_revision(&request.expected_revision)?,
            primary: request.primary,
            backup: request.backup_sources,
        })
    }

    async fn apply(&self, s: &App, tag: &hmac::Tag) -> Response {
        let result = sqlx::query_scalar(
            "SELECT relay_hosted.change_text_supply_policy($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(self.item)
        .bind(self.operation)
        .bind(self.revision)
        .bind(match self.primary {
            Primary::Api => "api",
            Primary::Subscription => "subscription",
        })
        .bind(&self.backup)
        .fetch_one(&s.pool)
        .await;
        respond(result, self.operation)
    }
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    headers: HeaderMap,
) -> http::ResponseResult {
    read_rule_settings(
        &s,
        id,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_text_supply($1,$4,$5)"),
    )
    .await
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    match session_policy(&s, query, req, invalid, |cmd| Change::prepare(id, cmd)).await {
        Ok((tag, change)) => change.apply(&s, &tag).await,
        Err(response) => response.into_response(),
    }
}

fn respond(result: sqlx::Result<String>, operation: Uuid) -> Response {
    confirmation::mutation_response(result, operation, invalid, |code| {
        Some(match code {
            "subscription_unqualified" => MutationRejection::conflict(
                "subscription_unqualified",
                "No qualified subscription for this offer.",
            ),
            "conflict" | "backup_unavailable" => MutationRejection::conflict(
                "model_supply_changed",
                "Reload the model supply and approved sources.",
            ),
            _ => return None,
        })
    })
}
