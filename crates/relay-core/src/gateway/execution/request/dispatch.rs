use super::super::super::request::GROK_CACHE_HEADER;
use super::super::basis_points::discovery::execution::DiscoveryRun;
use super::super::basis_points::discovery::native::{CatalogRequest, PreparedDiscovery};
use super::super::basis_points::dispatch::{
    InitialDispatchContext, PreparedDispatch, prepare_initial_dispatch,
};
use super::super::basis_points::structured_output::requires_buffering;
use super::super::dispatch::{TextDispatch, TextPreparation};
use super::super::rejection::adapter_error_response_for_origin;
use super::super::state::RetryState;
use super::prelude::*;
use crate::runtime::{AuthorizedRequestError, ExecutorRoute};
use crate::usage::{RequestPreparationDiagnostics, ToolUseDiagnostics};
use std::borrow::Cow;

pub(super) enum RequestDispatch {
    Continue,
    Break,
    Respond(Response<Body>),
    Ready(Box<DispatchedRequestAttempt>),
}

pub(super) struct DispatchedRequestAttempt {
    pub(super) discovery: Option<DiscoveryRun>,
    pub(super) route: ExecutorRoute,
    pub(super) upstream: reqwest::Response,
    pub(super) status: StatusCode,
    pub(super) response_headers: HeaderMap,
    pub(super) started: Instant,
}

pub(super) struct RequestDispatchInput<'a> {
    pub(super) preparation_started: Option<Instant>,
    pub(super) preparation: RequestPreparationDiagnostics,
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) lease: &'a CandidateLease,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) route: ExecutorRoute,
    pub(super) client_wire_api: WireApi,
    pub(super) stream: bool,
    pub(super) account_route: bool,
    pub(super) basis_points_route: bool,
    pub(super) route_responses_lite: Option<HeaderValue>,
    pub(super) adapter_request: &'a mut PreparedAdapterRequest,
    pub(super) request_body: Option<Vec<u8>>,
    pub(super) reasoning_effort: &'a ReasoningEffortDiagnostics,
    pub(super) tool_policy: &'a RequestToolPolicy,
    pub(super) tool_use: &'a mut ToolUseDiagnostics,
    pub(super) basis_points_request: Option<&'a super::super::basis_points::PreparedClientRequest>,
    pub(super) siwc_catalog_request: Option<CatalogRequest>,
    pub(super) request_id: &'a str,
    pub(super) requested_model: &'a str,
    pub(super) forwarded_headers: &'a HeaderMap,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) retry: &'a mut RetryState,
}

/// Send one prepared attempt. A transport failure stays retryable until the
/// provider may already have accepted the request.
pub(super) async fn dispatch_request_attempt(
    request_dispatch_input: RequestDispatchInput<'_>,
) -> RequestDispatch {
    let RequestDispatchInput {
        preparation_started,
        mut preparation,
        runtime,
        key,
        lease,
        budget,
        mut route,
        client_wire_api,
        stream,
        account_route,
        basis_points_route,
        route_responses_lite,
        adapter_request,
        request_body,
        reasoning_effort,
        tool_policy,
        tool_use,
        basis_points_request,
        siwc_catalog_request,
        request_id,
        requested_model,
        forwarded_headers,
        selected_error_origin,
        retry,
    } = request_dispatch_input;
    if crate::transport::permits_image_generation(adapter_request.upstream_body()) {
        budget.mark_image_generation();
    }
    let mut body_preparation = TextPreparation::new(preparation_started, &mut preparation);
    let mut siwc_catalog_stream = false;
    let (request_body, discovery_body, discovery_session, attachment_owner) =
        if let Some(original) = basis_points_request {
            match prepare_initial_dispatch(
                (original, original.catalog_snapshot()),
                // Response conversion retains its codec/continuation state, not
                // a second copy of the already prepared upstream request body.
                std::mem::take(adapter_request.upstream_body_mut()),
                InitialDispatchContext {
                    runtime,
                    route: &route,
                    budget,
                    local_key_id: &key.id,
                    tool_use,
                },
                &mut body_preparation,
            )
            .await
            {
                Ok(PreparedDispatch {
                    body,
                    encoded,
                    session,
                    attachment_owner,
                }) => {
                    runtime.observe_basis_points_dispatch(&route, &body);
                    (encoded, Some(body), session, attachment_owner)
                }
                Err(error) => {
                    return error
                        .respond_or_retry(retry, selected_error_origin, request_id)
                        .map_or(RequestDispatch::Continue, RequestDispatch::Respond);
                }
            }
        } else if let Some(original) = siwc_catalog_request {
            let (
                client_stream,
                PreparedDiscovery {
                    mut body,
                    session,
                    relay_prefix_items,
                },
            ) = match original.prepare_dispatch(adapter_request.upstream_body(), budget, tool_use) {
                Ok(prepared) => prepared,
                Err(error) => {
                    return RequestDispatch::Respond(adapter_error_response_for_origin(
                        error,
                        selected_error_origin,
                        Some(request_id),
                    ));
                }
            };
            siwc_catalog_stream = client_stream;
            route.cache_context_relay_prefix = 0..relay_prefix_items;
            body_preparation.finish_catalog();
            let cache_context_started = body_preparation.start_phase();
            tool_policy.observe_cache_context(runtime, &mut route, &mut body);
            body_preparation.diagnostics.cache_context_ms =
                cache_context_started.map(|start| start.elapsed().as_millis() as u64);
            let encoded = body_preparation.encode_body(&body, |body| {
                tool_use.capture_forwarded_catalog(body);
            });
            (encoded, Some(body), session, None)
        } else {
            (
                request_body.expect("non-BPS requests are serialized during preparation"),
                None,
                None,
                None,
            )
        };
    let upstream_stream = stream || (account_route && !basis_points_route);
    let started = Instant::now();
    if let Some(preparation_started) = preparation_started {
        route.observe_request_preparation(
            started.duration_since(preparation_started).as_millis() as u64,
            preparation,
        );
    }
    let request_client = runtime.request_client(&route.candidate_id);
    let mut upstream_url = route.upstream_url.clone();
    if let Some(thread) = &route.message_thread {
        if let Some(reference) = thread.previous()
            && let Err(error) = runtime.recheck_message_thread(&route, reference, now_ms())
        {
            return RequestDispatch::Respond(adapter_error_response_for_origin(
                error,
                selected_error_origin,
                Some(request_id),
            ));
        }
        upstream_url.query_pairs_mut().append_pair("beta", "true");
    }
    let mut upstream_headers = upstream_headers_for_route(
        account_route,
        basis_points_route,
        adapter_request.requires_bridge_headers(),
        route.adapter.upstream_protocol(client_wire_api),
        forwarded_headers,
    );
    for (name, header_value) in &route.upstream_headers {
        if name == "anthropic-version" && upstream_headers.contains_key(name) {
            // A native caller's version takes precedence over the source default.
            continue;
        }
        upstream_headers.insert(name.clone(), header_value.clone());
    }
    if crate::providers::claude::is_messages_endpoint(&route.upstream_url) {
        crate::providers::claude::Generation::from_body(adapter_request.upstream_body())
            .apply(&mut upstream_headers);
    }
    apply_provider_cache_header(
        &mut upstream_headers,
        forwarded_headers,
        &upstream_url,
        client_wire_api,
        account_route,
    );
    let turn_scope = (account_route
        && !basis_points_route
        && client_wire_api == WireApi::Responses
        && route.adapter.is_passthrough())
    .then(|| {
        request_scope(
            &key.id,
            forwarded_headers,
            route.account_id.as_deref(),
            &route.source_model,
            route.upstream_url.as_str(),
        )
    })
    .flatten();
    if turn_scope.is_none() {
        upstream_headers.remove(CODEX_TURN_STATE_HEADER);
    }
    if account_route && !basis_points_route {
        apply_codex_routing_hint(
            &mut upstream_headers,
            &route.source_model,
            route.service_tier,
        );
    }
    let mut upstream_request = request_client
        .post(upstream_url)
        .header(CONTENT_TYPE, "application/json")
        .headers(upstream_headers);
    if upstream_stream {
        upstream_request = upstream_request.header(ACCEPT, "text/event-stream");
    } else if basis_points_route {
        // Basis Points mirrors the native client contract and expects an
        // explicit JSON response preference for buffered requests.
        upstream_request = upstream_request.header(ACCEPT, "application/json");
    }
    if account_route
        && !basis_points_route
        && let Some(responses_lite_header) = route_responses_lite.as_ref()
    {
        upstream_request =
            upstream_request.header(CODEX_RESPONSES_LITE_HEADER, responses_lite_header);
    }
    let dispatch = TextDispatch {
        runtime,
        lease,
        budget,
        client_headers: forwarded_headers,
        request_id,
        key,
        requested_model,
        reasoning_effort,
        selected_error_origin,
        started,
    };
    let upstream = dispatch
        .send(
            &route,
            upstream_request.body(request_body),
            tool_use,
            turn_scope.as_ref(),
            attachment_owner.as_ref(),
            discovery_session.as_ref().and_then(|s| s.siwc_catalog()),
        )
        .await;
    // Includes internal auth replay; repair and recovery cannot refund a
    // real upstream dispatch just by changing their visible attempt count.
    retry.attempt = u16::from(budget.dispatches());
    route.observe_authorized_dispatch(&upstream, started);
    let mut discovery = None;
    let upstream = match upstream {
        Ok(mut upstream) => {
            if stream || account_route {
                upstream.response = crate::gateway::response::normalize_event_stream(
                    upstream.response,
                    started,
                    route.attempt.transport_mut(),
                    if basis_points_route {
                        crate::transport::basis_points_progress_timeout()
                    } else {
                        None
                    },
                )
                .await;
            }
            if let Some(body) = discovery_body {
                let allow_streaming = stream
                    && basis_points_request.map_or(siwc_catalog_stream, |request| {
                        request["stream"] == true && !requires_buffering(request)
                    });
                match super::super::basis_points::discovery::resolve(
                    upstream,
                    Cow::Owned(body),
                    dispatch.discovery_execution(
                        discovery_session,
                        allow_streaming,
                        &mut route,
                        tool_use,
                    ),
                )
                .await
                {
                    Ok(response) => {
                        retry.attempt = u16::from(budget.dispatches());
                        discovery = response.streaming;
                        response.response
                    }
                    Err(response) => return RequestDispatch::Respond(response),
                }
            } else {
                upstream.response
            }
        }
        Err(error) => {
            if matches!(error, AuthorizedRequestError::DispatchBudgetExhausted)
                && retry.last_failure.is_some()
            {
                // Preparation may outlive the retry deadline. Nothing was sent
                // on this lease: finalize the earlier provider rejection rather
                // than inventing another attempt or replacing its 429 with 503.
                return RequestDispatch::Break;
            }
            let attempt = retry.attempt;
            return dispatch
                .respond_or_retry(
                    &route,
                    error,
                    attachment_owner.is_some(),
                    retry,
                    |failure| dispatch.failure_usage(&route, attempt, tool_use, failure),
                )
                .map_or(RequestDispatch::Continue, RequestDispatch::Respond);
        }
    };
    let upstream_status = upstream.status();
    let response_headers = upstream.headers().clone();
    RequestDispatch::Ready(Box::new(DispatchedRequestAttempt {
        discovery,
        route,
        upstream,
        status: upstream_status,
        response_headers,
        started,
    }))
}

fn apply_provider_cache_header(
    outgoing: &mut HeaderMap,
    forwarded: &HeaderMap,
    endpoint: &url::Url,
    client: WireApi,
    account_route: bool,
) {
    use crate::sources::TextCacheContract;

    outgoing.remove(GROK_CACHE_HEADER);
    if !account_route
        && matches!(client, WireApi::Responses | WireApi::ChatCompletions)
        && TextCacheContract::for_endpoint(endpoint) == Some(TextCacheContract::Xai)
        && let Some(value) = forwarded.get(GROK_CACHE_HEADER)
    {
        outgoing.insert(GROK_CACHE_HEADER, value.clone());
    }
}

/// Forward client metadata only within the selected protocol. Source
/// credentials are added by the selected route; Codex/OpenAI headers must not
/// be copied to an unrelated Messages or Gemini provider.
/// Account routes retain their existing forwarded-header behavior.
fn upstream_headers_for_route(
    is_account_route: bool,
    is_basis_points_route: bool,
    needs_bridge_headers: bool,
    provider_protocol: crate::UpstreamProtocol,
    client_headers: &HeaderMap,
) -> HeaderMap {
    if is_basis_points_route {
        return HeaderMap::new();
    }

    if needs_bridge_headers {
        // A translated request is already a complete upstream contract. Keep
        // only metadata that belongs to that contract; never copy incoming
        // credentials or OpenAI/Codex-only headers to another provider.
        return match provider_protocol {
            crate::UpstreamProtocol::Messages => forwarded_bridge_messages_headers(client_headers),
            crate::UpstreamProtocol::GeminiGenerateContent
            | crate::UpstreamProtocol::GeminiInteractions => {
                forwarded_bridge_gemini_headers(client_headers)
            }
            crate::UpstreamProtocol::Responses | crate::UpstreamProtocol::ChatCompletions => {
                HeaderMap::new()
            }
        };
    }

    if is_account_route {
        client_headers.clone()
    } else {
        // Filter again at the source boundary. Native Responses and Messages
        // keep their own client metadata without forwarding credentials or
        // synthesizing a session for an API source.
        match provider_protocol {
            crate::UpstreamProtocol::Messages => forwarded_messages_headers(client_headers),
            crate::UpstreamProtocol::Responses => forwarded_responses_headers(client_headers),
            crate::UpstreamProtocol::ChatCompletions
            | crate::UpstreamProtocol::GeminiGenerateContent
            | crate::UpstreamProtocol::GeminiInteractions => HeaderMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GROK_CACHE_HEADER, WireApi, apply_provider_cache_header, upstream_headers_for_route,
    };
    use crate::UpstreamProtocol;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn grok_cache_hint_is_sent_only_to_the_selected_xai_text_endpoint() {
        let mut incoming = HeaderMap::new();
        incoming.insert(GROK_CACHE_HEADER, HeaderValue::from_static("conversation"));
        for (url, wire, account, expected) in [
            (
                "https://api.x.ai/v1/responses",
                WireApi::Responses,
                false,
                true,
            ),
            (
                "https://us.api.x.ai/v1/chat/completions",
                WireApi::ChatCompletions,
                false,
                true,
            ),
            (
                "https://api.x.ai/v1/responses",
                WireApi::Responses,
                true,
                false,
            ),
            (
                "https://api.x.ai/v1/responses",
                WireApi::Gemini,
                false,
                false,
            ),
            (
                "https://api.openai.com/v1/responses",
                WireApi::Responses,
                false,
                false,
            ),
            (
                "https://api.x.ai.example.test/v1/responses",
                WireApi::Responses,
                false,
                false,
            ),
        ] {
            let mut outgoing = incoming.clone();
            apply_provider_cache_header(
                &mut outgoing,
                &incoming,
                &url::Url::parse(url).unwrap(),
                wire,
                account,
            );
            assert_eq!(outgoing.contains_key(GROK_CACHE_HEADER), expected);
        }
    }

    const CLAUDE_CODE_SESSION_HEADER: &str = "x-claude-code-session-id";

    fn codex_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_static("Codex Desktop/1.0"));
        headers.insert(
            "x-codex-session-id",
            HeaderValue::from_static("codex-session"),
        );
        headers.insert(
            CLAUDE_CODE_SESSION_HEADER,
            HeaderValue::from_static("codex-session"),
        );
        headers.insert("openai-beta", HeaderValue::from_static("responses=v1"));
        headers
    }

    #[test]
    fn native_protocol_header_values_survive_outgoing_request_preparation() {
        for (protocol, name) in [
            (UpstreamProtocol::Responses, "openai-beta"),
            (UpstreamProtocol::Messages, "anthropic-beta"),
        ] {
            let mut client = HeaderMap::new();
            client.append(name, HeaderValue::from_static("feature-a"));
            client.append(name, HeaderValue::from_static("feature-b"));
            client.insert(
                "authorization",
                HeaderValue::from_static("Bearer synthetic-local-key"),
            );
            let filtered = upstream_headers_for_route(false, false, false, protocol, &client);
            let outgoing = reqwest::Client::new()
                .post("http://127.0.0.1/v1/synthetic")
                .headers(filtered)
                .build()
                .unwrap();
            assert_eq!(
                outgoing.headers().get_all(name).iter().collect::<Vec<_>>(),
                client.get_all(name).iter().collect::<Vec<_>>()
            );
            assert!(!outgoing.headers().contains_key("authorization"));
        }
    }

    #[test]
    fn source_bridge_keeps_only_upstream_metadata() {
        let messages = upstream_headers_for_route(
            false,
            false,
            true,
            UpstreamProtocol::Messages,
            &codex_headers(),
        );
        assert_eq!(
            messages.get(CLAUDE_CODE_SESSION_HEADER),
            Some(&HeaderValue::from_static("codex-session"))
        );
        assert_eq!(
            messages.get("user-agent"),
            Some(&HeaderValue::from_static("Codex Desktop/1.0"))
        );
        assert!(!messages.contains_key("openai-beta"));
        assert!(!messages.contains_key("x-codex-session-id"));

        let gemini = upstream_headers_for_route(
            false,
            false,
            true,
            UpstreamProtocol::GeminiGenerateContent,
            &codex_headers(),
        );
        assert_eq!(
            gemini.get("user-agent"),
            Some(&HeaderValue::from_static("Codex Desktop/1.0"))
        );
        assert!(!gemini.contains_key(CLAUDE_CODE_SESSION_HEADER));
        assert!(!gemini.contains_key("openai-beta"));
    }

    #[test]
    fn account_headers_keep_existing_bridge_policy() {
        let forwarded = upstream_headers_for_route(
            true,
            false,
            true,
            UpstreamProtocol::Messages,
            &codex_headers(),
        );
        assert_eq!(
            forwarded.get(CLAUDE_CODE_SESSION_HEADER),
            Some(&HeaderValue::from_static("codex-session"))
        );
        assert!(!forwarded.contains_key("openai-beta"));
        assert!(!forwarded.contains_key("x-codex-session-id"));
    }

    #[test]
    fn native_messages_source_keeps_filtered_messages_metadata() {
        let forwarded = upstream_headers_for_route(
            false,
            false,
            false,
            UpstreamProtocol::Messages,
            &codex_headers(),
        );
        assert_eq!(
            forwarded.get(CLAUDE_CODE_SESSION_HEADER),
            Some(&HeaderValue::from_static("codex-session"))
        );
        assert!(!forwarded.contains_key("openai-beta"));
        assert!(!forwarded.contains_key("x-codex-session-id"));
    }
}
