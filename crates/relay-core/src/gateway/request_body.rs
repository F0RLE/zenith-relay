use super::buffers::{BufferError, Charge};
use super::errors::api_error;
use crate::error_codes;
use crate::strict_json::{self, ParseError};
use axum::body::Body;
use axum::http::{
    HeaderMap, Response, StatusCode,
    header::{CONTENT_ENCODING, CONTENT_LENGTH},
};
use futures_util::StreamExt;
use serde_json::{Map, Value};
use std::{
    io::Read,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout_at};

mod limits;
use limits::{DESKTOP_JSON, Limits};

pub(super) type JsonInput = (Map<String, Value>, Charge);

const MAX_INLINE_JSON_BYTES: usize = 64 * 1024;
const REQUEST_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const DUPLICATE_JSON_FIELDS: &str = "JSON object fields must be unique";
// Admit large bodies before buffering them, then retain the same permit through
// decoding/parsing, including when the caller disconnects during blocking work.
static JSON_READ_JOBS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    Arc::new(Semaphore::new(
        std::thread::available_parallelism().map_or(1, usize::from),
    ))
});

struct BufferedRequest {
    bytes: Vec<u8>,
    charge: Charge,
    permit: Option<OwnedSemaphorePermit>,
}

#[cfg(test)]
async fn buffer_request(
    body: Body,
    admit_before_read: bool,
    jobs: &Arc<Semaphore>,
) -> Result<BufferedRequest, Box<Response<Body>>> {
    buffer_with_limit(
        body,
        admit_before_read,
        jobs,
        &DESKTOP_JSON,
        DESKTOP_JSON.wire,
    )
    .await
}

async fn buffer_with_limit(
    body: Body,
    admit_before_read: bool,
    jobs: &Arc<Semaphore>,
    limits: &Limits,
    limit: usize,
) -> Result<BufferedRequest, Box<Response<Body>>> {
    let acquire = || async {
        Arc::clone(jobs)
            .acquire_owned()
            .await
            .map_err(|_| BufferError::Unavailable.rejection())
    };
    let mut permit = if admit_before_read {
        Some(acquire().await?)
    } else {
        None
    };
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    let mut charge = limits.pool.charge();
    let mut read_deadline = Instant::now() + REQUEST_BODY_IDLE_TIMEOUT;
    while let Some(chunk) = timeout_at(read_deadline, stream.next())
        .await
        .map_err(|_| Box::new(body_read_timeout()))?
    {
        let chunk = chunk.map_err(|_| Box::new(unread_body()))?;
        if chunk.is_empty() {
            // Empty frames are not upload progress. Check explicitly because
            // timeout_at accepts an immediately ready future after its deadline.
            if Instant::now() >= read_deadline {
                return Err(Box::new(body_read_timeout()));
            }
            tokio::task::yield_now().await;
            continue;
        }
        let next = bytes.len().saturating_add(chunk.len());
        if next > limit {
            return Err(BufferError::TooLarge.rejection());
        }
        if permit.is_none() && next > MAX_INLINE_JSON_BYTES {
            // Unknown/chunked lengths use a small prefix. Do not continue
            // polling or copying the large body while its worker is occupied.
            let mut crossing = limits.pool.charge();
            crossing
                .resize(chunk.len())
                .map_err(BufferError::rejection)?;
            permit = Some(acquire().await?);
        }
        charge
            .append(&mut bytes, &chunk, limit)
            .map_err(BufferError::rejection)?;
        // Waiting for our own admission is not client idleness. Start a fresh
        // read deadline after admission and actual bytes, never for parsing.
        read_deadline = Instant::now() + REQUEST_BODY_IDLE_TIMEOUT;
    }
    Ok(BufferedRequest {
        bytes,
        charge,
        permit,
    })
}

/// Upper-biased envelope accounting without serializing another copy. Include
/// parsed container allocations, repair/bridge copies and fixed request state;
/// compressed length alone would severely undercharge arrays and uploads.
pub(super) fn retained_request_bytes(request_json: &Value) -> usize {
    request_working_set_bytes(retained_value_bytes(request_json))
}

/// Share one bounded size walk between queue accounting and scheduling. The
/// output limit is an upper-bound hint, never token or settlement evidence.
pub(super) fn account_for_work(
    budget: &mut crate::scheduler::rotation::SharedRequestBudget,
    body: &Value,
) {
    let input = retained_value_bytes(body);
    budget.retain_input_bytes(request_working_set_bytes(input));
    let output = ["max_output_tokens", "max_completion_tokens", "max_tokens"]
        .iter()
        .find_map(|field| body.get(*field).and_then(Value::as_u64))
        .or_else(|| {
            body.get("generationConfig")?
                .get("maxOutputTokens")?
                .as_u64()
        })
        .unwrap_or_default();
    budget.work = crate::scheduler::rotation::WorkEstimate::new(
        input,
        u32::try_from(output).unwrap_or(u32::MAX),
    );
}

/// Reserve for retained input, temporary copies, and fixed request state.
pub(super) fn request_working_set_bytes(input_bytes: usize) -> usize {
    input_bytes.saturating_mul(3).saturating_add(16 * 1024)
}

pub(super) fn retained_object_bytes(request_fields: &Map<String, Value>) -> usize {
    request_fields
        .iter()
        .fold(0usize, |bytes, (key, field_value)| {
            bytes
                .saturating_add(128)
                .saturating_add(key.capacity())
                .saturating_add(retained_value_bytes(field_value))
        })
}

fn retained_value_bytes(json_value: &Value) -> usize {
    let allocation = match json_value {
        Value::String(text) => text.capacity(),
        // Arbitrary-precision numbers retain their decimal text as well.
        Value::Number(number) => number.as_str().len(),
        Value::Array(items) => items.iter().fold(
            items
                .capacity()
                .saturating_mul(std::mem::size_of::<Value>()),
            |bytes, item| bytes.saturating_add(retained_value_bytes(item)),
        ),
        Value::Object(object_fields) => retained_object_bytes(object_fields),
        _ => 0,
    };
    allocation.saturating_add(std::mem::size_of::<Value>())
}

#[derive(Debug, PartialEq)]
enum ReadError {
    InvalidEncoding,
    Json(ParseError),
    Buffer(BufferError),
}

impl From<BufferError> for ReadError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

pub(super) async fn read_json_object(
    headers: &HeaderMap,
    request_body: Body,
) -> Result<JsonInput, Box<Response<Body>>> {
    read_with_limits(
        headers,
        request_body,
        false,
        DESKTOP_JSON.clone(),
        &JSON_READ_JOBS,
    )
    .await
}

pub(super) async fn read_responses_json_object(
    headers: &HeaderMap,
    request_body: Body,
) -> Result<JsonInput, Box<Response<Body>>> {
    read_with_limits(
        headers,
        request_body,
        true,
        DESKTOP_JSON.clone(),
        &JSON_READ_JOBS,
    )
    .await
}

async fn read_with_limits(
    headers: &HeaderMap,
    request_body: Body,
    codex_page_context: bool,
    limits: Arc<Limits>,
    jobs: &Arc<Semaphore>,
) -> Result<JsonInput, Box<Response<Body>>> {
    let encodings = headers.get_all(CONTENT_ENCODING).iter().collect::<Vec<_>>();
    let encoding = match encodings.as_slice() {
        [] => "identity".to_string(),
        [encoding_header] => encoding_header
            .to_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase(),
        _ => String::new(),
    };
    if !matches!(encoding.as_str(), "identity" | "gzip" | "zstd") {
        return Err(Box::new(api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Encoding must be identity, gzip or zstd; stacked encodings are not supported",
            error_codes::REQUEST_ENCODING_UNSUPPORTED,
        )));
    }
    let compressed = encoding != "identity";
    let limit = if compressed {
        limits.wire
    } else {
        limits.wire.min(limits.expanded)
    };
    let declared = headers
        .get(CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok())
        .and_then(|length| length.parse::<u64>().ok());
    if declared.is_some_and(|length| length > limit as u64) {
        return Err(BufferError::TooLarge.rejection());
    }
    let known_large = declared.is_some_and(|length| length > MAX_INLINE_JSON_BYTES as u64);
    let buffered = buffer_with_limit(
        request_body,
        compressed || known_large,
        jobs,
        &limits,
        limit,
    )
    .await?;
    let parsed = if !compressed && buffered.bytes.len() <= MAX_INLINE_JSON_BYTES {
        limits.parse(buffered, &encoding, codex_page_context)
    } else {
        tokio::task::spawn_blocking(move || limits.parse(buffered, &encoding, codex_page_context))
            .await
            .map_err(|_| BufferError::Unavailable.rejection())?
    };
    parsed.map_err(|error| match error {
        ReadError::InvalidEncoding => Box::new(invalid_encoding()),
        ReadError::Json(error) => Box::new(invalid_json_body(error)),
        ReadError::Buffer(error) => error.rejection(),
    })
}

pub(super) fn parse_json_object(request_bytes: &[u8]) -> Result<Map<String, Value>, ParseError> {
    match strict_json::parse_slice(request_bytes)? {
        Value::Object(fields) => Ok(fields),
        _ => Err(ParseError::Invalid),
    }
}

pub(super) fn invalid_json_body(error: ParseError) -> Response<Body> {
    api_error(
        StatusCode::BAD_REQUEST,
        match error {
            ParseError::DuplicateField => DUPLICATE_JSON_FIELDS,
            ParseError::Invalid => "request body must be a JSON object",
        },
        error_codes::INVALID_REQUEST,
    )
}

fn unread_body() -> Response<Body> {
    api_error(
        StatusCode::BAD_REQUEST,
        "request body could not be read",
        error_codes::INVALID_REQUEST,
    )
}

fn body_read_timeout() -> Response<Body> {
    api_error(
        StatusCode::REQUEST_TIMEOUT,
        "request body upload timed out waiting for data",
        error_codes::REQUEST_TIMEOUT,
    )
}

fn invalid_encoding() -> Response<Body> {
    api_error(
        StatusCode::BAD_REQUEST,
        "compressed request body is corrupt, incomplete or exceeds the decoder window limit",
        error_codes::REQUEST_ENCODING_INVALID,
    )
}

#[cfg(test)]
mod tests;
