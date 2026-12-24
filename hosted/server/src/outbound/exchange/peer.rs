use super::*;
use crate::outbound::pressure::Transfer;
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::Empty;
use hyper::body::Bytes;
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{io::ReadBuf, net::TcpStream};
use zeroize::Zeroizing;

pub(super) struct Proxy {
    pin: ProxyPin,
    auth: Option<header::HeaderValue>,
}

impl Proxy {
    pub(super) fn verified(pin: &ProxyPin, raw: &str, revision: i64) -> Option<Self> {
        let url = zenith_relay_core::proxy::parse_proxy_url(raw).ok()?;
        if pin.revision != revision
            || url.scheme() != "https"
            || url.domain()? != pin.host
            || url.port()? != pin.port
        {
            return None;
        }
        let auth = if zenith_relay_core::url_has_userinfo(&url) {
            let decode = |s: &str| percent_encoding::percent_decode_str(s).collect::<Vec<_>>();
            let mut bytes = Zeroizing::new(decode(url.username()));
            if bytes.contains(&b':') {
                return None;
            }
            bytes.push(b':');
            bytes.extend(decode(url.password().unwrap_or_default()));
            let mut encoded = Zeroizing::new("Basic ".to_owned());
            STANDARD.encode_string(&*bytes, &mut encoded);
            let mut value = header::HeaderValue::from_str(&encoded).ok()?;
            value.set_sensitive(true);
            Some(value)
        } else {
            None
        };
        Some(Self {
            pin: pin.clone(),
            auth,
        })
    }
}

impl Exchange {
    pub(super) async fn through_proxy(
        &self,
        proxy: &Proxy,
        phases: &mut Measurement,
    ) -> io::Result<Pipe> {
        let start = Instant::now();
        let stream = TcpStream::connect((proxy.pin.ipv4, proxy.pin.port)).await?;
        stream.set_nodelay(true)?;
        let secure = self.secure(&proxy.pin.host, Box::new(stream)).await?;
        phases.connect = Some(start.elapsed());
        let start = Instant::now();
        let (mut tx, driver) = http1::handshake(TokioIo::new(secure))
            .await
            .map_err(io::Error::other)?;
        let _driver = Driver(tokio::spawn(async move {
            let _ = driver.with_upgrades().await;
        }));
        // Proxy DNS must not choose a different supplier. Inner TLS still
        // verifies the original supplier hostname.
        let target = format!("{}:443", self.pin);
        let mut req = Request::builder()
            .method("CONNECT")
            .uri(&target)
            .header(header::HOST, &target);
        if let Some(auth) = &proxy.auth {
            req = req.header(header::PROXY_AUTHORIZATION, auth.clone());
        }
        let response = tx
            .send_request(req.body(Empty::<Bytes>::new()).map_err(io::Error::other)?)
            .await
            .map_err(io::Error::other)?;
        if response.status() != hyper::StatusCode::OK {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let pipe = hyper::upgrade::on(response)
            .await
            .map_err(io::Error::other)?;
        phases.tunnel = Some(start.elapsed());
        Ok(Box::new(TokioIo::new(pipe)))
    }
}

pub(super) struct Meter {
    inner: Pipe,
    up: Transfer,
    down: Transfer,
    votes: [u16; 2],
    route: Route,
}

impl Meter {
    pub(super) fn new(inner: Pipe, route: Route) -> Self {
        Self {
            inner,
            votes: [route.occupancy(); 2],
            route,
            up: Transfer::default(),
            down: Transfer::default(),
        }
    }
}

impl AsyncRead for Meter {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.inner).poll_read(cx, buf);
        if buf.filled().len() > before
            && let Some(bps) = self.down.push(buf.filled().len() - before)
        {
            let occupied = std::mem::take(&mut self.votes[0]);
            self.route.rate(false, bps, occupied);
        }
        result
    }
}

impl AsyncWrite for Meter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = result
            && n > 0
            && let Some(bps) = self.up.push(n)
        {
            let occupied = std::mem::take(&mut self.votes[1]);
            self.route.rate(true, bps, occupied);
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
