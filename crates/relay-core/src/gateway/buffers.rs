//! Desktop working-set admission. Charge before allocating, never park a
//! partially buffered request waiting for bytes held by another reader.
use super::errors::api_error;
use crate::error_codes;
use axum::body::{Body, Bytes};
use axum::http::{Response, StatusCode};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicUsize, Ordering},
};

pub(super) const MAX_BUFFERED_REPLY: usize = 128 * 1024 * 1024;
pub(super) const JSON_VALUE_ALLOWANCE: usize = 192;
const PROCESS_BYTES: usize = 512 * 1024 * 1024;
const SMALL_HEADROOM: usize = 1024 * 1024;

pub(super) static DESKTOP_BUFFERS: LazyLock<Arc<BufferPool>> =
    LazyLock::new(|| BufferPool::new(PROCESS_BYTES, SMALL_HEADROOM));

pub(super) fn undeliverable() -> Response<Body> {
    let mut response = api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "generation finished but the local response buffer is unavailable; do not retry",
        error_codes::GATEWAY_UNAVAILABLE,
    );
    super::response::attach_retry_advice(&mut response, Some(false));
    response
}

#[derive(Debug)]
pub(super) struct BufferPool {
    capacity: usize,
    headroom: usize,
    used: AtomicUsize,
}

impl BufferPool {
    pub(super) fn new(capacity: usize, headroom: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            headroom,
            used: AtomicUsize::new(0),
        })
    }

    pub(super) fn charge(self: &Arc<Self>) -> Charge {
        Charge {
            pool: self.clone(),
            held: 0,
            reply: ReplyEstimate::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BufferError {
    TooLarge,
    Busy,
    Unavailable,
}

impl BufferError {
    pub(super) fn rejection(self) -> Box<Response<Body>> {
        let mut response = match self {
            Self::TooLarge => api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body exceeds the local size or JSON complexity limit",
                error_codes::REQUEST_TOO_LARGE,
            ),
            Self::Busy => api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "local request buffers are busy; retry later",
                error_codes::ADMISSION_QUEUE_FULL,
            ),
            Self::Unavailable => api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "local request buffers are unavailable",
                error_codes::GATEWAY_UNAVAILABLE,
            ),
        };
        if self != Self::Busy {
            super::response::attach_retry_advice(&mut response, Some(false));
        }
        Box::new(response)
    }
}

/// Move, rather than clone, the charge with the owned buffer. The atomic
/// counter controls capacity only; it never publishes buffer contents.
#[derive(Debug)]
pub(super) struct Charge {
    pool: Arc<BufferPool>,
    held: usize,
    reply: ReplyEstimate,
}

/// Estimate container space before a buffered JSON reply or SSE event can
/// reach a parser. This counts structural separators, not protocol evidence.
/// Quoted text (including tool arguments) can span arbitrary network chunks.
#[derive(Debug, Default)]
struct ReplyEstimate {
    containers: usize,
    quoted: bool,
    escaped: bool,
}

impl ReplyEstimate {
    fn observe(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if self.escaped {
                self.escaped = false;
            } else if self.quoted {
                match byte {
                    b'\\' => self.escaped = true,
                    b'"' | b'\n' | b'\r' => self.quoted = false,
                    _ => {}
                }
            } else {
                match byte {
                    b'"' => self.quoted = true,
                    b'[' | b'{' | b',' => {
                        self.containers = self.containers.saturating_add(JSON_VALUE_ALLOWANCE);
                    }
                    _ => {}
                }
            }
        }
    }

    fn working_bytes(&self, len: usize) -> usize {
        // The network buffer itself is accounted for separately.
        self.containers.saturating_add(len.saturating_mul(2))
    }
}

impl Charge {
    pub(super) async fn collect(
        &mut self,
        response: reqwest::Response,
        timeout: Option<std::time::Duration>,
        limit: usize,
        stop: impl FnMut(&[u8]) -> bool,
    ) -> Result<Vec<u8>, crate::transport::BodyReadFailure> {
        let limit = limit.min(MAX_BUFFERED_REPLY);
        crate::transport::collect_with_sink(response, timeout, limit, stop, |bytes, chunk| {
            self.append_reply(bytes, chunk, limit).is_ok()
        })
        .await
    }

    pub(super) fn resize(&mut self, bytes: usize) -> Result<(), BufferError> {
        if bytes > self.held {
            let ceiling = if bytes > self.pool.headroom {
                self.pool.capacity.saturating_sub(self.pool.headroom)
            } else {
                self.pool.capacity
            };
            if bytes > ceiling {
                return Err(BufferError::TooLarge);
            }
            self.pool
                .used
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                    used.checked_add(bytes - self.held)
                        .filter(|total| *total <= ceiling)
                })
                .map_err(|_| BufferError::Busy)?;
        } else if bytes < self.held {
            self.pool
                .used
                .fetch_sub(self.held - bytes, Ordering::Relaxed);
        }
        self.held = bytes;
        Ok(())
    }

    /// Reserve geometric growth, not the claimed Content-Length. A decoder
    /// must also pay for the encoded input until it has finished reading it.
    pub(super) fn append(
        &mut self,
        bytes: &mut Vec<u8>,
        chunk: &[u8],
        limit: usize,
    ) -> Result<(), BufferError> {
        self.append_with_work(bytes, chunk, limit, 0)
    }

    pub(super) fn append_reply(
        &mut self,
        bytes: &mut Vec<u8>,
        chunk: &[u8],
        limit: usize,
    ) -> Result<(), BufferError> {
        self.reply.observe(chunk);
        let extra = self
            .reply
            .working_bytes(bytes.len().saturating_add(chunk.len()));
        self.append_with_work(bytes, chunk, limit, extra)
    }

    /// Discovery and routed compaction already own the network bytes. Hold
    /// the working allowance with the operation, not with a borrowed slice.
    pub(super) fn reserve_reply(
        &mut self,
        chunk: &[u8],
        received: usize,
        retained: usize,
    ) -> Result<(), BufferError> {
        self.reply.observe(chunk);
        self.resize(retained.saturating_add(self.reply.working_bytes(received)))
    }

    pub(super) fn replace_reply(&mut self, bytes: &Vec<u8>) -> Result<(), BufferError> {
        if bytes.len() > MAX_BUFFERED_REPLY {
            return Err(BufferError::TooLarge);
        }
        self.reply = ReplyEstimate::default();
        self.reserve_reply(bytes, bytes.len(), bytes.capacity())
    }

    fn append_with_work(
        &mut self,
        bytes: &mut Vec<u8>,
        chunk: &[u8],
        limit: usize,
        extra: usize,
    ) -> Result<(), BufferError> {
        let next = bytes
            .len()
            .checked_add(chunk.len())
            .filter(|len| *len <= limit)
            .ok_or(BufferError::TooLarge)?;
        if next > bytes.capacity() {
            let target = next.max(bytes.capacity().saturating_mul(2)).min(limit);
            self.resize(target.saturating_add(extra))?;
            bytes
                .try_reserve_exact(target - bytes.len())
                .map_err(|_| BufferError::Unavailable)?;
        }
        self.resize(bytes.capacity().saturating_add(extra))?;
        bytes.extend_from_slice(chunk);
        Ok(())
    }

    pub(super) fn into_body(self, bytes: Vec<u8>) -> Result<Body, BufferError> {
        self.into_bytes(bytes).map(Body::from)
    }

    pub(super) fn into_bytes(mut self, bytes: Vec<u8>) -> Result<Bytes, BufferError> {
        // A transformed reply can be smaller than the preparation allowance.
        // Keep its charge until the last downstream Bytes clone disappears.
        if bytes.len() > MAX_BUFFERED_REPLY {
            return Err(BufferError::TooLarge);
        }
        self.resize(bytes.capacity())?;
        Ok(Bytes::from_owner(ChargedBytes {
            bytes,
            _charge: self,
        }))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.pool.used.fetch_sub(self.held, Ordering::Relaxed);
    }
}

struct ChargedBytes {
    bytes: Vec<u8>,
    _charge: Charge,
}

impl AsRef<[u8]> for ChargedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_rejections_retain_the_wire_schema_and_retry_boundary() {
        use crate::WireApi;
        use crate::gateway::protocol_http::native_error_response;
        for (error, status, kind, google) in [
            (
                BufferError::TooLarge,
                413,
                "request_too_large",
                "INVALID_ARGUMENT",
            ),
            (
                BufferError::Busy,
                429,
                "rate_limit_error",
                "RESOURCE_EXHAUSTED",
            ),
            (BufferError::Unavailable, 503, "api_error", "UNAVAILABLE"),
        ] {
            for wire in WireApi::ALL_NATIVE {
                let response = native_error_response(wire, *error.rejection()).await;
                assert_eq!(response.status(), status);
                if error != BufferError::Busy {
                    assert_eq!(response.headers()["x-should-retry"], "false");
                }
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                match wire {
                    WireApi::Messages => assert_eq!(json["error"]["type"], kind),
                    WireApi::Gemini => assert_eq!(json["error"]["status"], google),
                    _ => assert!(json["error"]["code"].is_string()),
                }
            }
        }
    }

    #[tokio::test]
    async fn the_last_downstream_clone_returns_its_exact_byte_charge() {
        let pool = BufferPool::new(100, 10);
        let mut large = pool.charge();
        large.resize(90).unwrap();
        let mut other = pool.charge();
        assert_eq!(other.resize(11), Err(BufferError::Busy));
        other.resize(10).unwrap();
        assert_eq!(pool.used(), 100);
        assert_eq!(large.resize(91), Err(BufferError::TooLarge));
        assert_eq!(pool.used(), 100);
        let body = large.into_body(vec![0; 40]).unwrap();
        let bytes = axum::body::to_bytes(body, 40).await.unwrap();
        let copy = bytes.clone();
        drop((bytes, other));
        assert_eq!(pool.used(), 40);
        drop(copy);
        assert_eq!(pool.used(), 0);
    }

    #[tokio::test]
    async fn shared_reply_limits_keep_early_terminal_evidence_and_release_after_cancellation() {
        let pool = BufferPool::new(2048, 8);
        let response = |mime: &str, body: reqwest::Body| {
            Response::builder()
                .header("content-type", mime)
                .body(body)
                .unwrap()
                .into()
        };
        let mut buffer = pool.charge();
        let first = "data: done\n\n";
        let data = response("text/event-stream", format!("{first}trailing").into());
        let Ok(reply) = buffer.collect(data, None, first.len(), |_| true).await else {
            panic!("terminal within budget should win")
        };
        assert_eq!(reply, first.as_bytes());
        assert!(pool.used() >= first.len());
        drop((reply, buffer));
        let mut busy = pool.charge();
        busy.resize(2038).unwrap();
        let mut buffer = pool.charge();
        let error = buffer
            .collect(
                response("application/json", "[1,2,3,4,5]".into()),
                None,
                32,
                |_| false,
            )
            .await
            .unwrap_err();
        assert!(error.bytes.is_empty());
        assert!(!error.timed_out);
        assert!(error.limited);
        drop((buffer, busy));
        let mut buffer = pool.charge();
        let chunks = futures_util::StreamExt::chain(
            futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"hello"))]),
            futures_util::stream::pending(),
        );
        let mut future = Box::pin(async move {
            let data = response("application/json", reqwest::Body::wrap_stream(chunks));
            buffer.collect(data, None, 32, |_| false).await
        });
        assert!(futures_util::poll!(&mut future).is_pending());
        assert_eq!(pool.used(), 15);
        drop(future);
        assert_eq!(pool.used(), 0);
        assert_eq!(undeliverable().headers()["x-should-retry"], "false");
    }

    #[test]
    fn reply_conversion_accounts_for_dense_json_but_not_punctuation_in_text() {
        let pool = BufferPool::new(2048, 8);
        let mut charge = pool.charge();
        let mut bytes = vec![];
        let text = br#"{"text":"quote: \" [[[[[[[[[[[[[,,,,,,,,,{}"}"#;
        for byte in text.chunks(1) {
            charge.append_reply(&mut bytes, byte, 256).unwrap();
        }
        assert_eq!(
            pool.used(),
            bytes.capacity() + text.len() * 2 + JSON_VALUE_ALLOWANCE
        );
        let before = bytes.len();
        assert_eq!(
            charge.append_reply(&mut bytes, b"[0,0,0,0,0,0,0,0,0,0]", 256),
            Err(BufferError::TooLarge)
        );
        assert_eq!(bytes.len(), before);
        drop((bytes, charge));
        assert_eq!(pool.used(), 0);
    }
}
