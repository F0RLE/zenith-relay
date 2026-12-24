use super::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use uuid::Uuid;
use zenith_relay_core::providers::{
    connectors::{AccountConnector, AccountSignInFlow, AuthCapabilities, AuthTarget},
    keys::{KeyAuthorization, KeyConnector, KeyEndpoint, SubscriptionKey, router_messages},
    partner::Provider,
};
use zenith_relay_core::{WireApi, is_hosted_bare_model_id, is_hosted_model_id};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Authorization {
    SubscriptionKey,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    authorization: Option<Authorization>,
    connector: Option<KeyConnector>,
    operation_id: Uuid,
    label: String,
    endpoint: String,
    declared_models: Vec<String>,
    proxied: bool,
    verifier_digest: String,
    payload_mac: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RouteEdit {
    Keep,
    Direct,
    Proxy,
}

impl RouteEdit {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Direct => "direct",
            Self::Proxy => "proxy",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditInput {
    authorization: Option<Authorization>,
    connector: Option<KeyConnector>,
    operation_id: Uuid,
    expected_revision: String,
    label: String,
    endpoint: String,
    route: RouteEdit,
    verifier_digest: String,
    payload_mac: String,
}

/// Resolve the selected credential before applying installation policy.
/// A shared URL (e.g. MiniMax) is not sufficient to choose the billing mode.
#[derive(Debug, Eq, PartialEq)]
enum Method {
    Api,
    Partner(Provider),
    Vertex,
    Plan(SubscriptionKey),
}

impl Method {
    fn resolve(input: &Input, wire: WireApi) -> Option<Self> {
        let url = input.endpoint.as_str();
        if let Some(id) = url.strip_prefix("urn:relay:verify:") {
            let KeyConnector::Partner(provider) = input.connector? else {
                return None;
            };
            return (input.authorization.is_none()
                && !input.proxied
                && input.declared_models.is_empty()
                && id == provider.connector_id())
            .then_some(Self::Partner(provider));
        }
        if !crate::outbound::valid_text_endpoint(url) {
            return None;
        }
        match (&input.authorization, input.connector) {
            (Some(Authorization::SubscriptionKey), connector) => {
                let connector = connector?;
                let plan = SubscriptionKey::ALL
                    .into_iter()
                    .find(|p| p.connector() == connector)?;
                plan.hosted_base(url, wire)?;
                let allowed = input
                    .declared_models
                    .iter()
                    .all(|id| connector.allows_model(id));
                (!input.proxied && allowed).then_some(Self::Plan(plan))
            }
            (None, Some(KeyConnector::Partner(provider))) => {
                let bound = Provider::for_endpoint(url) == Some(provider);
                (!input.proxied && bound).then_some(Self::Partner(provider))
            }
            (None, Some(KeyConnector::Vertex)) => {
                (!input.proxied && crate::outbound::vertex_endpoint(url)).then_some(Self::Vertex)
            }
            (None, connector) => {
                if crate::outbound::vertex_endpoint(url)
                    || Provider::for_endpoint(url).is_some_and(Provider::grant_only)
                {
                    return None;
                }
                if let Some(key) = connector {
                    KeyEndpoint::hosted(key, url, wire).filter(|e| {
                        !e.subscription && e.authorization.contains(&KeyAuthorization::Key)
                    })?;
                }
                Some(Self::Api)
            }
        }
    }
}

struct Approval {
    input: Input,
    method: Method,
    digest: Token,
    mac: Token,
}

impl Approval {
    fn enabled(&self, s: &App, edit: Option<&str>) -> bool {
        let Some(admin) = s.auth.as_ref() else {
            return false;
        };
        if !matches!(self.method, Method::Api) && edit.is_some_and(|mode| mode != "keep") {
            return false;
        }
        match self.method {
            Method::Api => true,
            Method::Vertex => {
                admin.vertex_sign_in
                    && AuthCapabilities::supports_private_flow(
                        zenith_relay_core::providers::vertex::Vertex.connector_id(),
                        AuthTarget::Source,
                        AccountSignInFlow::ServiceAccount,
                    )
            }
            Method::Plan(plan) => admin.subscription_keys.contains(&plan),
            Method::Partner(provider) => {
                (edit.is_none() || !self.input.endpoint.starts_with("urn:"))
                    && admin.partner_sign_ins.iter().any(|app| {
                        app.provider == provider
                            && crate::outbound::partner_allows(app, &self.input.endpoint)
                    })
            }
        }
    }

    fn parse(input: Input) -> Option<Self> {
        let mut names = HashSet::new();
        let wire = crate::outbound::text_wire(&input.endpoint);
        let valid_id = match wire {
            WireApi::Responses | WireApi::ChatCompletions => is_hosted_model_id,
            WireApi::Messages if router_messages(&input.endpoint) => is_hosted_model_id,
            _ => is_hosted_bare_model_id,
        };
        if input.operation_id.is_nil()
            || input.label.is_empty()
            || input.label.trim() != input.label
            || input.label.encode_utf16().count() > 80
            || input.label.chars().any(char::is_control)
            || input.declared_models.len() > 128
            || !input
                .declared_models
                .iter()
                .all(|id| valid_id(id) && names.insert(id.to_ascii_lowercase()))
        {
            return None;
        }
        Some(Self {
            method: Method::resolve(&input, wire)?,
            digest: browser::decode(&input.verifier_digest)?,
            mac: browser::decode(&input.payload_mac)?,
            input,
        })
    }

    async fn execute(
        &self,
        s: &App,
        tag: &hmac::Tag,
        edit: Option<(Uuid, i64, &str)>,
    ) -> sqlx::Result<String> {
        let input = &self.input;
        let approval = |statement: &'static str| {
            sqlx::query_scalar(statement)
                .bind(&s.origin)
                .bind(tag.as_ref())
                .bind(input.operation_id)
                .bind(&input.label)
                .bind(&input.endpoint)
        };
        let query = match (&self.method, edit) {
            (Method::Plan(plan), _) => approval(
                "SELECT relay_hosted.approve_subscription_key($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            )
            .bind(&input.declared_models)
            .bind(self.digest.as_ref())
            .bind(self.mac.as_ref())
            .bind(plan.name())
            .bind(edit.map(|(source, ..)| source))
            .bind(edit.map(|(_, revision, _)| revision)),
            (_, Some((source, revision, route))) => approval(
                "SELECT relay_hosted.approve_web_source_edit($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(self.digest.as_ref())
            .bind(self.mac.as_ref())
            .bind(source)
            .bind(revision)
            .bind(route),
            (_, None) => {
                approval("SELECT relay_hosted.approve_web_source($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                    .bind(&input.declared_models)
                    .bind(input.proxied)
                    .bind(self.digest.as_ref())
                    .bind(self.mac.as_ref())
            }
        };
        query.fetch_one(&s.pool).await
    }
}

pub(super) async fn approve(State(s): State<App>, req: Request) -> Response {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        if !s
            .auth
            .as_ref()
            .is_some_and(|admin| admin.source_intake_enabled)
        {
            return Err(http::not_found().await);
        }
        crate::setup::credential(req)
            .await
            .and_then(Approval::parse)
            .filter(|a| a.enabled(&s, None))
            .ok_or_else(invalid)
    })
    .await;
    match prepared {
        Ok((tag, command)) => respond(
            command.execute(&s, &tag, None).await,
            command.input.operation_id,
        ),
        Err(response) => response.into_response(),
    }
}

pub(super) async fn configuration(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    h: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    if !owner.admin.source_intake_enabled {
        return Err(http::not_found().await.into());
    }
    owner
        .source_response(
            db::current_installation_query!(closed "relay_hosted.owner_source_configuration($1,$4,$5)"),
            source,
        )
        .await
}

pub(super) async fn approve_edit(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    req: Request,
) -> Response {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        if !s
            .auth
            .as_ref()
            .is_some_and(|admin| admin.source_intake_enabled)
        {
            return Err(http::not_found().await);
        }
        let cmd: EditInput = crate::setup::credential(req).await.ok_or_else(invalid)?;
        let revision = parse_revision(&cmd.expected_revision).ok_or_else(invalid)?;
        let route = cmd.route.as_str();
        if source.is_nil() {
            return Err(invalid());
        }
        let approval = Approval::parse(Input {
            authorization: cmd.authorization,
            connector: cmd.connector,
            operation_id: cmd.operation_id,
            label: cmd.label,
            endpoint: cmd.endpoint,
            declared_models: vec![],
            proxied: route == "proxy",
            verifier_digest: cmd.verifier_digest,
            payload_mac: cmd.payload_mac,
        })
        .filter(|a| a.enabled(&s, Some(route)))
        .ok_or_else(invalid)?;
        Ok((approval, revision, route))
    })
    .await;
    let (tag, (command, revision, route)) = match prepared {
        Ok(value) => value,
        Err(response) => return response.into_response(),
    };
    let result = command
        .execute(&s, &tag, Some((source, revision, route)))
        .await;
    respond(result, command.input.operation_id)
}

pub(super) async fn receipt(
    State(s): State<App>,
    http::PathId(op): http::PathId,
    h: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    if op.is_nil() {
        return Err(invalid().into());
    }
    owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.web_source_receipt($1,$4,$5)"),
            |query| query.bind(op),
        )
        .await
        .map(http::success)
}

pub(super) async fn catalog(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    headers: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    if source.is_nil() {
        return Err(invalid().into());
    }
    let data = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_source_model_observation($1,$4,$5,'')"),
            |query| query.bind(source),
        )
        .await?;
    if data.get("models").is_none() {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(data))
}

pub(super) async fn refresh_catalog(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    headers: HeaderMap,
) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, &headers) {
        Ok(value) => value,
        Err(error) => return error.response(),
    };
    if !admin.source_catalog_refresh
        || (!admin.catalog_refresh_sources.is_empty()
            && !admin.catalog_refresh_sources.contains(&source))
    {
        return http::not_found().await;
    }
    if source.is_nil() {
        return invalid();
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let result: sqlx::Result<String> =
        sqlx::query_scalar("SELECT relay_hosted.queue_web_catalog_refresh($1,$2,$3)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(source)
            .fetch_one(&s.pool)
            .await;
    match result.as_deref() {
        Ok("queued") => http::success(json!({"state":"queued"})),
        Ok("denied") => denied(),
        Ok("unavailable") => http::error(
            StatusCode::CONFLICT,
            "source_catalog_not_available",
            "Source catalog refresh is not available.",
        ),
        _ => unavailable(),
    }
}

pub(super) async fn cancel(
    State(s): State<App>,
    http::PathId(op): http::PathId,
    h: HeaderMap,
) -> Response {
    let tag = match owner_mutation(&s, &h) {
        Ok(tag) => tag,
        Err(err) => return err.response(),
    };
    if op.is_nil() {
        return invalid();
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let result = sqlx::query_scalar("SELECT relay_hosted.cancel_web_source($1,$2,$3)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(op)
        .fetch_one(&s.pool)
        .await;
    projection::required::<Value>(result).map_or_else(http::Rejection::into_response, http::success)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_intake",
        "Invalid source configuration.",
    )
}

fn respond(result: sqlx::Result<String>, op: Uuid) -> Response {
    match result.as_deref() {
        Ok("approved") => http::success(json!({"state":"approved","operation_id":op})),
        Ok("denied") => denied(),
        Ok("invalid") => invalid(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "source_intake_conflict",
            "Source operation already exists.",
        ),
        Ok("limit") => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "source_intake_limit",
            "Pending source approval limit reached.",
        ),
        Ok("expired") => http::error(
            StatusCode::CONFLICT,
            "source_intake_expired",
            "Source approval expired.",
        ),
        _ => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_approval_is_explicit_direct_and_model_scoped() {
        let parse = |connector: &str, endpoint: &str, proxied, model: &str| {
            let input = serde_json::from_value(json!({
                "authorization":"subscription_key","connector":connector,
                "operation_id":Uuid::from_u128(1),"label":"Fixture","endpoint":endpoint,
                "declared_models":[model],"proxied":proxied,
                "verifier_digest":"a".repeat(64),"payload_mac":"b".repeat(64),
            }))
            .unwrap();
            Approval::parse(input).map(|approval| approval.method)
        };
        for plan in SubscriptionKey::ALL {
            for route in crate::outbound::subscription_routes(&[plan]) {
                let endpoint = &route.endpoint;
                let expected = Some(Method::Plan(plan));
                assert_eq!(parse(plan.name(), endpoint, false, "model"), expected);
                assert_eq!(parse(plan.name(), endpoint, true, "model"), None);
                assert_eq!(parse("minimax", endpoint, false, "model"), None);
                let changed = format!("{endpoint}/");
                assert_eq!(parse(plan.name(), &changed, false, "model"), None);
            }
        }
        let root = "https://api.minimax.io/v1";
        assert_eq!(parse("kimi_code", root, false, "model"), None);
        let paid_only = parse("minimax_plan", root, false, "minimax-M4-Highspeed");
        assert_eq!(paid_only, None);
    }

    #[test]
    fn approval_cannot_swap_partner_methods_or_add_models_to_a_verification() {
        let parse = |provider: Option<Provider>, endpoint: &str, proxied, models: Vec<String>| {
            Approval::parse(Input {
                authorization: None,
                connector: provider.map(KeyConnector::Partner),
                operation_id: Uuid::from_u128(1),
                label: "Fixture".into(),
                endpoint: endpoint.into(),
                declared_models: models,
                proxied,
                verifier_digest: "a".repeat(64),
                payload_mac: "b".repeat(64),
            })
            .is_some()
        };
        let endpoint = Provider::KimiAi.hosted_endpoint().unwrap();
        assert!(parse(Some(Provider::KimiAi), &endpoint, false, vec![]));
        assert!(!parse(Some(Provider::KimiAi), &endpoint, true, vec![]));
        assert!(!parse(Some(Provider::KimiCom), &endpoint, false, vec![]));
        assert!(!parse(None, &endpoint, false, vec![]));
        let verify = "urn:relay:verify:google.antigravity_pkce";
        assert!(parse(Some(Provider::Antigravity), verify, false, vec![]));
        let models = vec!["fixture".into()];
        assert!(!parse(Some(Provider::Antigravity), verify, false, models));
        assert!(!parse(Some(Provider::GoogleUltra), verify, false, vec![]));
        assert!(!parse(None, verify, false, vec![]));
    }

    #[test]
    fn declared_models_keep_exact_ids_and_use_the_endpoint_grammar() {
        let parse = |path: &str, models: &[&str]| {
            Approval::parse(Input {
                authorization: None,
                connector: None,
                operation_id: Uuid::from_u128(1),
                label: "Fixture".into(),
                endpoint: format!("https://provider.example.test{path}"),
                declared_models: models.iter().map(|id| (*id).to_owned()).collect(),
                proxied: false,
                verifier_digest: "a".repeat(64),
                payload_mac: "b".repeat(64),
            })
        };
        let models = ["provider/Model", "Model:fast", "other"];
        assert_eq!(parse("/v1", &models).unwrap().input.declared_models, models);
        for path in [
            "/v1/messages",
            "/v1beta",
            "/v1/interactions",
            "/v1beta/interactions",
        ] {
            assert!(parse(path, &["Model.v2"]).is_some());
            assert!(parse(path, &["provider/Model"]).is_none());
            assert!(parse(path, &["Model:fast"]).is_none());
        }
        assert!(parse("/v1", &["Model", "model"]).is_none());
        assert!(parse("/v1/chat/completions", &models).is_some());
        assert!(parse("/v1", &[" Model"]).is_none());
    }

    #[test]
    fn named_credentials_only_accept_their_metered_endpoint() {
        let parse = |connector: &str, endpoint: &str| {
            let input = serde_json::from_value(json!({
                "connector": connector,
                "operation_id": Uuid::from_u128(1),
                "label": "Fixture",
                "endpoint": endpoint,
                "declared_models": [],
                "proxied": false,
                "verifier_digest": "a".repeat(64),
                "payload_mac": "b".repeat(64),
            }))
            .unwrap();
            Approval::parse(input).is_some()
        };
        for (connector, endpoint) in [
            ("anthropic", "https://api.anthropic.com/v1/messages"),
            ("huggingface", "https://router.huggingface.co/v1"),
            ("huggingface", "https://router.huggingface.co/v1/messages"),
            (
                "huggingface",
                "https://router.huggingface.co/v1/chat/completions",
            ),
            (
                "openrouter",
                "https://openrouter.ai/api/v1/chat/completions",
            ),
            ("minimax", "https://api.minimax.io/anthropic/v1/messages"),
            ("minimax", "https://api.minimax.io/v1"),
            ("gemini", "https://generativelanguage.googleapis.com/v1beta"),
        ] {
            assert!(parse(connector, endpoint), "{endpoint}");
        }
        for endpoint in [
            "https://api.minimax.io/v1",
            "https://api.minimax.io/v1/chat/completions",
        ] {
            assert!(!parse("minimax_plan", endpoint));
        }
        let unsupported = "https://router.huggingface.co/v1/interactions";
        assert!(!parse("huggingface", unsupported));
        for host in ["api.moonshot.cn", "api.moonshot.ai"] {
            for suffix in ["/v1", "/v1/chat/completions", "/anthropic/v1/messages"] {
                assert!(parse("moonshot", &format!("https://{host}{suffix}")));
            }
            assert!(!parse("moonshot", &format!("https://{host}/v1/messages")));
        }
        assert!(!parse("gemini", "https://api.anthropic.com/v1/messages"));
        let impostor = "https://api.anthropic.com.example.test/v1/messages";
        assert!(!parse("anthropic", impostor));
    }
}
