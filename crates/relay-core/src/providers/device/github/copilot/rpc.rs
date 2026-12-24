use super::{PROTOCOL, UNAVAILABLE};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

const MAX_FRAME: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
struct Request<'a> {
    jsonrpc: &'static str,
    id: u8,
    method: &'static str,
    params: Params<'a>,
}

#[derive(Serialize)]
struct Params<'a> {
    #[serde(rename = "gitHubToken", skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
}

pub(super) async fn send(
    output: &mut (impl AsyncWrite + Unpin),
    id: u8,
    method: &'static str,
    token: Option<&str>,
) -> Result<(), &'static str> {
    let request = Request {
        jsonrpc: "2.0",
        id,
        method,
        params: Params { token },
    };
    let body = Zeroizing::new(serde_json::to_vec(&request).map_err(|_| PROTOCOL)?);
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    output
        .write_all(header.as_bytes())
        .await
        .map_err(|_| UNAVAILABLE)?;
    output.write_all(&body).await.map_err(|_| UNAVAILABLE)?;
    output.flush().await.map_err(|_| UNAVAILABLE)
}

#[derive(Deserialize)]
pub(super) struct Reply {
    jsonrpc: String,
    id: Option<u8>,
    method: Option<String>,
    error: Option<serde::de::IgnoredAny>,
    result: Option<Box<RawValue>>,
}

impl Reply {
    pub(super) fn decode<T: DeserializeOwned>(self) -> Option<T> {
        serde_json::from_str(self.result?.get()).ok()
    }
}

pub(super) async fn frame(
    input: &mut (impl AsyncRead + Unpin),
) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        if header.len() >= 1024 {
            return Err(PROTOCOL);
        }
        header.push(input.read_u8().await.map_err(|_| UNAVAILABLE)?);
    }
    let mut length = None;
    for line in std::str::from_utf8(&header)
        .map_err(|_| PROTOCOL)?
        .split("\r\n")
    {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(PROTOCOL)?;
        if name.eq_ignore_ascii_case("Content-Length") && length.is_none() {
            length = Some(value.trim().parse::<usize>().map_err(|_| PROTOCOL)?);
        } else if !name.eq_ignore_ascii_case("Content-Type") {
            return Err(PROTOCOL);
        }
    }
    let length = length
        .filter(|n| (1..=MAX_FRAME).contains(n))
        .ok_or(PROTOCOL)?;
    let mut body = Zeroizing::new(vec![0; length]);
    input.read_exact(&mut body).await.map_err(|_| UNAVAILABLE)?;
    Ok(body)
}

pub(super) async fn receive(
    input: &mut (impl AsyncRead + Unpin),
    id: u8,
) -> Result<Reply, &'static str> {
    for _ in 0..16 {
        let raw = frame(input).await?;
        let reply: Reply = serde_json::from_slice(&raw).map_err(|_| PROTOCOL)?;
        if reply.jsonrpc != "2.0" {
            return Err(PROTOCOL);
        }
        if reply.id.is_none()
            && reply.method.is_some()
            && reply.result.is_none()
            && reply.error.is_none()
        {
            continue;
        }
        if reply.id != Some(id)
            || reply.method.is_some()
            || reply.error.is_some() == reply.result.is_some()
        {
            return Err(PROTOCOL);
        }
        return Ok(reply);
    }
    Err(PROTOCOL)
}
