use super::auth::{client_api_forbidden, invalid_host, unauthorized, valid_local_host};
use super::request_body::{request_working_set_bytes, retained_object_bytes};
use crate::protocol::ClientWireApi;
use crate::{GatewayRuntime, WireApi};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderValue, Request, Response};
use serde_json::{Map, Value};
use std::sync::Arc;

mod account;
mod basis_points;
mod diagnostics;
mod execute;
mod multipart;
mod native;
mod prepare;
#[cfg(test)]
mod tests;

const IMAGE_PROTOCOLS: &[WireApi] = &[WireApi::Responses, WireApi::ChatCompletions];
// Bounds apply to decoded bodies, not a potentially compressed Content-Length.
use crate::protocol::images::MAX_IMAGE_BODY_BYTES;
const MAX_IMAGE_EVENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Eq, PartialEq)]
enum ImageEndpoint {
    Generations,
    Edits,
}

impl ImageEndpoint {
    fn stream_prefix(self) -> &'static str {
        match self {
            Self::Generations => "image_generation",
            Self::Edits => "image_edit",
        }
    }
}

struct PreparedImageRequest {
    requested_model: String,
    resolved_model: String,
    fields: Map<String, Value>,
    input_images: Vec<String>,
    mask_image: Option<String>,
    raw_body: Bytes,
    content_type: HeaderValue,
    stream: bool,
    response_format: String,
    client_context_id: Option<String>,
}

impl PreparedImageRequest {
    fn retained_request_bytes(&self) -> usize {
        let base = self
            .raw_body
            .len()
            .saturating_add(retained_object_bytes(&self.fields));
        let input_bytes = self
            .input_images
            .iter()
            .chain(self.mask_image.iter())
            .map(String::capacity)
            .fold(base, usize::saturating_add);
        request_working_set_bytes(input_bytes)
    }
}

type ParsedImageFields = (Map<String, Value>, Vec<String>, Option<String>);

pub(super) async fn generations(
    State(runtime): State<Arc<GatewayRuntime>>,
    request: Request<Body>,
) -> Response<Body> {
    execute(runtime, request, ImageEndpoint::Generations).await
}

pub(super) async fn edits(
    State(runtime): State<Arc<GatewayRuntime>>,
    request: Request<Body>,
) -> Response<Body> {
    execute(runtime, request, ImageEndpoint::Edits).await
}

async fn execute(
    runtime: Arc<GatewayRuntime>,
    request: Request<Body>,
    endpoint: ImageEndpoint,
) -> Response<Body> {
    let started = tokio::time::Instant::now();
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    if !valid_local_host(&headers) {
        return invalid_host();
    }
    let Some(key) = runtime.authenticate(headers.get(AUTHORIZATION)) else {
        return unauthorized();
    };
    if !runtime.allows_client_wire_api(&key, ClientWireApi::ChatCompletions) {
        return client_api_forbidden();
    }
    let body_started = runtime.diagnostics_enabled().then(std::time::Instant::now);
    let prepared = match prepare::prepare_request(&runtime, &key, &headers, body, endpoint).await {
        Ok(prepared) => prepared,
        Err(response) => return response,
    };
    let ingress = crate::runtime::RequestIngressTiming {
        body_read_and_parse_ms: body_started.map(|start| start.elapsed().as_millis() as u64),
        ..Default::default()
    };
    execute::execute_prepared(runtime, key, prepared, endpoint, started, ingress).await
}
