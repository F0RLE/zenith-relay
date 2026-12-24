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

#[derive(Default)]
struct Counters {
    read: AtomicUsize,
    written: AtomicUsize,
    open: AtomicUsize,
    peak: AtomicUsize,
    accepted: AtomicUsize,
    #[cfg(feature = "statement-metrics-tests")]
    exchanges: AtomicUsize,
}

#[derive(Clone, Default)]
pub(super) struct BytesTransferred(Arc<Counters>);

impl BytesTransferred {
    pub(super) fn wrap<T>(&self, io: T) -> SocketBytes<T> {
        self.0.accepted.fetch_add(1, Relaxed);
        let open = self.0.open.fetch_add(1, Relaxed) + 1;
        self.0.peak.fetch_max(open, Relaxed);
        SocketBytes {
            io,
            counters: self.0.clone(),
            #[cfg(feature = "statement-metrics-tests")]
            awaiting_reply: false,
        }
    }

    pub(super) fn read(&self) -> usize {
        self.0.read.load(Relaxed)
    }

    pub(super) fn written(&self) -> usize {
        self.0.written.load(Relaxed)
    }

    pub(super) fn sockets(&self) -> (usize, usize) {
        (self.0.open.load(Relaxed), self.0.peak.load(Relaxed))
    }

    pub(super) fn accepted(&self) -> usize {
        self.0.accepted.load(Relaxed)
    }

    #[cfg(feature = "statement-metrics-tests")]
    pub(super) fn exchanges(&self) -> usize {
        self.0.exchanges.load(Relaxed)
    }
}

pub(super) struct SocketBytes<T> {
    io: T,
    counters: Arc<Counters>,
    #[cfg(feature = "statement-metrics-tests")]
    awaiting_reply: bool,
}

#[cfg(feature = "statement-metrics-tests")]
impl<T> SocketBytes<T> {
    pub(super) fn awaiting_reply(&self) -> bool {
        self.awaiting_reply
    }
}

impl<T> Drop for SocketBytes<T> {
    fn drop(&mut self) {
        self.counters.open.fetch_sub(1, Relaxed);
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for SocketBytes<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, buf))?;
        let read = buf.filled().len() - before;
        self.counters.read.fetch_add(read, Relaxed);
        #[cfg(feature = "statement-metrics-tests")]
        if read > 0 {
            self.awaiting_reply = true;
        }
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
        self.counters.written.fetch_add(written, Relaxed);
        #[cfg(feature = "statement-metrics-tests")]
        if written > 0 && self.awaiting_reply {
            self.awaiting_reply = false;
            self.counters.exchanges.fetch_add(1, Relaxed);
        }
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

#[test]
fn socket_peak_counts_overlapping_connections_not_clones_or_reopens() {
    let listener = BytesTransferred::default();
    let reader = listener.clone();
    assert_eq!(reader.sockets(), (0, 0));
    assert_eq!(reader.accepted(), 0);
    let first = listener.wrap(());
    let second = listener.wrap(());
    assert_eq!(reader.sockets(), (2, 2));
    drop(first);
    drop(reader.wrap(()));
    assert_eq!(listener.sockets(), (1, 2));
    drop(second);
    assert_eq!(reader.sockets(), (0, 2));
    assert_eq!(reader.accepted(), 3);
}
