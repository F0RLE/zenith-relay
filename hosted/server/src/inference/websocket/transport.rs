use crate::auth::browser;
use axum::{
    extract::{FromRequestParts, Request},
    http::{HeaderValue, Method, Version, header, request::Parts},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::LazyLock;
use yawc::{DeflatePool, IncomingUpgrade, Options};
use zenith_relay_core::gateway::hosted::{
    HOSTED_TEXT_BODY_BYTES, HOSTED_WEBSOCKET_COMPRESSION_THRESHOLD,
};

static COMPRESSION: LazyLock<DeflatePool> = LazyLock::new(|| DeflatePool::new(8));

pub(super) async fn upgrade(req: Request) -> Option<(Parts, IncomingUpgrade, Options)> {
    let (mut parts, _) = req.into_parts();
    let headers = &mut parts.headers;
    if parts.method != Method::GET
        || parts.version != Version::HTTP_11
        || !browser::one(headers, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        || !headers.get_all(header::CONNECTION).iter().any(|value| {
            value.to_str().is_ok_and(|tokens| {
                tokens
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
            })
        })
        || browser::one(headers, "sec-websocket-version") != Some("13")
        || !browser::one(headers, "sec-websocket-key").is_some_and(|key| {
            STANDARD
                .decode_slice(key, &mut [0; 18])
                .is_ok_and(|size| size == 16)
        })
    {
        return None;
    }
    // The codec takes exclusive limits, including after decompression.
    let mut options = Options::default()
        .with_limits(HOSTED_TEXT_BODY_BYTES + 1, HOSTED_TEXT_BODY_BYTES + 1)
        .with_read_buffer_capacity(8 * 1024)
        .with_write_buffer_capacity(8 * 1024)
        .with_utf8();
    if browser::one(headers, "sec-websocket-extensions").is_some_and(valid_offer) {
        // Use only the negotiated subset. Do not echo peer window parameters.
        headers.insert(
            header::SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static("permessage-deflate"),
        );
        options = options
            .with_low_latency_compression()
            .client_no_context_takeover()
            .server_no_context_takeover()
            .with_deflate_pool(COMPRESSION.clone())
            .with_compression_threshold(HOSTED_WEBSOCKET_COMPRESSION_THRESHOLD);
    } else {
        headers.remove(header::SEC_WEBSOCKET_EXTENSIONS);
    }
    let ws = IncomingUpgrade::from_request_parts(&mut parts, &())
        .await
        .ok()?;
    Some((parts, ws, options))
}

// Accept a single offer with the default server window. The optional client
// window parameter is a hint; our decoder supports the full window.
fn valid_offer(value: &str) -> bool {
    let mut parts = value.split(';').map(|part| part.trim_matches([' ', '\t']));
    if parts.next() != Some("permessage-deflate") {
        return false;
    }
    let mut client = false;
    let mut server = false;
    let mut client_window = false;
    parts.all(|param| {
        let seen = match param {
            "client_no_context_takeover" => &mut client,
            "server_no_context_takeover" => &mut server,
            "client_max_window_bits" => &mut client_window,
            _ => {
                let Some((name, value)) = param.split_once('=') else {
                    return false;
                };
                let value = value.trim_matches([' ', '\t']);
                let value = value
                    .strip_prefix('"')
                    .and_then(|quoted| quoted.strip_suffix('"'))
                    .unwrap_or(value);
                if name.trim_end_matches([' ', '\t']) != "client_max_window_bits"
                    || !matches!(value, "8" | "9" | "10" | "11" | "12" | "13" | "14" | "15")
                {
                    return false;
                }
                &mut client_window
            }
        };
        !std::mem::replace(seen, true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_select_only_a_valid_supported_configuration() {
        for value in [
            "permessage-deflate",
            "permessage-deflate; client_max_window_bits",
            "permessage-deflate; client_max_window_bits = \"12\"; server_no_context_takeover",
        ] {
            assert!(valid_offer(value), "{value}");
        }
        for value in [
            "permessage-deflate; server_max_window_bits=12",
            "permessage-deflate; client_max_window_bits=\"07\"",
            "permessage-deflate; client_max_window_bits; client_max_window_bits=10",
            "permessage-deflate; server_no_context_takeover=1",
            "permessage-deflate; client_no_context_takeover; client_no_context_takeover",
            "permessage-deflate; unknown",
            "permessage-deflate, other",
        ] {
            assert!(!valid_offer(value), "{value}");
        }
    }
}
