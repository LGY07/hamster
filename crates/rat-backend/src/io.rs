//! Runtime adapters for rat-core's owned-buffer UDP contracts.
pub use rat_core::io::*;
#[cfg(any(feature = "async-net", feature = "tokio", feature = "compio"))]
use std::{io, net::SocketAddr, time::Duration};

#[cfg(any(feature = "async-net", feature = "tokio"))]
macro_rules! socket_wrapper {
    ($name:ident, $inner:ty) => {
        pub struct $name(pub $inner);
        impl $name {
            pub async fn bind(address: SocketAddr) -> io::Result<Self> {
                <$inner>::bind(address).await.map(Self)
            }
        }
        impl std::ops::Deref for $name {
            type Target = $inner;
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }
        impl From<$inner> for $name {
            fn from(socket: $inner) -> Self {
                Self(socket)
            }
        }
    };
}
#[cfg(feature = "async-net")]
socket_wrapper!(AsyncNetUdpSocket, ::async_net::UdpSocket);
#[cfg(feature = "compio")]
type CompioReceive =
    std::pin::Pin<Box<dyn std::future::Future<Output = BufResult<(usize, SocketAddr), Vec<u8>>>>>;
/// Retains an owned receive across cancellation (including pacing deadlines).
#[cfg(feature = "compio")]
pub struct CompioUdpSocket {
    socket: std::rc::Rc<::compio::net::UdpSocket>,
    receive: std::cell::RefCell<Option<CompioReceive>>,
    buffer: std::cell::RefCell<Vec<u8>>,
}
#[cfg(feature = "compio")]
impl CompioUdpSocket {
    pub async fn bind(address: SocketAddr) -> io::Result<Self> {
        Ok(::compio::net::UdpSocket::bind(address).await?.into())
    }
}
#[cfg(feature = "compio")]
impl From<::compio::net::UdpSocket> for CompioUdpSocket {
    fn from(socket: ::compio::net::UdpSocket) -> Self {
        Self {
            socket: std::rc::Rc::new(socket),
            receive: Default::default(),
            buffer: std::cell::RefCell::new(vec![0; 65536]),
        }
    }
}
#[cfg(feature = "compio")]
impl std::ops::Deref for CompioUdpSocket {
    type Target = ::compio::net::UdpSocket;
    fn deref(&self) -> &Self::Target {
        &self.socket
    }
}
#[cfg(feature = "tokio")]
socket_wrapper!(TokioUdpSocket, ::tokio::net::UdpSocket);

#[cfg(feature = "compio")]
pub struct CompioTimer;
#[cfg(feature = "compio")]
impl Timer for CompioTimer {
    async fn sleep(duration: Duration) {
        ::compio::time::sleep(duration).await;
    }
}
#[cfg(feature = "async-net")]
pub struct AsyncNetTimer;
#[cfg(feature = "async-net")]
impl Timer for AsyncNetTimer {
    async fn sleep(duration: Duration) {
        ::async_io::Timer::after(duration).await;
    }
}
#[cfg(feature = "tokio")]
pub struct TokioTimer;
#[cfg(feature = "tokio")]
impl Timer for TokioTimer {
    async fn sleep(duration: Duration) {
        ::tokio::time::sleep(duration).await;
    }
}

#[cfg(feature = "compio")]
impl UdpSocket for CompioUdpSocket {
    type Timer = CompioTimer;
    async fn bind(address: SocketAddr) -> io::Result<Self> {
        Self::bind(address).await
    }
    async fn connect(&self, peer: SocketAddr) -> io::Result<()> {
        self.socket.connect(peer).await
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.socket.peer_addr()
    }
    async fn send<B: IoBuf>(&self, buffer: B) -> BufResult<usize, B> {
        self.socket.send(buffer).await
    }
    async fn send_to<B: IoBuf>(&self, buffer: B, peer: SocketAddr) -> BufResult<usize, B> {
        self.socket.send_to(buffer, peer).await
    }
    async fn recv<B: IoBufMut>(&self, buffer: B) -> BufResult<usize, B> {
        let BufResult(result, buffer) = <Self as UdpSocket>::recv_from(self, buffer).await;
        BufResult(result.map(|(n, _)| n), buffer)
    }
    #[allow(unsafe_code)]
    async fn recv_from<B: IoBufMut>(&self, mut buffer: B) -> BufResult<(usize, SocketAddr), B> {
        let BufResult(result, bytes) = std::future::poll_fn(|cx| {
            let mut pending = self.receive.borrow_mut();
            if pending.is_none() {
                let socket = self.socket.clone();
                let mut bytes = std::mem::take(&mut *self.buffer.borrow_mut());
                bytes.resize(65536, 0);
                *pending = Some(Box::pin(async move { socket.recv_from(bytes).await }));
            }
            let polled = pending.as_mut().unwrap().as_mut().poll(cx);
            if polled.is_ready() {
                *pending = None;
            }
            polled
        })
        .await;
        let result = result.and_then(|(n, peer)| {
            let target = buffer.ensure_init();
            if n > target.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            target[..n].copy_from_slice(&bytes[..n]);
            // SAFETY: ensure_init initialized the capacity and n was checked against it.
            unsafe {
                buffer.advance_to(n);
            }
            Ok((n, peer))
        });
        *self.buffer.borrow_mut() = bytes;
        BufResult(result, buffer)
    }
}

// Readiness sockets borrow initialized slices. Initialize spare capacity once per
// operation and expose the received prefix through SetLen, without copying payloads.
#[cfg(any(feature = "async-net", feature = "tokio"))]
macro_rules! readiness_socket {
    ($socket:ty, $timer:ty) => {
        impl UdpSocket for $socket {
            type Timer = $timer;
            async fn bind(address: SocketAddr) -> io::Result<Self> {
                Self::bind(address).await
            }
            async fn connect(&self, peer: SocketAddr) -> io::Result<()> {
                self.0.connect(peer).await
            }
            fn local_addr(&self) -> io::Result<SocketAddr> {
                self.0.local_addr()
            }
            fn peer_addr(&self) -> io::Result<SocketAddr> {
                self.0.peer_addr()
            }
            async fn send<B: IoBuf>(&self, buffer: B) -> BufResult<usize, B> {
                let result = self.0.send(buffer.as_init()).await;
                BufResult(result, buffer)
            }
            async fn send_to<B: IoBuf>(&self, buffer: B, peer: SocketAddr) -> BufResult<usize, B> {
                let result = self.0.send_to(buffer.as_init(), peer).await;
                BufResult(result, buffer)
            }
            #[allow(unsafe_code)]
            async fn recv<B: IoBufMut>(&self, mut buffer: B) -> BufResult<usize, B> {
                let result = self.0.recv(buffer.ensure_init()).await;
                if let Ok(n) = result {
                    // SAFETY: ensure_init initialized the full capacity; recv returned
                    // a length within that capacity. The buffer has not moved or shrunk.
                    unsafe {
                        buffer.advance_to(n);
                    }
                }
                BufResult(result, buffer)
            }
            #[allow(unsafe_code)]
            async fn recv_from<B: IoBufMut>(
                &self,
                mut buffer: B,
            ) -> BufResult<(usize, SocketAddr), B> {
                let result = self.0.recv_from(buffer.ensure_init()).await;
                if let Ok((n, _)) = result {
                    // SAFETY: identical initialization and bounds guarantee as recv.
                    unsafe {
                        buffer.advance_to(n);
                    }
                }
                BufResult(result, buffer)
            }
        }
    };
}
#[cfg(feature = "async-net")]
readiness_socket!(AsyncNetUdpSocket, AsyncNetTimer);
#[cfg(feature = "tokio")]
readiness_socket!(TokioUdpSocket, TokioTimer);

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::{pending, ready},
        io,
        time::Duration,
    };

    #[test]
    fn operation_wins_when_both_futures_are_ready() {
        struct ReadyTimer;
        impl Timer for ReadyTimer {
            async fn sleep(_: Duration) {}
        }
        let result = futures_lite::future::block_on(ReadyTimer::timeout(Duration::ZERO, ready(42)));
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn timeout_drops_pending_operation() {
        use std::{cell::Cell, rc::Rc};
        struct DropFlag(Rc<Cell<bool>>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let dropped = Rc::new(Cell::new(false));
        let flag = DropFlag(dropped.clone());
        struct TestTimer;
        impl Timer for TestTimer {
            async fn sleep(duration: Duration) {
                async_io::Timer::after(duration).await;
            }
        }
        let result = futures_lite::future::block_on(TestTimer::timeout(
            Duration::from_millis(1),
            async move {
                let _flag = flag;
                pending::<()>().await;
            },
        ));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(dropped.get());
    }
    #[cfg(feature = "compio")]
    #[test]
    fn compio_receive_survives_cancelled_timeout_and_delivers_once() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let receiver = CompioUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let sender = CompioUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let pending = CompioTimer::timeout(
                Duration::from_millis(2),
                UdpSocket::recv_from(&receiver, vec![0; 1201]),
            )
            .await;
            assert!(pending.is_err());
            UdpSocket::send_to(
                &sender,
                vec![1, 2, 3],
                UdpSocket::local_addr(&receiver).unwrap(),
            )
            .await
            .0
            .unwrap();
            CompioTimer::sleep(Duration::from_millis(5)).await;
            let BufResult(result, bytes) = CompioTimer::timeout(
                Duration::from_secs(1),
                UdpSocket::recv_from(&receiver, vec![0; 1201]),
            )
            .await
            .unwrap();
            let (n, _) = result.unwrap();
            assert_eq!(&bytes[..n], &[1, 2, 3]);
            assert!(
                CompioTimer::timeout(
                    Duration::from_millis(2),
                    UdpSocket::recv_from(&receiver, vec![0; 1201])
                )
                .await
                .is_err()
            );
        });
    }
}
