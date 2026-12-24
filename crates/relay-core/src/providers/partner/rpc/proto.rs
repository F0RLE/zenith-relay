//! Bounded subset of protobuf used by the fixed Devin methods. No groups,
//! recursion, schema loading, or allocations based on an unchecked wire length.
use super::{BAD_WIRE, LIMIT, Result};

#[derive(Default)]
pub(super) struct Message(pub Vec<u8>);

impl Message {
    fn varint(&mut self, mut n: u64) {
        while n > 127 {
            self.0.push((n as u8 & 127) | 128);
            n >>= 7;
        }
        self.0.push(n as u8);
    }

    pub fn number(&mut self, field: u32, n: u64) {
        self.varint(u64::from(field) << 3);
        self.varint(n);
    }

    pub fn double(&mut self, field: u32, n: f64) {
        self.varint((u64::from(field) << 3) | 1);
        self.0.extend_from_slice(&n.to_le_bytes());
    }

    #[cfg(test)]
    pub fn float(&mut self, field: u32, n: f32) {
        self.varint((u64::from(field) << 3) | 5);
        self.0.extend_from_slice(&n.to_le_bytes());
    }

    pub fn bytes(&mut self, field: u32, bytes: impl AsRef<[u8]>) {
        let raw = bytes.as_ref();
        self.varint((u64::from(field) << 3) | 2);
        self.varint(raw.len() as u64);
        self.0.extend_from_slice(raw);
    }

    pub fn frame(self) -> Result<Vec<u8>> {
        if self.0.len() > LIMIT {
            return Err(super::UNSUPPORTED);
        }
        let mut bytes = vec![0];
        bytes.extend_from_slice(&(self.0.len() as u32).to_be_bytes());
        bytes.extend(self.0);
        Ok(bytes)
    }
}

fn varint(raw: &mut &[u8]) -> Result<u64> {
    let mut result = 0;
    for shift in (0..=63).step_by(7) {
        let (&byte, tail) = raw.split_first().ok_or(BAD_WIRE)?;
        *raw = tail;
        if (shift == 63 && byte > 1) || (shift > 0 && byte == 0) {
            return Err(BAD_WIRE);
        }
        result |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(result);
        }
    }
    Err(BAD_WIRE)
}

pub(super) enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Fixed,
    Float(f32),
}

impl<'a> Field<'a> {
    pub fn bytes(&self) -> Result<&'a [u8]> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            _ => Err(BAD_WIRE),
        }
    }

    pub fn text(&self) -> Result<&'a str> {
        std::str::from_utf8(self.bytes()?).map_err(|_| BAD_WIRE)
    }

    pub fn number(&self) -> Result<u64> {
        match self {
            Self::Number(n) => Ok(*n),
            _ => Err(BAD_WIRE),
        }
    }
}

pub(super) fn fields(mut raw: &[u8]) -> Result<Vec<(u32, Field<'_>)>> {
    let mut fields = Vec::new();
    while !raw.is_empty() {
        let key = u32::try_from(varint(&mut raw)?).map_err(|_| BAD_WIRE)?;
        if key < 8 || fields.len() >= 8192 {
            return Err(BAD_WIRE);
        }
        let value = match key & 7 {
            0 => Field::Number(varint(&mut raw)?),
            1 => {
                raw = raw.get(8..).ok_or(BAD_WIRE)?;
                Field::Fixed
            }
            5 => {
                let (bytes, tail) = raw.split_at_checked(4).ok_or(BAD_WIRE)?;
                raw = tail;
                Field::Float(f32::from_le_bytes(bytes.try_into().map_err(|_| BAD_WIRE)?))
            }
            2 => {
                let len = usize::try_from(varint(&mut raw)?).map_err(|_| BAD_WIRE)?;
                let (bytes, tail) = raw.split_at_checked(len).ok_or(BAD_WIRE)?;
                raw = tail;
                Field::Bytes(bytes)
            }
            _ => return Err(BAD_WIRE),
        };
        fields.push((key >> 3, value));
    }
    Ok(fields)
}
