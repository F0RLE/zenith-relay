//! Client-side evidence for the paced fixture. HTTP success and a useful
//! fragment are not a substitute for a complete, validated terminal.
use super::{Bytes, Duration, Uuid, percentiles, stream, text_stream_fixture, valid_json};
use std::collections::BTreeMap;
use tokio::time::Instant;

// Number only the tail of the synthetic ASCII filler. No added headers,
// additional tokens, customer identifiers or unbounded set of prepared bodies.
pub(super) struct Template {
    bytes: Vec<u8>,
    offset: usize,
}

impl Template {
    pub(super) fn new(bytes: Vec<u8>, input: usize) -> Self {
        let prefix = br#""input":""#;
        let begin = bytes
            .windows(prefix.len())
            .position(|w| w == prefix)
            .unwrap()
            + prefix.len();
        let offset = begin + input - 11;
        assert_eq!(&bytes[offset..offset + 11], b"xxxxxxxxxxx");
        Self { bytes, offset }
    }

    pub(super) fn numbered(&self, n: usize) -> Bytes {
        let mut bytes = self.bytes.clone();
        bytes[self.offset..self.offset + 11].copy_from_slice(format!("op:{n:08}").as_bytes());
        bytes.into()
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Failure {
    Status(u16),
    Transport,
    Timeout,
    Invalid,
    Incomplete,
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport
        }
    }
}

#[derive(Clone)]
pub(super) struct ExpectedStream {
    bytes: Bytes,
    useful_end: usize,
}

impl ExpectedStream {
    pub(super) fn new(model: &str, input: usize, preamble: &[u8]) -> Self {
        Self::from_bytes([preamble, &stream(model, input)].concat().into())
    }

    pub(super) fn from_bytes(bytes: Bytes) -> Self {
        let delta = text_stream_fixture::delta(1);
        let offset = bytes
            .windows(delta.len())
            .position(|frame| frame == delta)
            .expect("fixture must contain a useful delta");
        Self {
            bytes,
            useful_end: offset + delta.len(),
        }
    }

    // Match the fixture's exact wire bytes across arbitrary chunk boundaries.
    // A comment, response.created or an incomplete UTF-8 delta is not output.
    fn accept(
        &self,
        offset: &mut usize,
        chunk: &[u8],
        at: Duration,
        useful: &mut Option<Duration>,
    ) -> Result<(), Failure> {
        let end = *offset + chunk.len();
        // A lost terminal and the last bytes of a good delta can arrive
        // together. Keep evidence of the delta even if the suffix is wrong.
        if *offset < self.useful_end && end >= self.useful_end {
            let prefix = &self.bytes[*offset..self.useful_end];
            if !chunk.starts_with(prefix) {
                return Err(Failure::Invalid);
            }
            *useful = Some(at);
        }
        if self.bytes.get(*offset..end) != Some(chunk) {
            return Err(Failure::Invalid);
        }
        *offset = end;
        Ok(())
    }
}

pub(super) struct Delivery {
    pub request_id: Option<Uuid>,
    pub result: Result<(), Failure>,
    pub useful: Option<Duration>,
    pub elapsed: Duration,
}

pub(super) async fn receive(
    request: reqwest::RequestBuilder,
    sent: Instant,
    input: usize,
    expected: Option<ExpectedStream>,
) -> Delivery {
    let mut request_id = None;
    let mut useful = None;
    let mut elapsed = None;
    let result = async {
        let mut response = request.send().await?;
        request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.parse().ok());
        if response.status() != 200 {
            return Err(Failure::Status(response.status().as_u16()));
        }
        if request_id.is_none() {
            return Err(Failure::Invalid);
        }
        if let Some(expected) = expected {
            let mut offset = 0;
            while let Some(chunk) = response.chunk().await? {
                expected.accept(&mut offset, &chunk, sent.elapsed(), &mut useful)?;
            }
            elapsed = Some(sent.elapsed());
            if offset != expected.bytes.len() {
                return Err(Failure::Incomplete);
            }
        } else {
            let bytes = response.bytes().await?;
            elapsed = Some(sent.elapsed());
            if !valid_json(&bytes, input) {
                return Err(Failure::Invalid);
            }
            useful = elapsed;
        }
        Ok(())
    }
    .await;
    Delivery {
        request_id,
        result,
        useful,
        elapsed: elapsed.unwrap_or_else(|| sent.elapsed()),
    }
}

#[derive(Default)]
pub(super) struct Outcomes {
    success_us: Vec<u128>,
    failures: BTreeMap<Failure, usize>,
    partial: usize,
    failure_us: Vec<u128>,
    useful_us: Vec<u128>,
}

impl Outcomes {
    pub(super) fn observe(&mut self, delivery: &Delivery) {
        if let Some(at) = delivery.useful {
            self.useful_us.push(at.as_micros());
        }
        match delivery.result {
            Ok(()) => self.success_us.push(delivery.elapsed.as_micros()),
            Err(reason) => {
                *self.failures.entry(reason).or_default() += 1;
                self.partial += usize::from(delivery.useful.is_some());
                self.failure_us.push(delivery.elapsed.as_micros());
            }
        }
    }

    pub(super) fn starts(&self) -> usize {
        self.successes() + self.failure_us.len()
    }

    pub(super) fn successes(&self) -> usize {
        self.success_us.len()
    }

    pub(super) fn report(self, transport: &str) {
        let starts = self.starts();
        let quantiles = |values: Vec<u128>| (!values.is_empty()).then(|| percentiles(values));
        println!(
            "mixed transport={transport} starts={starts} successful={} failed={:?} partial={} \
             missing_useful={} useful_p50_p95_p99_us={:?} completed_p50_p95_p99_us={:?} \
             failure_p50_p95_p99_us={:?}",
            self.successes(),
            self.failures,
            self.partial,
            starts - self.useful_us.len(),
            quantiles(self.useful_us),
            quantiles(self.success_us),
            quantiles(self.failure_us)
        );
    }
}

#[test]
fn a_split_delta_is_useful_once_and_a_terminal_is_still_required() {
    let expected = ExpectedStream::new(super::MODEL, 1000, b": keepalive\r\n\r\n");
    let mut offset = 0;
    let mut useful = None;
    let split = expected.useful_end - 1;
    let bytes = &expected.bytes;
    let read = |pos: &mut usize, chunk: &[u8], ms, first: &mut Option<Duration>| {
        expected.accept(pos, chunk, Duration::from_millis(ms), first)
    };
    read(&mut offset, &bytes[..split], 1, &mut useful).unwrap();
    assert_eq!(useful, None);
    read(&mut offset, &bytes[split..=split], 7, &mut useful).unwrap();
    assert!(offset < bytes.len());
    read(&mut offset, &bytes[split + 1..], 15, &mut useful).unwrap();
    assert_eq!(offset, bytes.len());
    assert_eq!(useful, Some(Duration::from_millis(7)));
    assert_eq!(
        read(&mut offset, b"!", 16, &mut useful),
        Err(Failure::Invalid)
    );

    let bad = [&bytes[..=split], b"event: error\n\n"].concat();
    let mut partial = None;
    offset = 0;
    assert_eq!(
        read(&mut offset, &bad, 9, &mut partial),
        Err(Failure::Invalid)
    );
    assert_eq!(partial, Some(Duration::from_millis(9)));
}
