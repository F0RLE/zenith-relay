use super::super::import_session::SecretBackend;
use super::super::oauth::OAuthPendingSession;
use super::{
    CALLBACK_PATH, OAuthFlowError, OAuthFlowErrorCode, OAuthFlowEvent, OAuthFlowEventSink,
    OAuthFlowFailureReason, OAuthFlowInner, OAuthFlowProgress, OAuthFlowStatus, PendingSnapshot,
};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use url::Url;
use zenith_relay_core::providers::partner::BrowserCallback;
use zeroize::Zeroizing;

pub(super) fn callback_success_html() -> String {
    render_callback_success_html(crate::platform::localization::current().as_ref())
}

pub(super) fn render_callback_success_html(
    presentation: Option<&crate::platform::localization::Presentation>,
) -> String {
    use crate::platform::localization::escape_html;
    let (language, direction, heading, message) = presentation.map_or(
        (
            "en",
            "ltr",
            "Account connected",
            "You can close this window now.",
        ),
        |presentation| {
            (
                presentation.language.as_str(),
                presentation.direction,
                presentation.messages.connected.as_str(),
                presentation.messages.close_window.as_str(),
            )
        },
    );
    format!(
        concat!(
            "<!doctype html><html lang=\"{}\" dir=\"{}\"><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"><title>Zenith Relay</title><style>",
            "body{{min-height:100vh;display:grid;place-items:center;box-sizing:border-box;margin:0;padding:24px;font:15px system-ui,sans-serif;background:Canvas;color:CanvasText;user-select:none;-webkit-user-select:none}}",
            "main{{width:min(100%,420px);box-sizing:border-box;padding:32px;text-align:center}}",
            "h1{{margin:0 0 8px;font-size:24px}}",
            "p{{margin:0;color:GrayText;line-height:1.5}}",
            "</style><body><main><h1>{}</h1><p>{}</p></main></body></html>",
        ),
        escape_html(language),
        escape_html(direction),
        escape_html(heading),
        escape_html(message),
    )
}

const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
pub(super) const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn run_listener<B, E>(
    inner: Arc<OAuthFlowInner<B, E>>,
    listener: TcpListener,
    snapshot: PendingSnapshot,
    started_at_ms: u64,
    mut shutdown: oneshot::Receiver<()>,
) where
    B: SecretBackend + Send + Sync + 'static,
    E: OAuthFlowEventSink,
{
    let remaining_ms = snapshot
        .pending
        .expires_at_ms()
        .saturating_sub(started_at_ms);
    let expiry = tokio::time::sleep(Duration::from_millis(remaining_ms));
    tokio::pin!(expiry);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            _ = &mut expiry => {
                let _ = inner.cleanup(&snapshot.login_id);
                inner.emit(&snapshot.login_id, OAuthFlowStatus::Expired);
                break;
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    inner.emit(&snapshot.login_id, OAuthFlowStatus::Failed);
                    break;
                };
                let progress = OAuthFlowProgress::new();
                match process_request(&inner, &snapshot, stream).await {
                    RequestOutcome::Accepted => break,
                    RequestOutcome::Rejected => {
                        inner.events.emit(OAuthFlowEvent {
                            login_id: snapshot.login_id.clone(),
                            status: OAuthFlowStatus::CallbackRejected,
                            diagnostic: Some(progress.diagnostic(Some(OAuthFlowFailureReason::CallbackInvalid))),
                        });
                    }
                    RequestOutcome::Failed => {
                        inner.emit(&snapshot.login_id, OAuthFlowStatus::Failed);
                        break;
                    }
                }
            }
        }
    }
}

enum RequestOutcome {
    Accepted,
    Rejected,
    Failed,
}

async fn process_request<B, E>(
    inner: &OAuthFlowInner<B, E>,
    snapshot: &PendingSnapshot,
    mut stream: TcpStream,
) -> RequestOutcome
where
    B: SecretBackend,
    E: OAuthFlowEventSink,
{
    let request = match read_request(&mut stream, None).await {
        Ok(request) => request,
        Err(RequestReadError::TooLarge) => {
            let _ = write_response(&mut stream, 413, "OAuth callback request is too large.").await;
            return RequestOutcome::Rejected;
        }
        Err(RequestReadError::Invalid) => {
            let _ = write_response(&mut stream, 400, "Invalid OAuth callback request.").await;
            return RequestOutcome::Rejected;
        }
        Err(RequestReadError::Io) => return RequestOutcome::Rejected,
    };
    let Ok(callback_url) = callback_url(&snapshot.pending, &request.target) else {
        let _ = write_response(&mut stream, 400, "Invalid OAuth callback request.").await;
        return RequestOutcome::Rejected;
    };
    match inner.accept_callback(&snapshot.login_id, &callback_url) {
        Ok(()) => {
            let _ = write_callback_success(&mut stream).await;
            RequestOutcome::Accepted
        }
        Err(error) if error.code == OAuthFlowErrorCode::CallbackInvalid => {
            let _ = write_response(&mut stream, 400, "Invalid OAuth callback.").await;
            RequestOutcome::Rejected
        }
        Err(error) if error.code == OAuthFlowErrorCode::AuthorizationDenied => {
            let _ = write_response(
                &mut stream,
                400,
                "ChatGPT authorization was declined. You can close this window.",
            )
            .await;
            RequestOutcome::Failed
        }
        Err(_) => {
            let _ = write_response(&mut stream, 500, "OAuth callback could not be saved.").await;
            RequestOutcome::Failed
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RequestReadError {
    Invalid,
    Io,
    TooLarge,
}

struct CallbackRequest {
    target: String,
}

async fn read_request(
    stream: &mut TcpStream,
    expected_host: Option<&str>,
) -> Result<CallbackRequest, RequestReadError> {
    let read = async {
        let mut request = Zeroizing::new(Vec::new());
        let mut buffer = Zeroizing::new([0_u8; 1024]);
        loop {
            let count = stream
                .read(&mut buffer[..])
                .await
                .map_err(|_| RequestReadError::Io)?;
            if count == 0 {
                return Err(RequestReadError::Invalid);
            }
            request.extend_from_slice(&buffer[..count]);
            if request.len() > MAX_REQUEST_HEADER_BYTES {
                return Err(RequestReadError::TooLarge);
            }
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let header = std::str::from_utf8(&request).map_err(|_| RequestReadError::Invalid)?;
        let request_line = header
            .split("\r\n")
            .next()
            .ok_or(RequestReadError::Invalid)?;
        if request_line.len() > MAX_REQUEST_LINE_BYTES {
            return Err(RequestReadError::TooLarge);
        }
        let mut parts = request_line.split(' ');
        let (Some("GET"), Some(target), Some("HTTP/1.1"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(RequestReadError::Invalid);
        };
        if !target.starts_with('/') || target.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(RequestReadError::Invalid);
        }
        if let Some(expected) = expected_host {
            let mut host = None;
            for field in header.split("\r\n").skip(1).take_while(|s| !s.is_empty()) {
                let (name, value) = field.split_once(':').ok_or(RequestReadError::Invalid)?;
                if name.trim() != name
                    || (name.eq_ignore_ascii_case("host") && host.replace(value.trim()).is_some())
                {
                    return Err(RequestReadError::Invalid);
                }
            }
            if host != Some(expected) {
                return Err(RequestReadError::Invalid);
            }
        }
        Ok(CallbackRequest {
            target: target.to_string(),
        })
    };
    tokio::time::timeout(REQUEST_READ_TIMEOUT, read)
        .await
        .map_err(|_| RequestReadError::Io)?
}

/// The owner holds the only receiver. Dropping it cancels even a partial read.
/// Never expose the verifier, return URL or issuer response to the renderer.
pub(crate) async fn partner_listener(
    callback: BrowserCallback,
    deadline: std::time::Instant,
) -> io::Result<oneshot::Receiver<Zeroizing<String>>> {
    let redirect = Url::parse(callback.redirect_uri()).map_err(io::Error::other)?;
    let port = redirect.port().ok_or(io::ErrorKind::InvalidInput)?;
    let host = match redirect.host_str() {
        Some(name @ ("127.0.0.1" | "localhost")) => format!("{name}:{port}"),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let address = (std::net::Ipv4Addr::LOCALHOST, port);
    // Let a just-cancelled attempt release this same registered port.
    let listener = match TcpListener::bind(address).await {
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            tokio::time::sleep(Duration::from_millis(40)).await;
            TcpListener::bind(address).await?
        }
        result => result?,
    };
    let (mut sender, receiver) = oneshot::channel();
    tokio::spawn(async move {
        let wait = async {
            loop {
                let (mut stream, _) = listener.accept().await.ok()?;
                let Ok(request) = read_request(&mut stream, Some(&host)).await else {
                    let _ = write_response(&mut stream, 400, "Invalid callback.").await;
                    continue;
                };
                let target = Zeroizing::new(request.target);
                let url = Zeroizing::new(format!("http://{host}{}", target.as_str()));
                if callback.accepts(&url) {
                    return Some((stream, url));
                }
                let _ = write_response(&mut stream, 400, "Invalid callback.").await;
            }
        };
        let received = tokio::select! {
            biased;
            _ = sender.closed() => return,
            _ = tokio::time::sleep_until(deadline.into()) => return,
            value = wait => value,
        };
        drop(listener);
        if let Some((mut stream, url)) = received
            && sender.send(url).is_ok()
        {
            let _ = write_response(&mut stream, 200, "Return to Zenith Relay.").await;
        }
    });
    Ok(receiver)
}

fn callback_url(pending: &OAuthPendingSession, target: &str) -> Result<String, OAuthFlowError> {
    let request_url = Url::parse(&format!("http://localhost{target}")).map_err(|_| {
        OAuthFlowError::new(
            OAuthFlowErrorCode::CallbackInvalid,
            "OAuth callback request is invalid",
        )
    })?;
    if request_url.path() != CALLBACK_PATH || request_url.fragment().is_some() {
        return Err(OAuthFlowError::new(
            OAuthFlowErrorCode::CallbackInvalid,
            "OAuth callback path is invalid",
        ));
    }
    let mut callback_url = Url::parse(pending.redirect_uri()).map_err(|_| {
        OAuthFlowError::new(
            OAuthFlowErrorCode::RecoveryRequired,
            "OAuth pending redirect requires recovery",
        )
    })?;
    callback_url.set_query(request_url.query());
    Ok(callback_url.to_string())
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    response_body: &str,
) -> io::Result<()> {
    write_http_response(stream, status, "text/plain; charset=utf-8", response_body).await
}

async fn write_callback_success(stream: &mut TcpStream) -> io::Result<()> {
    write_http_response(
        stream,
        200,
        "text/html; charset=utf-8",
        &callback_success_html(),
    )
    .await
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    response_body: &str,
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        413 => "Content Too Large",
        _ => "Internal Server Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}
