const MAX_PROVIDER_KEY_BYTES: usize = 1024;
pub(super) const MAX_COPY_PROXY_BYTES: usize = 2048;
pub const MAX_SOURCE_UPLOAD_BYTES: usize = MAX_PROVIDER_KEY_BYTES + 1 + MAX_COPY_PROXY_BYTES;

/// Check the key of a static Hosted source, not a client API key.
pub fn valid_source_provider_key(key: &[u8]) -> bool {
    (1..=MAX_PROVIDER_KEY_BYTES).contains(&key.len()) && key.iter().all(u8::is_ascii_graphic)
}

/// Split the approved upload without trimming or interpreting the proxy field.
pub fn split_source_upload(body: &[u8]) -> Option<(&str, Option<&str>)> {
    let (provider, proxy) = std::str::from_utf8(body).ok()?.split_once('\n')?;
    Some((provider, (!proxy.is_empty()).then_some(proxy)))
}

pub(super) fn append_source_upload(body: &mut Vec<u8>, provider: &str, proxy: Option<&str>) {
    body.extend_from_slice(provider.as_bytes());
    body.push(b'\n');
    body.extend_from_slice(proxy.unwrap_or_default().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_key_requires_nonempty_bounded_graphic_ascii() {
        assert!(valid_source_provider_key(b"synthetic-key+/="));
        assert!(valid_source_provider_key(&[b'k'; MAX_PROVIDER_KEY_BYTES]));
        assert!(!valid_source_provider_key(
            &[b'k'; MAX_PROVIDER_KEY_BYTES + 1]
        ));
        for bad in [b"".as_slice(), b" ", b"key\r\n", b"\x00", b"\xff"] {
            assert!(!valid_source_provider_key(bad));
        }
    }

    #[test]
    fn upload_framing_keeps_the_signed_bytes() {
        for (proxy, frame) in [
            (None, b"key\n".as_slice()),
            (Some("saved:example"), b"key\nsaved:example"),
            (Some(" proxy\n"), b"key\n proxy\n"),
        ] {
            let mut body = Vec::new();
            append_source_upload(&mut body, "key", proxy);
            assert_eq!(body, frame);
            assert_eq!(split_source_upload(&body), Some(("key", proxy)));
        }
        assert_eq!(split_source_upload(b"key"), None);
        assert_eq!(split_source_upload(b"key\n\xff"), None);
    }
}
