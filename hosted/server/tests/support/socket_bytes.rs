use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[derive(Clone, Default)]
pub(super) struct BytesTransferred {
    read: Arc<AtomicUsize>,
    written: Arc<AtomicUsize>,
}

impl BytesTransferred {
    pub(super) fn wrap<T>(&self, io: T) -> SocketBytes<T> {
        SocketBytes {
            io,
            bytes: self.clone(),
        }
    }

    pub(super) fn read(&self) -> usize {
        self.read.load(Relaxed)
    }

    pub(super) fn written(&self) -> usize {
        self.written.load(Relaxed)
    }
}

pub(super) struct SocketBytes<T> {
    io: T,
    bytes: BytesTransferred,
}

impl<T: AsyncRead + Unpin> AsyncRead for SocketBytes<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, buf))?;
        self.bytes
            .read
            .fetch_add(buf.filled().len() - before, Relaxed);
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for SocketBytes<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = ready!(Pin::new(&mut self.io).poll_write(cx, buf))?;
        self.bytes.written.fetch_add(written, Relaxed);
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

pub(super) struct MeteredListener<L>(pub L, pub BytesTransferred);

impl<L: axum::serve::Listener> axum::serve::Listener for MeteredListener<L> {
    type Io = SocketBytes<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = self.0.accept().await;
        (self.1.wrap(io), addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.0.local_addr()
    }
}
