use crate::bounded_read;
use crate::catalog_io::{self, CatalogIoError};
use crate::scheduler::refresh::http::{HttpClass, management_http_gate};
use flate2::bufread::MultiGzDecoder;
use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde_json::Value;
use std::time::Duration;

const GZIP: &str = "gzip";

pub(crate) fn client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        // Keep both byte limits independent of unified reqwest features.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .build()
}

pub(crate) fn conditional_get(
    client: &Client,
    url: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> RequestBuilder {
    let mut request = client.get(url);
    for (name, value) in [
        (header::IF_NONE_MATCH, etag),
        (header::IF_MODIFIED_SINCE, last_modified),
    ] {
        if let Some(value) = value {
            request = request.header(name, value);
        }
    }
    request
}

#[derive(Debug)]
pub(crate) enum DownloadError {
    Io(CatalogIoError),
    HttpStatus(u16),
    InvalidEncoding,
}

/// `None` is a 304 with no replacement payload; callers must have a cached body.
pub(crate) async fn download(
    client: &Client,
    request: RequestBuilder,
    max_bytes: usize,
) -> Result<(Option<Value>, header::HeaderMap), DownloadError> {
    let (response, permit) = management_http_gate()
        .send(
            client,
            request.header(header::ACCEPT_ENCODING, GZIP),
            HttpClass::Ordinary,
        )
        .await
        .map_err(|_| DownloadError::Io(CatalogIoError::Network))?;
    let headers = response.headers().clone();
    match response.status() {
        StatusCode::NOT_MODIFIED => Ok((None, headers)),
        StatusCode::OK => {
            let gzip = is_gzip(&headers)?;
            let bytes = catalog_io::response_bytes(response, max_bytes)
                .await
                .map_err(DownloadError::Io)?;
            let payload = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                parse_payload(bytes, gzip, max_bytes)
            })
            .await
            .map_err(|_| DownloadError::Io(CatalogIoError::Io))??;
            Ok((Some(payload), headers))
        }
        status => Err(DownloadError::HttpStatus(status.as_u16())),
    }
}

fn parse_payload(bytes: Vec<u8>, gzip: bool, max_bytes: usize) -> Result<Value, DownloadError> {
    let bytes = if gzip {
        bounded_read::read_bytes(MultiGzDecoder::new(bytes.as_slice()), max_bytes as u64).map_err(
            |error| match error {
                bounded_read::Error::TooLarge => DownloadError::Io(CatalogIoError::TooLarge),
                bounded_read::Error::Io(_) => DownloadError::InvalidEncoding,
            },
        )?
    } else {
        bytes
    };
    serde_json::from_slice(&bytes).map_err(|_| DownloadError::Io(CatalogIoError::InvalidJson))
}

fn is_gzip(headers: &header::HeaderMap) -> Result<bool, DownloadError> {
    let encodings = headers.get_all(header::CONTENT_ENCODING);
    let mut values = encodings.iter();
    let Some(encoding) = values.next() else {
        return Ok(false);
    };
    if values.next().is_some() {
        return Err(DownloadError::InvalidEncoding);
    }
    let encoding = encoding.as_bytes().trim_ascii();
    if encoding.eq_ignore_ascii_case(GZIP.as_bytes()) {
        Ok(true)
    } else if encoding.eq_ignore_ascii_case(b"identity") {
        Ok(false)
    } else {
        Err(DownloadError::InvalidEncoding)
    }
}

pub(crate) fn update_validators(
    headers: &header::HeaderMap,
    etag: &mut Option<String>,
    last_modified: &mut Option<String>,
) {
    for (name, target) in [(header::ETAG, etag), (header::LAST_MODIFIED, last_modified)] {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            *target = Some(value.into());
        }
    }
}

#[cfg(test)]
mod tests;
