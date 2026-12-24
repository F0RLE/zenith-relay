//! Independent endpoint expectations from the approved source through discovery and send.
use super::{Provider, oauth_peer::WireStep};
use serde_json::{Value, json};
use zenith_relay_core::WireApi;

#[path = "../../../../../../crates/relay-core/src/test_support/model_reply.rs"]
mod model_reply;

pub(super) fn metered(endpoint: &str, wire: WireApi) -> Vec<WireStep> {
    let url = url::Url::parse(endpoint).unwrap();
    let path = url.path();
    let submit = match wire {
        WireApi::Gemini => format!("{path}/models/model:generateContent"),
        WireApi::Responses => format!("{path}/responses"),
        _ => path.to_owned(),
    };
    let root = match url.host_str().unwrap() {
        "openrouter.ai" => "/api/v1",
        "generativelanguage.googleapis.com" => "/v1beta",
        "api.minimax.io" if wire == WireApi::Messages => "/anthropic/v1",
        "api.kimi.ai" | "api.kimi.com" => "/coding/v1",
        _ => "/v1",
    };
    let catalog = match wire {
        WireApi::Gemini => json!({"models":[
            {"name":"models/model","supportedGenerationMethods":["generateContent"]},
            {"name":"models/embedding","supportedGenerationMethods":["embedContent"]}
        ]}),
        WireApi::GeminiInteractions => json!({"models":[{"name":"models/model"}]}),
        _ => json!({"data":[{"id":"model","providers":[{"status":"live"}]}]}),
    };
    [
        (format!("GET {root}/models"), catalog),
        (
            format!("POST {submit}"),
            model_reply::success(wire, "model"),
        ),
    ]
    .map(|(action, body)| {
        (
            url.host_str().unwrap().into(),
            action,
            200,
            "application/json",
            body.to_string().into_bytes(),
        )
    })
    .into()
}

pub(super) fn direct(endpoint: &str, wire: WireApi, model: &str) -> Vec<WireStep> {
    use zenith_relay_core::providers::openrouter::API_ROOT;
    let (host, catalog, submit, models) = match endpoint {
        super::HF_ENDPOINT => (
            "router.huggingface.co",
            "GET /v1/models",
            "POST /v1/chat/completions",
            json!({"data":[{"id":"model","providers":[{"status":"live"}]},
                {"id":"offline","providers":[{"status":"error"}]}]}),
        ),
        API_ROOT => (
            "openrouter.ai",
            "GET /api/v1/models",
            "POST /api/v1/responses",
            json!({"data":[{"id":"model"}]}),
        ),
        super::VERTEX => (
            "aiplatform.googleapis.com",
            "GET /v1beta1/publishers/google/models",
            "POST /v1/projects/project-test/locations/global/publishers/google/models/gemini-model:generateContent",
            json!({"publisherModels":[{"name":"publishers/google/models/gemini-model",
                "supportedActions":{"openGenerationAiStudio":{"references":{"global":{}}}}}]}),
        ),
        _ => panic!("unexpected direct endpoint"),
    };
    let step = |action: &str, body: Value| {
        (
            host.into(),
            action.into(),
            200,
            "application/json",
            body.to_string().into_bytes(),
        )
    };
    let mut steps = vec![step(catalog, models)];
    if endpoint == API_ROOT {
        steps.push(step(
            "GET /api/v1/key",
            json!({"data":{"limit":5,"usage":2,"limit_remaining":3}}),
        ));
    }
    steps.push(step(submit, model_reply::success(wire, model)));
    steps
}

pub(super) fn script(provider: Provider, wire: WireApi) -> Vec<WireStep> {
    use Provider::*;
    if provider == Devin {
        // Field 22 contains the model ID. The generation response is a
        // Connect message with text, stop, usage and a separate end frame.
        let host = "server.codeium.com";
        let path = "POST /exa.api_server_pb.ApiServerService";
        return vec![
            (
                host.into(),
                format!("{path}/GetCliModelConfigs"),
                200,
                "application/proto",
                b"\x0a\x08\xb2\x01\x05model".to_vec(),
            ),
            (
                host.into(),
                "POST /exa.seat_management_pb.SeatManagementService/GetUserStatus".into(),
                200,
                "application/proto",
                b"\x0a\x3c\xa2\x02\x14fixture-private-user\x6a\x23\x0a\x1d\x12\x03Pro\
                  \x8a\x02\x15\x22\x13fixture-private-org\x70\x2e\x78\x00"
                    .to_vec(),
            ),
            (
                host.into(),
                format!("{path}/GetChatMessage"),
                200,
                "application/connect+proto",
                b"\0\0\0\0\x0e\x1a\x02OK\x28\x02\x3a\x06\x10\x06\x18\x01\x28\x02\x02\0\0\0\x02{}"
                    .to_vec(),
            ),
        ];
    }
    let (host, models, send) = match provider {
        KimiAi | KimiCom => (
            if provider == KimiAi {
                "api.kimi.ai"
            } else {
                "api.kimi.com"
            },
            "GET /coding/v1/models",
            match wire {
                WireApi::ChatCompletions => "POST /coding/v1/chat/completions",
                WireApi::Messages => "POST /coding/v1/messages",
                WireApi::Responses => "POST /coding/v1/responses",
                _ => unreachable!(),
            },
        ),
        Claude => (
            "api.anthropic.com",
            "GET /v1/models",
            "POST /v1/messages?beta=true",
        ),
        Copilot => (
            "api.individual.githubcopilot.com",
            "GET /models",
            match wire {
                WireApi::ChatCompletions => "POST /chat/completions",
                WireApi::Responses => "POST /responses",
                WireApi::Messages => "POST /v1/messages",
                _ => unreachable!(),
            },
        ),
        GrokBuild => ("api.x.ai", "GET /v1/models", "POST /v1/responses"),
        MuseCode => (
            "api.meta.ai",
            "GET /v1/models",
            if wire == WireApi::Responses {
                "POST /v1/responses"
            } else {
                "POST /v1/chat/completions"
            },
        ),
        GoogleUltra => (
            "generativelanguage.googleapis.com",
            "GET /v1beta/models",
            "POST /v1beta/interactions:createPerUserQuota",
        ),
        Antigravity => (
            "cloudcode-pa.googleapis.com",
            "POST /v1internal:fetchAvailableModels",
            "POST /v1internal:generateContent",
        ),
        Devin => unreachable!(),
    };
    let step = |action: &str, body: Value| {
        (
            host.into(),
            action.into(),
            200,
            "application/json",
            body.to_string().into_bytes(),
        )
    };
    let catalog = match provider {
        Antigravity => json!({"models":{
            "model":{"maxTokens":32768,"maxOutputTokens":2048,"quotaInfo":{}},
            "blocked":{"enabled":false},"private":{"internalOnly":true}
        }}),
        GoogleUltra => json!({"models":[{"name":"models/model"}]}),
        Copilot => json!({"data":[
            {"id":"model","supported_endpoints":["/chat/completions","/v1/messages","/responses"]},
            {"id":"disabled","policy":{"state":"disabled"},"supported_endpoints":["/responses"]},
            {"id":"hidden","model_picker_enabled":false,"supported_endpoints":["/chat/completions"]},
            {"id":"embeddings","capabilities":{"type":"embeddings"},"supported_endpoints":["/v1/messages"]},
            {"id":"not-offered","supported_endpoints":[]},
            {"id":"other-wire","supported_endpoints":[if wire == WireApi::Responses {
                "/chat/completions"
            } else { "/responses" }]}
        ]}),
        KimiAi | KimiCom => json!({"data":[{"id":"model","limit":{"context":65536},
            "reasoning":{"type":"only","effort":{"valid":["high","low"]}}}]}),
        _ => json!({"data":[{"id":"model"}]}),
    };
    let mut steps = vec![step(models, catalog)];
    if provider == KimiAi {
        steps.push(step(
            "GET /coding/v1/usages",
            json!({"usages":{
                "limit_5h":{"used_ratio":0.47,"reset_time":"2030-01-01T00:00:00Z"}
            }}),
        ));
    } else if provider == KimiCom {
        steps.push(step(
            "GET /coding/v1/usages",
            json!({"usage":{"limit":80,"remaining":53}}),
        ));
    } else if provider == GoogleUltra {
        steps.push(step(
            "GET /v1alpha:getUsagePerUserQuota",
            json!({"remainingPercentage":46}),
        ));
    } else if provider == Antigravity {
        steps.push(step(
            models,
            json!({"models":{"model":{"quotaInfo":{"remainingFraction":0.46}}}}),
        ));
        steps.push(step(
            "POST /v1internal:retrieveUserQuotaSummary",
            json!({"groups":[]}),
        ));
    }
    let mut reply = model_reply::success(wire, "model");
    if provider == Antigravity {
        reply = json!({"response":reply});
    }
    let mut generation = step(send, reply);
    if provider == GrokBuild {
        generation.0 = "cli-chat-proxy.grok.com".into();
    }
    steps.push(generation);
    steps
}
