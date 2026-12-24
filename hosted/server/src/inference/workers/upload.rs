use super::{
    Body, BodyExt, Bytes, Duration, Instant, Limited, Workers, cost::Job, request, timeout,
};
use crate::inference::{BODY_TOO_LARGE, INVALID_BODY, read_request_body};
use futures_util::StreamExt;
use hyper::body::Body as _;
use ring::digest::{Context, SHA256, digest};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use zenith_relay_worker::BODY_LIMIT;

const UNAVAILABLE: (u16, &str) = (503, "relay_unavailable");
const SLOW: Duration = Duration::from_millis(80);
const MIN_UPLOAD: usize = 512 * 1024;
type Failure = (u16, &'static str);

impl Workers {
    // Admit and authenticate first. Avoid an extra network round trip for
    // small/fast uploads, even when there are healthy workers in the pool.
    pub(in crate::inference) async fn read(&self, body: Body) -> Result<Bytes, Failure> {
        let Some(size) = body.size_hint().exact() else {
            return read_request_body(body, BODY_LIMIT).await;
        };
        if size > BODY_LIMIT as u64 {
            // For a small overrun, finish reading before replying. Closing
            // HTTP/1 with unread bytes can reset the socket before a client
            // sees its 413. Never allocate the declared body or wait for a
            // large/slow sender to finish.
            if size <= (BODY_LIMIT + 64 * 1024) as u64 {
                let _ = timeout(Duration::from_millis(500), async {
                    let mut stream = body.into_data_stream();
                    let mut remaining = size;
                    while let Some(Ok(chunk)) = stream.next().await {
                        remaining = remaining.saturating_sub(chunk.len() as u64);
                        if remaining == 0 {
                            break;
                        }
                    }
                })
                .await;
            }
            return Err(BODY_TOO_LARGE);
        }
        if size < MIN_UPLOAD as u64 || self.pool.empty() {
            return read_request_body(body, BODY_LIMIT).await;
        }
        timeout(Duration::from_secs(5), self.upload(body, size as usize))
            .await
            .unwrap_or(Err(INVALID_BODY))
    }

    async fn upload(&self, body: Body, size: usize) -> Result<Bytes, Failure> {
        let mut input = body.into_data_stream();
        let mut prefix = Vec::new();
        let lease = {
            let read = async {
                while let Some(item) = input.next().await {
                    let chunk = item.map_err(|_| INVALID_BODY)?;
                    if chunk.len() > size - prefix.len() {
                        return Err(INVALID_BODY);
                    }
                    prefix.extend_from_slice(&chunk);
                }
                (prefix.len() == size).then_some(()).ok_or(INVALID_BODY)
            };
            tokio::pin!(read);
            if let Ok(result) = timeout(SLOW, &mut read).await {
                result?;
                None
            } else if let Some(lease) = self.pool.reserve(Job::Buffer(size), false) {
                Some(lease)
            } else {
                read.await?;
                None
            }
        };
        let Some(lease) = lease else {
            return Ok(prefix.into());
        };

        // Keep just the transport windows here while waiting for a slow
        // client. This is a bounded spool, not another request executor.
        let (tx, rx) = mpsc::channel(2);
        let push = async move {
            let mut hash = Context::new(&SHA256);
            let mut remaining = size;
            let mut blocked = Duration::ZERO;
            let first = futures_util::stream::iter([Ok(Bytes::from(prefix))]);
            let mut chunks = first.chain(input);
            while let Some(item) = chunks.next().await {
                let chunk = item.map_err(|_| INVALID_BODY)?;
                remaining = remaining.checked_sub(chunk.len()).ok_or(INVALID_BODY)?;
                hash.update(&chunk);
                let sending = Instant::now();
                tx.send(Ok::<_, std::io::Error>(chunk))
                    .await
                    .map_err(|_| UNAVAILABLE)?;
                blocked += sending.elapsed();
            }
            drop(tx);
            (remaining == 0)
                .then(|| (hash.finish(), blocked, Instant::now()))
                .ok_or(INVALID_BODY)
        };
        let pull = async {
            let body = Body::from_stream(ReceiverStream::new(rx));
            let result = request(lease.sender(), "/buffer", body)
                .await
                .map_err(|_| UNAVAILABLE)?;
            Limited::new(result, size)
                .collect()
                .await
                .map(|r| r.to_bytes())
                .map_err(|_| UNAVAILABLE)
        };
        let ((expected, blocked, sent), bytes) = match tokio::try_join!(push, pull) {
            Err(UNAVAILABLE) => {
                lease.fault();
                return Err(UNAVAILABLE);
            }
            Err(error) => return Err(error),
            Ok(pair) => pair,
        };
        if bytes.len() != size || digest(&SHA256, &bytes).as_ref() != expected.as_ref() {
            lease.fault();
            return Err(UNAVAILABLE);
        }
        // Do not charge the worker for idle time between client chunks.
        lease.verified(blocked + sent.elapsed());
        lease.complete();
        Ok(bytes)
    }
}
