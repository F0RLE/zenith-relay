use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Automatic,
    RoundRobin,
    Failover,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation_id: Uuid,
    scope_id: Uuid,
    expected_revision: revision::Digest,
    mode: Mode,
    member_order: Vec<Uuid>,
}

impl Change {
    fn valid(&self) -> bool {
        !self.operation_id.is_nil()
            && !self.scope_id.is_nil()
            && (matches!(self.mode, Mode::Automatic) || !self.member_order.is_empty())
            && valid_member_order(&self.member_order)
    }

    fn query<'q>(&'q self, s: &'q App, tag: &'q hmac::Tag) -> ChangeQuery<'q> {
        sqlx::query_scalar("SELECT relay_hosted.change_pool_rotation($1,$2,$3,$4,$5,$6,$7)")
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
        Ok(_) => capacity(),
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
    Ok(respond(
        cmd.query(&s, &tag).fetch_one(&s.pool).await,
        cmd.operation_id,
    ))
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_pool_rotation",
        "Invalid pool rotation policy.",
    )
}

fn capacity() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "pool_rotation_capacity",
        "The member list exceeds the rotation editor limit.",
    )
}

fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("capacity") => capacity(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "pool_rotation_changed",
            "Reload the current rotation policy.",
        ),
        Ok(code) => confirmation::mutation_response(code, operation_id, invalid),
        Err(_) => unavailable(),
    }
}
