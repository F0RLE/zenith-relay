use super::balance::Lease;
use super::cost::Job;
use super::{
    Body, BodyExt, Bytes, Duration, HeaderMap, Limited, Response, Workers, request, timeout,
};
use axum::http::{HeaderValue, header};
use flate2::{Crc, Decompress, FlushDecompress, Status};
use futures_util::{StreamExt, stream};
use hyper::body::Body as _;
use ring::digest::{SHA256, digest};
use zenith_relay_worker::{BLOCK, BODY_LIMIT};

const _: () = assert!(BODY_LIMIT == super::super::HOSTED_TEXT_BODY_BYTES);
const HEADER: &[u8] = &[31, 139, 8, 0, 0, 0, 0, 0, 4, 255];
const END: &[u8] = &[3, 0];

// Validate before publishing even one byte of a remote segment. The empty
// final block must be consumed in full, after a byte-aligned sync flush.
fn matches_block(raw: &[u8], coded: &[u8]) -> bool {
    if !coded.ends_with(&[0, 0, 255, 255]) || coded.len() > raw.len() + 1024 {
        return false;
    }
    let mut plain = vec![0; raw.len() + 1];
    let mut verifier = Decompress::new(false);
    matches!(
        verifier.decompress(&[coded, END].concat(), &mut plain, FlushDecompress::Finish),
        Ok(Status::StreamEnd)
    ) && verifier.total_in() as usize == coded.len() + END.len()
        && verifier.total_out() as usize == raw.len()
        && &plain[..raw.len()] == raw
}

fn store(output: &mut Vec<u8>, raw: &[u8]) {
    for block in raw.chunks(u16::MAX as usize) {
        let len = block.len() as u16;
        output.push(0);
        output.extend_from_slice(&len.to_le_bytes());
        output.extend_from_slice(&(!len).to_le_bytes());
        output.extend_from_slice(block);
    }
}

struct Encoding {
    lease: Option<Lease>,
    crc: Crc,
    pending: Bytes,
    source: axum::body::BodyDataStream,
}

impl Encoding {
    async fn next(mut self) -> Result<Option<(Bytes, Option<Self>)>, axum::Error> {
        let mut output = Vec::new();
        if self.crc.amount() == 0 {
            output.extend_from_slice(HEADER);
        }
        while self.pending.is_empty() {
            let Some(item) = self.source.next().await else {
                output.extend_from_slice(END);
                output.extend_from_slice(&self.crc.sum().to_le_bytes());
                output.extend_from_slice(&self.crc.amount().to_le_bytes());
                if let Some(lease) = self.lease {
                    lease.complete();
                }
                return Ok(Some((output.into(), None)));
            };
            self.pending = item?;
        }
        let bytes = self.pending.split_to(BLOCK.min(self.pending.len()));
        self.crc.update(&bytes);
        // Don't make heartbeats and tiny token deltas wait a network RTT.
        if bytes.len() >= 1024
            && let Some(lease) = &self.lease
            && lease.allows_block(bytes.len())
        {
            let started = tokio::time::Instant::now();
            let job = async {
                let coded = request(lease.sender(), "/encode", Body::from(bytes.clone()))
                    .await
                    .ok()?;
                let block = Limited::new(coded, bytes.len() + 1024)
                    .collect()
                    .await
                    .ok()?
                    .to_bytes();
                matches_block(&bytes, &block).then_some(block)
            };
            if let Ok(Some(block)) = timeout(Duration::from_millis(350), job).await {
                lease.verified_block(bytes.len(), started.elapsed());
                output.extend_from_slice(&block);
                return Ok(Some((output.into(), Some(self))));
            }
            // The provider body never left this task. Finish locally even if
            // the worker vanished or sent an invalid block after headers.
            if let Some(lease) = self.lease.take() {
                lease.fault_block(bytes.len());
            }
        }
        store(&mut output, &bytes);
        Ok(Some((output.into(), Some(self))))
    }
}

fn gzip(headers: &HeaderMap) -> bool {
    // Be conservative: a missing, ambiguous, disabled or wildcard coding
    // never opts a client into remote response processing.
    let Some(value) = crate::auth::browser::one(headers, "accept-encoding") else {
        return false;
    };
    let mut supported = false;
    for token in value.split(',') {
        let mut fields = token.trim().split(';');
        if !fields
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("gzip")
        {
            continue;
        }
        if supported {
            return false;
        }
        if let Some(q) = fields.next() {
            let Some(q) = q
                .trim()
                .strip_prefix("q=")
                .and_then(|q| q.parse::<f32>().ok())
            else {
                return false;
            };
            if !(q > 0.0 && q <= 1.0) || fields.next().is_some() {
                return false;
            }
        }
        supported = true;
    }
    supported
}

impl Workers {
    pub(in crate::inference) async fn decode(
        &self,
        headers: &HeaderMap,
        data: Bytes,
    ) -> Option<Bytes> {
        if !headers.contains_key(header::CONTENT_ENCODING) {
            return Some(data);
        }
        let encoding = crate::auth::browser::one(headers, "content-encoding")?;
        if encoding.eq_ignore_ascii_case("identity") {
            return Some(data);
        }
        if !encoding.eq_ignore_ascii_case("gzip") {
            return None;
        }
        // Never let a remote decoder choose the bytes to charge or execute.
        // Without an independent client commitment, decode here instead.
        let hash = if headers.contains_key("x-relay-decoded-sha256") {
            let mut expected = [0; 32];
            hex::decode_to_slice(
                crate::auth::browser::one(headers, "x-relay-decoded-sha256")?,
                &mut expected,
            )
            .ok()?;
            Some(expected)
        } else {
            None
        };
        let mut rejected = None;
        if let Some(expected) = hash
            && let Some(lease) = self.pool.reserve(Job::Decode(data.len()), false)
        {
            let started = tokio::time::Instant::now();
            let job = async {
                let body = request(lease.sender(), "/decode", Body::from(data.clone()))
                    .await
                    .ok()?;
                let reply = Limited::new(body, BODY_LIMIT)
                    .collect()
                    .await
                    .ok()?
                    .to_bytes();
                (digest(&SHA256, &reply).as_ref() == expected).then_some(reply)
            };
            match timeout(Duration::from_secs(2), job).await {
                Ok(Some(bytes)) => {
                    lease.verified(started.elapsed());
                    lease.complete();
                    return Some(bytes);
                }
                // Attribute a rejection only if the original input and its
                // client-supplied digest pass independent verification.
                Ok(None) => rejected = Some(lease),
                Err(_) => lease.fault(),
            }
        }
        let bytes = tokio::task::spawn_blocking(move || zenith_relay_worker::decode(&data))
            .await
            .ok()?
            .ok()?;
        if hash.is_some_and(|expected| digest(&SHA256, &bytes).as_ref() != expected) {
            return None;
        }
        if let Some(lease) = rejected {
            lease.fault();
        }
        Some(bytes.into())
    }

    pub(in crate::inference) fn encode(&self, headers: &HeaderMap, response: Response) -> Response {
        if !response.status().is_success()
            || !gzip(headers)
            || response.headers().contains_key(header::CONTENT_ENCODING)
        {
            return response;
        }
        let sse = response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "text/event-stream");
        let bytes = response.body().size_hint().exact().unwrap_or(0) as usize;
        if !sse
            && (!(4096..=BODY_LIMIT).contains(&bytes)
                || !response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .is_some_and(|v| v == "application/json"))
        {
            return response;
        }
        let Some(lease) = self
            .pool
            .reserve(Job::Encode(if sse { BLOCK } else { bytes }), sse)
        else {
            return response;
        };
        let mut response = response.map(|body| {
            let state = Encoding {
                source: body.into_data_stream(),
                lease: Some(lease),
                pending: Bytes::new(),
                crc: Crc::new(),
            };
            Body::from_stream(stream::try_unfold(Some(state), |state| async move {
                match state {
                    Some(state) => state.next().await,
                    None => Ok(None),
                }
            }))
        });
        let h = response.headers_mut();
        h.remove(header::CONTENT_LENGTH);
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        h.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        response
    }
}

#[test]
fn remote_and_local_blocks_make_one_verified_gzip_stream() {
    let raw = vec![b'a'; BLOCK];
    let compressed = zenith_relay_worker::deflate(&raw).unwrap();
    assert!(matches_block(&raw, &compressed));
    assert!(!matches_block(b"other", &compressed));
    assert!(!matches_block(&vec![b'b'; BLOCK], &compressed));
    assert!(!matches_block(&raw, &compressed[1..]));
    let mut gzip = HEADER.to_vec();
    let mut crc = Crc::new();
    gzip.extend_from_slice(&compressed);
    store(&mut gzip, &raw);
    gzip.extend_from_slice(&compressed);
    gzip.extend_from_slice(END);
    let original = raw.repeat(3);
    crc.update(&original);
    gzip.extend_from_slice(&crc.sum().to_le_bytes());
    gzip.extend_from_slice(&crc.amount().to_le_bytes());
    assert_eq!(zenith_relay_worker::decode(&gzip).unwrap(), original);
}

#[test]
fn compression_requires_an_explicit_usable_coding() {
    for (value, expected) in [
        ("gzip, deflate, br", true),
        ("gzip;q=0", false),
        ("gzip, gzip;q=0", false),
        ("*", false),
        ("GZip; q=0.1", true),
        ("gzip;q=bad", false),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
        assert_eq!(gzip(&headers), expected);
    }
}
