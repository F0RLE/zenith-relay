//! Size limits for synchronous inputs. The caller owns opening the input.

use std::io::{self, Read};

#[derive(Debug)]
pub enum Error {
    TooLarge,
    Io(io::Error),
}

pub fn read_bytes(reader: impl Read, max_bytes: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    read_to_end(reader, max_bytes, &mut bytes)?;
    Ok(bytes)
}

/// Limit newly read bytes. The caller's buffer may hold partial data on error.
pub fn read_to_end(reader: impl Read, max_bytes: u64, bytes: &mut Vec<u8>) -> Result<(), Error> {
    with_limit(reader, max_bytes, |input| input.read_to_end(bytes))
}

/// Read UTF-8 directly into the caller's buffer under the same byte limit.
pub fn read_to_string(reader: impl Read, max_bytes: u64, text: &mut String) -> Result<(), Error> {
    with_limit(reader, max_bytes, |input| input.read_to_string(text))
}

fn with_limit<R: Read>(
    reader: R,
    max_bytes: u64,
    read: impl FnOnce(&mut io::Take<R>) -> io::Result<usize>,
) -> Result<(), Error> {
    let mut input = reader.take(max_bytes.checked_add(1).ok_or(Error::TooLarge)?);
    read(&mut input).map_err(Error::Io)?;
    if input.limit() == 0 {
        return Err(Error::TooLarge);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn limit_accepts_exact_size_and_consumes_only_one_extra_byte() {
        let mut input = Cursor::new(b"1234567890");
        assert!(matches!(read_bytes(&mut input, 8), Err(Error::TooLarge)));
        assert_eq!(input.position(), 9);
        assert_eq!(read_bytes(b"12345678".as_slice(), 8).unwrap(), b"12345678");
        assert_eq!(read_bytes(b"".as_slice(), 0).unwrap(), b"");
        assert!(matches!(
            read_bytes(b"x".as_slice(), 0),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn limit_applies_only_to_appended_bytes_including_utf8() {
        let mut bytes = vec![1, 2, 3];
        read_to_end(b"123".as_slice(), 3, &mut bytes).unwrap();
        assert_eq!(bytes, b"\x01\x02\x03123");

        let mut text = String::from("prefix ");
        read_to_string("λ".as_bytes(), 2, &mut text).unwrap();
        assert_eq!(text, "prefix λ");
        assert!(matches!(
            read_to_string("λ".as_bytes(), 1, &mut text),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn errors_preserve_io_and_utf8_failures_and_reject_limit_overflow() {
        struct FailedReader;
        impl Read for FailedReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("synthetic read failure"))
            }
        }

        assert!(matches!(
            read_bytes(FailedReader, 8),
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::Other
        ));
        assert!(matches!(
            read_to_string(&[0xff][..], 8, &mut String::new()),
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::InvalidData
        ));
        assert!(matches!(
            read_bytes(FailedReader, u64::MAX),
            Err(Error::TooLarge)
        ));
    }
}
