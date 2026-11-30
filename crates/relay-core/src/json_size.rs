//! Exact bounded JSON sizing without retaining a serialized copy.
use serde::Serialize;
use std::io::{self, Write};

/// Best-effort byte count for diagnostics using parsed JSON values.
pub(crate) fn serialized_bytes(value: &(impl Serialize + ?Sized)) -> u64 {
    serialized_len(value, usize::MAX).unwrap_or_default() as u64
}

pub(crate) fn serialized_len(value: &(impl Serialize + ?Sized), max_bytes: usize) -> Option<usize> {
    let mut budget = JsonByteBudget::new(max_bytes);
    serde_json::to_writer(&mut budget, value).ok()?;
    Some(budget.written)
}

pub(crate) struct JsonByteBudget {
    remaining: usize,
    written: usize,
}

impl JsonByteBudget {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            remaining: max_bytes,
            written: 0,
        }
    }

    /// Count a completed value without renewing the shared limit.
    pub(crate) fn take_written(&mut self) -> usize {
        std::mem::take(&mut self.written)
    }
}

impl Write for JsonByteBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    // serde_json emits many small writes; avoid the default write_all retry loop.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON size limit exceeded",
            ));
        }
        self.remaining -= bytes.len();
        self.written += bytes.len();
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "json_size/tests.rs"]
mod tests;
