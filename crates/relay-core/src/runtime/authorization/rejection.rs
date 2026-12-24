use crate::protocol::images::{ImageEnvelope, MAX_IMAGE_BODY_BYTES};
use crate::providers::chatgpt::is_agent_identity_task_invalid_response;
use crate::scheduler::rotation::{ExecutionObservation, SharedRequestBudget};
use axum::body::Bytes;
use reqwest::ResponseBuilderExt;

const MAX_TEXT_REFUSAL_BYTES: usize = 64 * 1024;

#[derive(Clone)]
struct UnprovenAuthorizationRejection;

pub(crate) fn has_unproven_authorization_rejection(response: &reqwest::Response) -> bool {
    response
        .extensions()
        .get::<UnprovenAuthorizationRejection>()
        .is_some()
}

#[derive(Clone, Copy)]
pub(super) enum Format {
    Text,
    Image,
}

pub(super) struct Proof {
    pub(super) pre_execution: bool,
    pub(super) invalid_agent_task: bool,
}

/// Read one bounded refusal, retaining received usage and HTTP metadata.
pub(super) async fn inspect(
    mut response: reqwest::Response,
    budget: &SharedRequestBudget,
    format: Format,
    agent_task: bool,
) -> (reqwest::Response, Proof) {
    let status = response.status();
    let version = response.version();
    let url = response.url().clone();
    let mut headers = response.headers().clone();
    let extensions = std::mem::take(response.extensions_mut());
    let limit = match format {
        Format::Text => MAX_TEXT_REFUSAL_BYTES,
        Format::Image => MAX_IMAGE_BODY_BYTES,
    };
    let collected =
        crate::transport::collect_with_progress_limit(response, None, limit, |_| false).await;
    let complete = collected.is_ok();
    let bytes = Bytes::from(collected.unwrap_or_else(|partial| partial.bytes));
    let pre_execution = complete
        && match format {
            Format::Text => crate::gateway::proves_text_authorization_rejection(&bytes),
            Format::Image => {
                serde_json::from_slice::<ImageEnvelope<'_>>(&bytes).is_ok_and(|envelope| {
                    envelope.error.is_some() && !envelope.has_generation_evidence()
                })
            }
        };
    let invalid_agent_task = pre_execution
        && agent_task
        && is_agent_identity_task_invalid_response(status.as_u16(), &bytes);
    if !pre_execution {
        budget.with_budget(|request| request.observe_execution(ExecutionObservation::unknown()));
    }
    let body = if complete {
        reqwest::Body::from(bytes)
    } else {
        headers.remove(reqwest::header::CONTENT_LENGTH);
        // Preserve the failed framing as well as the prefix for usage capture.
        reqwest::Body::wrap_stream(futures_util::stream::iter([
            Ok(bytes),
            Err(std::io::Error::other(
                "authorization response body incomplete",
            )),
        ]))
    };
    let mut restored = axum::http::Response::builder()
        .status(status)
        .version(version)
        .url(url)
        .body(body)
        .expect("existing response status and version are valid");
    *restored.headers_mut() = headers;
    restored.extensions_mut().extend(extensions);
    if !pre_execution {
        restored
            .extensions_mut()
            .insert(UnprovenAuthorizationRejection);
    }
    (
        reqwest::Response::from(restored),
        Proof {
            pre_execution,
            invalid_agent_task,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct SyntheticObservation;

    #[tokio::test]
    async fn inspection_preserves_response_metadata_and_closes_unsafe_replay() {
        for (body, expected) in [
            (r#"{"error":{"code":"token_expired"}}"#, true),
            (
                r#"{"error":{"code":"token_expired"},"data":[{"b64_json":"YQ=="}]}"#,
                false,
            ),
            (
                r#"{"error":{"code":"token_expired"},"svg_usage":{"output_tokens":1}}"#,
                false,
            ),
            (
                r#"{"error":{"code":"token_expired"},"usage":{"output_tokens_details":{"reasoning_tokens":1}}}"#,
                false,
            ),
            (r#"{"error":{"code":"token_expired"},"data":42}"#, false),
            ("{}", false),
            ("invalid JSON", false),
        ] {
            let url = reqwest::Url::parse("https://example.invalid/v1/images/generations").unwrap();
            let response = axum::http::Response::builder()
                .status(reqwest::StatusCode::UNAUTHORIZED)
                .version(reqwest::Version::HTTP_2)
                .header("x-synthetic", "preserved")
                .url(url.clone())
                .extension(SyntheticObservation)
                .body(reqwest::Body::from(body))
                .unwrap();
            let budget = SharedRequestBudget::for_incoming_request(3);
            let (response, proof) = inspect(
                reqwest::Response::from(response),
                &budget,
                Format::Image,
                false,
            )
            .await;
            assert_eq!(proof.pre_execution, expected, "{body}");
            assert_eq!(budget.can_dispatch(), expected, "{body}");
            assert_eq!(response.url(), &url);
            assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
            assert_eq!(response.version(), reqwest::Version::HTTP_2);
            assert_eq!(response.headers()["x-synthetic"], "preserved");
            assert_eq!(
                response.extensions().get::<SyntheticObservation>(),
                Some(&SyntheticObservation)
            );
            assert_eq!(response.text().await.unwrap(), body);
        }
    }

    #[tokio::test]
    async fn interrupted_image_refusal_keeps_partial_bytes_but_never_replays() {
        use futures_util::StreamExt;

        let body = r#"{"error":{"code":"token_expired"}}"#;
        let stream = futures_util::stream::iter([
            Ok(bytes::Bytes::from_static(body.as_bytes())),
            Err(std::io::Error::other("synthetic interruption")),
        ]);
        let response = axum::http::Response::builder()
            .status(reqwest::StatusCode::UNAUTHORIZED)
            .header(reqwest::header::CONTENT_LENGTH, 1_000)
            .body(reqwest::Body::wrap_stream(stream))
            .unwrap();
        let budget = SharedRequestBudget::for_incoming_request(3);
        let (response, proof) = inspect(
            reqwest::Response::from(response),
            &budget,
            Format::Image,
            false,
        )
        .await;
        assert!(!proof.pre_execution);
        assert!(!budget.can_dispatch());
        assert!(
            !response
                .headers()
                .contains_key(reqwest::header::CONTENT_LENGTH)
        );
        let mut stream = response.bytes_stream();
        assert_eq!(stream.next().await.unwrap().unwrap(), body);
        assert!(stream.next().await.unwrap().is_err());
    }
}
