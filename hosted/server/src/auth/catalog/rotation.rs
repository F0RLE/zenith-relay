use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Automatic,
    RoundRobin,
    Failover,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SourceLimits {
    source_id: Uuid,
    max_concurrency: u32,
    requests_per_minute: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation_id: Uuid,
    scope_id: Uuid,
    expected_revision: revision::Digest,
    mode: Mode,
    member_order: Vec<Uuid>,
    #[serde(default)]
    limits: Vec<SourceLimits>,
}

impl Change {
    fn valid(&self) -> bool {
        let mut seen = BTreeSet::new();
        !self.operation_id.is_nil()
            && !self.scope_id.is_nil()
            && (matches!(self.mode, Mode::Automatic) || !self.member_order.is_empty())
            && valid_member_order(&self.member_order)
            && self.limits.len() <= self.member_order.len()
            && self.limits.iter().all(|limit| {
                self.member_order.contains(&limit.source_id)
                    && seen.insert(limit.source_id)
                    && limit.max_concurrency <= crate::inference::API_WINDOW_MAX
                    && zenith_relay_core::PoolRoutingMember::validate_limits(
                        limit.max_concurrency,
                        limit.requests_per_minute,
                    )
                    .is_ok()
            })
    }

    fn query<'q>(&'q self, s: &'q App, tag: &'q hmac::Tag) -> ChangeQuery<'q> {
        sqlx::query_scalar("SELECT relay_hosted.change_pool_rotation($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(self.operation_id)
            .bind(self.scope_id)
            .bind(self.expected_revision.as_str())
            .bind(match self.mode {
                Mode::Automatic => "automatic",
                Mode::RoundRobin => "round_robin",
                Mode::Failover => "failover",
            })
            .bind(&self.member_order)
            .bind(sqlx::types::Json(&self.limits))
    }
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    h: HeaderMap,
) -> Response {
    match owner_projection_value(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.owner_pool_rotation($1,$4)"),
        query.is_some().then_some(invalid),
    )
    .await
    {
        Ok(view) if view.get("error").is_none() => http::success(view),
        Ok(view) if view["error"] == "missing" => http::not_found().await,
        Ok(_) => CAPACITY.response(),
        Err(response) => response.into_response(),
    }
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> http::ResponseResult {
    let (tag, cmd) = session_policy(&s, query, req, invalid, |cmd: Change| {
        cmd.valid().then_some(cmd)
    })
    .await?;
    let result = cmd.query(&s, &tag).fetch_one(&s.pool).await;
    let response = confirmation::mutation_response(result, cmd.operation_id, invalid, |code| {
        Some(match code {
            "capacity" => CAPACITY,
            "conflict" => MutationRejection::conflict(
                "pool_rotation_changed",
                "Reload the current rotation policy.",
            ),
            _ => return None,
        })
    });
    Ok(response)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_pool_rotation",
        "Invalid pool rotation policy.",
    )
}

const CAPACITY: MutationRejection = MutationRejection::conflict(
    "pool_rotation_capacity",
    "The member list exceeds the rotation editor limit.",
);
