//! Completion-style UDP I/O with owned buffers and static dispatch.
//!
//! No executor is selected by default. Enable `compio`, `async-net` or `tokio`,
//! or implement [`UdpSocket`] and [`Timer`] for your own backend.
pub use compio_buf::{BufResult, IoBuf, IoBufMut};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

/// The timer associated with a socket backend. Must yield rather than block.
#[allow(async_fn_in_trait)]
pub trait Timer {
    async fn sleep(duration: Duration);

    /// Race an operation against this backend's timer. The operation wins ties.
    fn timeout<F: Future>(duration: Duration, future: F) -> Timeout<F, impl Future<Output = ()>> {
        Timeout {
            future,
            timer: Self::sleep(duration),
        }
    }
}

/// An asynchronous UDP socket. Methods use compio's owned-buffer convention.
///
/// Receive writes from offset zero, using the entire buffer capacity. On success,
/// only `as_init()[..n]` is the received datagram; the buffer may retain a longer
/// initialized length. Errors also return the buffer. No `Send`/`Sync` is required.
/// Dropping an I/O future cancels observation of its result; a datagram may already
/// have been consumed/sent. Backends must keep in-flight buffers memory-safe.
#[allow(async_fn_in_trait)]
pub trait UdpSocket: Sized + 'static {
    type Timer: Timer;
    async fn bind(address: SocketAddr) -> io::Result<Self>;
    async fn connect(&self, peer: SocketAddr) -> io::Result<()>;
    fn local_addr(&self) -> io::Result<SocketAddr>;
    fn peer_addr(&self) -> io::Result<SocketAddr>;
    async fn send<B: IoBuf>(&self, buffer: B) -> BufResult<usize, B>;
    async fn send_to<B: IoBuf>(&self, buffer: B, peer: SocketAddr) -> BufResult<usize, B>;
    async fn recv<B: IoBufMut>(&self, buffer: B) -> BufResult<usize, B>;
    async fn recv_from<B: IoBufMut>(&self, buffer: B) -> BufResult<(usize, SocketAddr), B>;
}

/// An operation and its deadline, constructed by [`Timer::timeout`].
/// Dropping this future drops both operations; no allocation or Send bound is required.
#[must_use = "futures do nothing unless polled or awaited"]
pub struct Timeout<F, T> {
    future: F,
    timer: T,
}

impl<F: Future, T: Future<Output = ()>> Future for Timeout<F, T> {
    type Output = io::Result<F::Output>;

    #[allow(unsafe_code)]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: these are disjoint, structurally pinned fields. Neither is moved,
        // replaced or exposed through an unpinned reference. Timeout has no custom Drop.
        let (mut future, mut timer) = unsafe {
            let this = self.get_unchecked_mut();
            (
                Pin::new_unchecked(&mut this.future),
                Pin::new_unchecked(&mut this.timer),
            )
        };
        if let Poll::Ready(value) = future.as_mut().poll(cx) {
            return Poll::Ready(Ok(value));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    }
}
