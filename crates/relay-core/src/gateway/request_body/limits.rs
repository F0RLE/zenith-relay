use super::*;
use crate::gateway::buffers::{
    BufferError, BufferPool, Charge, DESKTOP_BUFFERS, JSON_VALUE_ALLOWANCE,
};

const MAX_WIRE_BYTES: usize = 128 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 128 * 1024 * 1024;
const MAX_JSON_VALUES: usize = 1024 * 1024;

pub(super) struct Limits {
    pub(super) wire: usize,
    pub(super) expanded: usize,
    pub(super) values: usize,
    pub(super) pool: Arc<BufferPool>,
}

pub(super) static DESKTOP_JSON: LazyLock<Arc<Limits>> = LazyLock::new(|| {
    Arc::new(Limits {
        wire: MAX_WIRE_BYTES,
        expanded: MAX_EXPANDED_BYTES,
        values: MAX_JSON_VALUES,
        pool: DESKTOP_BUFFERS.clone(),
    })
});

impl Limits {
    pub(super) fn decode(
        &self,
        encoded: &[u8],
        encoding: &str,
    ) -> Result<(Vec<u8>, Charge), ReadError> {
        let mut reader: Box<dyn Read + '_> = match encoding {
            "gzip" => Box::new(flate2::read::MultiGzDecoder::new(encoded)),
            "zstd" => {
                let mut decoder = zstd::stream::read::Decoder::new(encoded)
                    .map_err(|_| ReadError::InvalidEncoding)?;
                decoder
                    .window_log_max(26)
                    .map_err(|_| ReadError::InvalidEncoding)?;
                Box::new(decoder)
            }
            _ => return Err(ReadError::InvalidEncoding),
        };
        let mut decoded = Vec::new();
        let mut charge = self.pool.charge();
        let mut scratch = [0_u8; 32 * 1024];
        loop {
            // Even at the exact boundary read once more to validate EOF,
            // including trailers and concatenated gzip or zstd frames.
            let remaining = self.expanded - decoded.len();
            let take = scratch.len().min(remaining.saturating_add(1));
            let n = reader
                .read(&mut scratch[..take])
                .map_err(|_| ReadError::InvalidEncoding)?;
            if n == 0 {
                return Ok((decoded, charge));
            }
            charge.append(&mut decoded, &scratch[..n], self.expanded)?;
        }
    }

    pub(super) fn parse(
        &self,
        buffered: BufferedRequest,
        encoding: &str,
        codex_page_context: bool,
    ) -> Result<JsonInput, ReadError> {
        let BufferedRequest {
            bytes,
            charge,
            permit: _permit,
        } = buffered;
        let (bytes, raw) = if encoding == "identity" {
            (bytes, charge)
        } else {
            let decoded = self.decode(&bytes, encoding)?;
            drop((bytes, charge));
            decoded
        };
        let mut working = self.pool.charge();
        let mut count: usize = 0;
        let mut failure = None;
        // Reserve for strings and grow the container allowance in batches
        // during duplicate validation, before materializing serde_json::Value.
        let parsed = strict_json::parse_with_budget(&bytes, || {
            if count >= self.values {
                failure = Some(BufferError::TooLarge);
                return false;
            }
            if count.is_multiple_of(256) {
                let values = (count + 256).min(self.values);
                let expected = bytes
                    .len()
                    .saturating_add(values.saturating_mul(JSON_VALUE_ALLOWANCE));
                if let Err(error) = working.resize(expected) {
                    failure = Some(error);
                    return false;
                }
            }
            count += 1;
            true
        });
        drop((bytes, raw));
        if let Some(error) = failure {
            return Err(error.into());
        }
        let Value::Object(mut fields) = parsed.map_err(ReadError::Json)? else {
            return Err(ReadError::Json(ParseError::Invalid));
        };
        if codex_page_context {
            super::super::request::normalize_codex_page_context(&mut fields);
        }
        working.resize(request_working_set_bytes(retained_object_bytes(&fields)))?;
        Ok((fields, working))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::encoded;
    use super::*;

    fn limits(wire: usize, expanded: usize) -> Arc<Limits> {
        Arc::new(Limits {
            wire,
            expanded,
            values: 1024,
            pool: BufferPool::new(8 * 1024 * 1024, 64 * 1024),
        })
    }

    async fn read(
        limits: &Arc<Limits>,
        encoding: &str,
        bytes: Vec<u8>,
        known: bool,
    ) -> Result<JsonInput, Box<Response<Body>>> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_ENCODING, encoding.parse().unwrap());
        if known {
            headers.insert(CONTENT_LENGTH, bytes.len().into());
        }
        let mut bytes = axum::body::Bytes::from(bytes);
        let tail = bytes.split_off(bytes.len().saturating_sub(1));
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes), Ok(tail)]);
        read_with_limits(
            &headers,
            Body::from_stream(stream),
            false,
            limits.clone(),
            &JSON_READ_JOBS,
        )
        .await
    }

    #[tokio::test]
    async fn wire_and_expanded_boundaries_are_independent_for_all_encodings() {
        let raw = format!(r#"{{"input":"{}"}}"#, "x".repeat(90_000));
        for encoding in ["identity", "gzip", "zstd"] {
            let bytes = encoded(encoding, raw.as_bytes());
            for known in [false, true] {
                for (wire, expanded, accepted) in [
                    (bytes.len() + 1, raw.len() + 1, true),
                    (bytes.len(), raw.len(), true),
                    (bytes.len() - 1, raw.len(), false),
                    (bytes.len(), raw.len() - 1, false),
                ] {
                    let limits = limits(wire, expanded);
                    let result = read(&limits, encoding, bytes.clone(), known).await;
                    if accepted {
                        let (fields, charge) = result.unwrap();
                        assert_eq!(fields["input"].as_str().unwrap().len(), 90_000);
                        assert!(limits.pool.used() >= 270_000);
                        drop((fields, charge));
                    } else {
                        let error = result.unwrap_err();
                        assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
                        let body = axum::body::to_bytes(error.into_body(), 4096).await.unwrap();
                        let error: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(error["error"]["code"], error_codes::REQUEST_TOO_LARGE);
                    }
                    assert_eq!(limits.pool.used(), 0);
                }
            }
        }
    }

    #[tokio::test]
    #[ignore = "production-size Desktop JSON boundary; run in isolation"]
    async fn desktop_boundary_preserves_a_full_sized_multimodal_request() {
        let prefix = br#"{"input":[{"type":"input_image","image_url":"data:image/png;base64,"#;
        let suffix = br#""}],"n":123456789012345678901234567890}"#;
        let mut json = Vec::with_capacity(MAX_EXPANDED_BYTES);
        json.extend_from_slice(prefix);
        json.resize(MAX_EXPANDED_BYTES - suffix.len(), b'A');
        json.extend_from_slice(suffix);
        for encoding in ["identity", "gzip", "zstd"] {
            let bytes = encoded(encoding, &json);
            let (fields, charge) = read(&DESKTOP_JSON, encoding, bytes, false).await.unwrap();
            assert_eq!(
                fields["input"][0]["image_url"].as_str().unwrap().len(),
                MAX_EXPANDED_BYTES - prefix.len() - suffix.len() + "data:image/png;base64,".len()
            );
            assert_eq!(fields["n"].to_string(), "123456789012345678901234567890");
            drop((fields, charge));
            assert_eq!(DESKTOP_JSON.pool.used(), 0);
        }
        json.push(b' ');
        for encoding in ["identity", "gzip", "zstd"] {
            let error = read(&DESKTOP_JSON, encoding, encoded(encoding, &json), false)
                .await
                .unwrap_err();
            assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(DESKTOP_JSON.pool.used(), 0);
        }
    }

    #[tokio::test]
    async fn compressed_members_share_the_limit_and_a_bad_trailer_at_the_cap_is_not_eof() {
        for encoding in ["gzip", "zstd"] {
            let limits = limits(1024, 1024);
            let mut raw = vec![b' '; 1022];
            raw.extend_from_slice(b"{}");
            let mut bytes = encoded(encoding, &raw);
            let truncated = bytes[..bytes.len() - 1].to_vec();
            let err = read(&limits, encoding, truncated, false).await.unwrap_err();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST);
            bytes.extend_from_slice(&encoded(encoding, b" "));
            let err = read(&limits, encoding, bytes, false).await.unwrap_err();
            assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let bomb = encoded(encoding, &vec![b' '; 512 * 1024]);
            let err = read(&limits, encoding, bomb, false).await.unwrap_err();
            assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(limits.pool.used(), 0);
        }
    }

    #[tokio::test]
    async fn rejects_overdeclared_lengths_before_polling_and_checks_undeclared_growth() {
        let limits = limits(8, 8);
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_LENGTH, u64::MAX.into());
        let never = Body::from_stream(futures_util::stream::poll_fn(
            |_| -> std::task::Poll<Option<std::io::Result<axum::body::Bytes>>> {
                panic!("over-limit length must not read the upload")
            },
        ));
        let error = read_with_limits(&headers, never, false, limits.clone(), &JSON_READ_JOBS)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
        headers.insert(CONTENT_LENGTH, 2.into());
        let error = read_with_limits(
            &headers,
            Body::from("       {}"),
            false,
            limits.clone(),
            &JSON_READ_JOBS,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(limits.pool.used(), 0);
    }

    #[tokio::test]
    async fn limiting_nested_containers_does_not_reclassify_malformed_json() {
        let limits = limits(4096, 4096);
        let json = format!(r#"{{"x":[{}null]}}"#, "0,".repeat(1024));
        let error = read(&limits, "identity", json.into_bytes(), false)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
        for raw in [b"{bad".as_slice(), br#"{"x":1,"\u0078":2}"#] {
            let err = read(&limits, "identity", raw.to_vec(), false)
                .await
                .unwrap_err();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        }
        assert_eq!(limits.pool.used(), 0);
    }

    #[tokio::test]
    async fn busy_and_closed_resources_differ_and_small_uploads_keep_headroom() {
        let limits = limits(1024 * 1024, 1024 * 1024);
        let mut busy = limits.pool.charge();
        busy.resize(8 * 1024 * 1024 - 64 * 1024).unwrap();
        let raw = vec![b' '; 256 * 1024];
        let err = read(&limits, "identity", raw, false).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
        let small = read(&limits, "identity", b"{}".to_vec(), false)
            .await
            .unwrap();
        drop((small, busy));
        let jobs = Arc::new(Semaphore::new(1));
        jobs.close();
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_ENCODING, "gzip".parse().unwrap());
        let error = read_with_limits(&headers, Body::empty(), false, limits.clone(), &jobs)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(limits.pool.used(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_crossing_chunk_is_charged_while_waiting_and_cancel_returns_it() {
        let jobs = Arc::new(Semaphore::new(0));
        let limits = limits(1024 * 1024, 1024 * 1024);
        let headers = HeaderMap::new();
        let mut pending = Box::pin(read_with_limits(
            &headers,
            Body::from(vec![0; 96 * 1024]),
            false,
            limits.clone(),
            &jobs,
        ));
        assert!(futures_util::poll!(&mut pending).is_pending());
        assert!(limits.pool.used() >= 96 * 1024);
        drop(pending);
        assert_eq!(limits.pool.used(), 0);
    }

    #[test]
    fn cancelling_a_queued_parser_keeps_the_bytes_until_the_worker_drops_them() {
        use std::sync::mpsc;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let worker = runtime.spawn_blocking(move || {
            let _ = rx.recv();
        });
        let limits = limits(1024 * 1024, 1024 * 1024);
        let jobs = Arc::new(Semaphore::new(1));
        runtime.block_on(async {
            let headers = HeaderMap::new();
            let mut read = Box::pin(read_with_limits(
                &headers,
                Body::from(format!(r#"{{"x":"{}"}}"#, "a".repeat(90_000))),
                false,
                limits.clone(),
                &jobs,
            ));
            let pending = futures_util::poll!(&mut read).is_pending();
            drop(read);
            let held = limits.pool.used();
            let free = jobs.available_permits();
            tx.send(()).unwrap();
            worker.await.unwrap();
            tokio::task::spawn_blocking(|| {}).await.unwrap();
            assert!(pending);
            assert!(held >= 90_000);
            assert_eq!(free, 0);
            assert_eq!(limits.pool.used(), 0);
            assert_eq!(jobs.available_permits(), 1);
        });
    }
}
