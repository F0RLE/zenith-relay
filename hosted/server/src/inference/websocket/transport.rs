use crate::auth::browser;
use axum::{
    extract::{FromRequestParts, Request},
    http::{HeaderValue, Method, Version, header, request::Parts},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::LazyLock;
use yawc::{DeflatePool, IncomingUpgrade, Options};
use zenith_relay_core::{
    gateway::hosted::{HOSTED_TEXT_BODY_BYTES, HOSTED_WEBSOCKET_COMPRESSION_THRESHOLD},
    has_websocket_upgrade_headers, supports_websocket_deflate_offer,
};

static COMPRESSION: LazyLock<DeflatePool> = LazyLock::new(|| DeflatePool::new(8));

pub(super) async fn upgrade(req: Request) -> Option<(Parts, IncomingUpgrade, Options)> {
    let (mut parts, _) = req.into_parts();
    let headers = &mut parts.headers;
    if parts.method != Method::GET
        || parts.version != Version::HTTP_11
        || !has_websocket_upgrade_headers(headers)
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
    if supports_websocket_deflate_offer(headers) {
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
