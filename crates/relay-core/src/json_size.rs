//! Enforce a byte limit while counting, collecting or hashing serialized JSON.
use serde::Serialize;
use std::io::{self, Write};

/// Best-effort byte count for diagnostics using parsed JSON values.
pub(crate) fn serialized_bytes(value: &(impl Serialize + ?Sized)) -> u64 {
    serialized_len(value, usize::MAX).unwrap_or_default() as u64
}

pub(crate) fn serialized_len(value: &(impl Serialize + ?Sized), max_bytes: usize) -> Option<usize> {
    let mut writer = BoundedJsonWriter::with_sink((), max_bytes);
    serde_json::to_writer(&mut writer, value).ok()?;
    Some(writer.written)
}

/// In-memory sinks consume the whole chunk after the writer checks its size.
pub(crate) trait JsonSink {
    fn append(&mut self, bytes: &[u8]);
}

impl JsonSink for () {
    fn append(&mut self, _: &[u8]) {}
}

impl JsonSink for Vec<u8> {
    fn append(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

impl JsonSink for zeroize::Zeroizing<Vec<u8>> {
    fn append(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

pub(crate) struct BoundedJsonWriter<S> {
    sink: S,
    remaining: usize,
    written: usize,
}

impl<S> BoundedJsonWriter<S> {
    pub(crate) fn with_sink(sink: S, max_bytes: usize) -> Self {
        Self {
            sink,
            remaining: max_bytes,
            written: 0,
        }
    }

    pub(crate) fn into_inner(self) -> S {
        self.sink
    }

    pub(crate) fn inner_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// Count a completed value without renewing the shared limit.
    pub(crate) fn take_written(&mut self) -> usize {
        std::mem::take(&mut self.written)
    }
}

impl<S: JsonSink> Write for BoundedJsonWriter<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    // serde_json emits many small writes; avoid the default write_all retry loop.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "JSON size limit exceeded",
            ));
        }
        self.remaining -= bytes.len();
        self.written += bytes.len();
        self.sink.append(bytes);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "json_size/tests.rs"]
mod tests;
