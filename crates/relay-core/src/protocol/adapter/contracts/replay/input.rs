use super::{AdapterError, AdapterResult, Value};
use serde::{Serialize, Serializer};
use std::borrow::Cow;

/// Only large histories are candidates. The decoded entry limit still
/// applies before packing; charge at least 1/4 to bound aggregate expansion.
const MIN_INPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(super) enum ReplayInput {
    Ready(Value),
    Packed {
        data: Box<[u8]>,
        decoded_bytes: usize,
        items: usize,
    },
}

impl ReplayInput {
    pub(super) fn items(&self) -> usize {
        match self {
            Self::Ready(input) => input.as_array().map_or(1, Vec::len),
            Self::Packed { items, .. } => *items,
        }
    }

    pub(super) fn before_storage(&mut self) -> AdapterResult<&mut Value> {
        match self {
            Self::Ready(input) => Ok(input),
            Self::Packed { .. } => Err(AdapterError::continuation_mismatch()),
        }
    }

    pub(super) fn compact(&self, entry_bytes: usize) -> Option<(Self, usize)> {
        if entry_bytes < MIN_INPUT_BYTES {
            return None;
        }
        let Self::Ready(input) = self else {
            return None;
        };
        let raw = serde_json::to_vec(input).ok()?;
        if raw.len() < MIN_INPUT_BYTES {
            return None;
        }
        let data = zstd::bulk::compress(&raw, 1).ok()?;
        let charge = data.len().max(raw.len().div_ceil(4));
        let saved = raw.len().checked_sub(charge)?;
        if saved < raw.len() / 8 {
            return None;
        }
        let packed = Self::Packed {
            data: data.into_boxed_slice(),
            decoded_bytes: raw.len(),
            items: self.items(),
        };
        // Reject any lossy JSON round trip, including opaque extension fields,
        // number precision, key order and histories beyond the parser limit.
        let decoded = packed.read()?;
        if decoded.as_ref() != input || serde_json::to_vec(decoded.as_ref()).ok()? != raw {
            return None;
        }
        Some((packed, saved))
    }

    pub(super) fn read(&self) -> Option<Cow<'_, Value>> {
        match self {
            Self::Ready(input) => Some(Cow::Borrowed(input)),
            Self::Packed {
                data,
                decoded_bytes,
                ..
            } => {
                let raw = zstd::bulk::decompress(data, *decoded_bytes).ok()?;
                if raw.len() != *decoded_bytes {
                    return None;
                }
                serde_json::from_slice(&raw).ok().map(Cow::Owned)
            }
        }
    }
}

impl Serialize for ReplayInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.read()
            .ok_or_else(|| serde::ser::Error::custom("invalid replay input"))?
            .serialize(serializer)
    }
}

impl PartialEq for ReplayInput {
    fn eq(&self, other: &Self) -> bool {
        self.read().zip(other.read()).is_some_and(|(a, b)| a == b)
    }
}
