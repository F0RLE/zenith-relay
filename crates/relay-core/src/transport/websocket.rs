use super::headers::{connection_option, single_header};
use reqwest::header::{CONNECTION, HeaderMap};

/// The shared header portion of an HTTP/1.1 WebSocket upgrade in either direction.
pub fn has_websocket_upgrade_headers(headers: &HeaderMap) -> bool {
    single_header(headers, "upgrade")
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && headers
            .get_all(CONNECTION)
            .iter()
            .any(|value| value.to_str().is_ok() && connection_option(value, "upgrade"))
}

#[derive(Clone, Copy)]
pub(crate) enum DeflateMessage {
    ClientOffer,
    ServerReply,
}

pub(crate) struct DeflateExtension {
    pub(crate) server_no_context_takeover: bool,
}

/// Accept a single client offer that does not constrain the server's window.
pub fn supports_websocket_deflate_offer(headers: &HeaderMap) -> bool {
    matches!(
        read_deflate_extension(headers, DeflateMessage::ClientOffer),
        Ok(Some(_))
    )
}

/// Relay accepts a single extension. In replies, only the server may
/// announce a smaller window because Relay never offers a client window.
pub(crate) fn read_deflate_extension(
    headers: &HeaderMap,
    message: DeflateMessage,
) -> Result<Option<DeflateExtension>, ()> {
    const HEADER: &str = "sec-websocket-extensions";
    if !headers.contains_key(HEADER) {
        return Ok(None);
    }
    let value = single_header(headers, HEADER)
        .ok_or(())?
        .to_str()
        .map_err(|_| ())?;
    let mut params = value.split(';').map(trim);
    if params.next() != Some("permessage-deflate") {
        return Err(());
    }
    let window_name = match message {
        DeflateMessage::ClientOffer => "client_max_window_bits",
        DeflateMessage::ServerReply => "server_max_window_bits",
    };
    let mut client_reset = false;
    let mut server_reset = false;
    let mut window = false;
    for param in params {
        let seen = match param.split_once('=') {
            None if param == "client_no_context_takeover" => &mut client_reset,
            None if param == "server_no_context_takeover" => &mut server_reset,
            None if matches!(message, DeflateMessage::ClientOffer) && param == window_name => {
                &mut window
            }
            Some((name, value)) if trim(name) == window_name && valid_window(value) => &mut window,
            _ => return Err(()),
        };
        if std::mem::replace(seen, true) {
            return Err(());
        }
    }
    Ok(Some(DeflateExtension {
        server_no_context_takeover: server_reset,
    }))
}

fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t'])
}

fn valid_window(value: &str) -> bool {
    let value = trim(value);
    let value = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    matches!(value, "8" | "9" | "10" | "11" | "12" | "13" | "14" | "15")
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn upgrade_requires_a_whole_connection_option_and_single_websocket_protocol() {
        let mut headers = HeaderMap::new();
        headers.insert("upgrade", HeaderValue::from_static("WebSocket"));
        headers.append(CONNECTION, HeaderValue::from_static("keep-alive, upgrades"));
        headers.append(
            CONNECTION,
            HeaderValue::from_bytes(b"\x80, upgrade").unwrap(),
        );
        assert!(!has_websocket_upgrade_headers(&headers));
        headers.append(CONNECTION, HeaderValue::from_static("keep-alive, UpGrAdE"));
        assert!(has_websocket_upgrade_headers(&headers));
        headers.append("upgrade", HeaderValue::from_static("websocket"));
        assert!(!has_websocket_upgrade_headers(&headers));
    }

    #[test]
    fn deflate_uses_distinct_window_parameters_for_offers_and_replies() {
        let mut headers = HeaderMap::new();
        for (value, on_offer, on_reply) in [
            ("permessage-deflate", true, true),
            ("permessage-deflate; client_max_window_bits", true, false),
            (
                "permessage-deflate; client_max_window_bits = \"12\"; server_no_context_takeover",
                true,
                false,
            ),
            ("permessage-deflate; server_max_window_bits=12", false, true),
            ("permessage-deflate; server_max_window_bits", false, false),
            (
                "permessage-deflate; client_max_window_bits=\"07\"",
                false,
                false,
            ),
            (
                "permessage-deflate; client_max_window_bits; client_max_window_bits=10",
                false,
                false,
            ),
            (
                "permessage-deflate; client_no_context_takeover; client_no_context_takeover",
                false,
                false,
            ),
            (
                "permessage-deflate; server_no_context_takeover=1",
                false,
                false,
            ),
            ("permessage-deflate; unknown", false, false),
            ("permessage-deflate, other", false, false),
        ] {
            headers.insert("sec-websocket-extensions", HeaderValue::from_static(value));
            assert_eq!(
                supports_websocket_deflate_offer(&headers),
                on_offer,
                "{value}"
            );
            assert_eq!(
                read_deflate_extension(&headers, DeflateMessage::ServerReply).is_ok(),
                on_reply,
                "{value}"
            );
        }
    }

    #[test]
    fn deflate_distinguishes_absence_from_repeated_or_opaque_fields() {
        let mut headers = HeaderMap::new();
        let read_reply =
            |headers: &HeaderMap| read_deflate_extension(headers, DeflateMessage::ServerReply);
        assert!(!supports_websocket_deflate_offer(&headers));
        assert!(matches!(read_reply(&headers), Ok(None)));

        let name = "sec-websocket-extensions";
        let deflate = HeaderValue::from_static("permessage-deflate");
        headers.append(name, deflate.clone());
        headers.append(name, deflate);
        assert!(!supports_websocket_deflate_offer(&headers));
        assert!(read_reply(&headers).is_err());

        headers.insert(
            name,
            HeaderValue::from_bytes(b"permessage-deflate;\x80").unwrap(),
        );
        assert!(!supports_websocket_deflate_offer(&headers));
        assert!(read_reply(&headers).is_err());
    }
}
