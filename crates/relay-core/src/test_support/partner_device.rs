//! One synthetic issuer transcript for the core poller and the Hosted transfer API.
use super::Provider;
use serde_json::{Value, json};

type Step = (&'static str, &'static str, u16, Value);

pub(super) fn transcript(
    provider: Provider,
    inference: bool,
    now_ms: u64,
) -> (Vec<Step>, &'static str) {
    let mut steps = vec![];
    let (host, start, poll, uri, token) = match provider {
        Provider::KimiAi => (
            "auth.kimi.ai",
            "POST /api/oauth/device_authorization",
            "POST /api/oauth/token",
            "https://auth.kimi.ai/verify",
            "kimi-ai-fixture",
        ),
        Provider::KimiCom => (
            "auth.kimi.com",
            "POST /api/oauth/device_authorization",
            "POST /api/oauth/token",
            "https://auth.kimi.com/verify",
            "kimi-com-fixture",
        ),
        Provider::GrokBuild => {
            steps.push((
                "auth.x.ai",
                "GET /.well-known/openid-configuration",
                200,
                json!({
                    "issuer":"https://auth.x.ai",
                    "device_authorization_endpoint":"https://auth.x.ai/device",
                    "token_endpoint":"https://auth.x.ai/token",
                }),
            ));
            (
                "auth.x.ai",
                "POST /device",
                "POST /token",
                "https://auth.x.ai/verify",
                "fixture",
            )
        }
        Provider::MuseCode => (
            "auth.meta.com",
            "POST /oidc/device/authorization/",
            "POST /oidc/device/token/",
            "https://www.meta.com/device",
            "dca:fixture",
        ),
        Provider::Copilot => (
            "github.com",
            "POST /login/device/code",
            "POST /login/oauth/access_token",
            "https://github.com/login/device",
            "gho_fixture",
        ),
        _ => unreachable!(),
    };
    steps.push((
        host,
        start,
        200,
        json!({
            "verification_uri":uri, "device_code":"issuer-secret", "user_code":"ABCD",
            "expires_in":300, "interval":5,
        }),
    ));
    steps.push((
        host,
        poll,
        200,
        json!({"access_token":token, "expires_in":300, "refresh_token":"private-refresh"}),
    ));
    if provider == Provider::Copilot {
        steps.push(("api.github.com", "GET /user", 200, json!({"id":42})));
    }
    if inference {
        match provider {
            Provider::Copilot => steps.push((
                "api.github.com",
                "GET /copilot_internal/v2/token",
                200,
                json!({"token":"child","expires_at":now_ms/1000+900,
                    "endpoints":{"api":"https://api.individual.githubcopilot.com"}}),
            )),
            Provider::MuseCode => steps.push((
                "api.meta.ai",
                "POST /muse-code/key",
                200,
                json!({"api_key":"child","base_url":"https://api.meta.ai/v1",
                    "is_subs_active":true,"require_payment":false}),
            )),
            _ => {}
        }
    }
    (steps, token)
}
