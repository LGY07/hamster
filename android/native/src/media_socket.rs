//! Application receive headroom for bursty, highly fragmented video frames.
use rat_backend::io::{AsyncNetTimer, AsyncNetUdpSocket};
use rat_core::io::{BufResult, IoBuf, IoBufMut, UdpSocket};
use std::{io, net::SocketAddr};

pub struct MediaUdpSocket(AsyncNetUdpSocket);
impl UdpSocket for MediaUdpSocket {
    type Timer = AsyncNetTimer;
    async fn bind(address: SocketAddr) -> io::Result<Self> {
        let socket = AsyncNetUdpSocket::bind(address).await?;
        // This is capacity, not a playout buffer: recv drains immediately and the
        // existing reassembly deadlines still discard stale frames. OS limits may
        // clamp the request; failure must not prevent connecting on other devices.
        let _ = socket2::SockRef::from(&socket.0).set_recv_buffer_size(4 * 1024 * 1024);
        Ok(Self(socket))
    }
    async fn connect(&self, peer: SocketAddr) -> io::Result<()> {
        UdpSocket::connect(&self.0, peer).await
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        UdpSocket::local_addr(&self.0)
    }
    fn peer_addr(&self) -> io::Result<SocketAddr> {
        UdpSocket::peer_addr(&self.0)
    }
    async fn send<B: IoBuf>(&self, buffer: B) -> BufResult<usize, B> {
        UdpSocket::send(&self.0, buffer).await
    }
    async fn send_to<B: IoBuf>(&self, buffer: B, peer: SocketAddr) -> BufResult<usize, B> {
        UdpSocket::send_to(&self.0, buffer, peer).await
    }
    async fn recv<B: IoBufMut>(&self, buffer: B) -> BufResult<usize, B> {
        UdpSocket::recv(&self.0, buffer).await
    }
    async fn recv_from<B: IoBufMut>(&self, buffer: B) -> BufResult<(usize, SocketAddr), B> {
        UdpSocket::recv_from(&self.0, buffer).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::io::Timer;
    use std::time::Duration;

    #[test]
    fn queued_video_burst_preserves_every_datagram() {
        futures_lite::future::block_on(async {
            let receiver = MediaUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let address = receiver.local_addr().unwrap();
            // Queue more than the tablet's default 224 KiB before consuming it.
            for index in 0..512_u16 {
                let mut data = [0_u8; 1000];
                data[..2].copy_from_slice(&index.to_le_bytes());
                assert_eq!(sender.send_to(&data, address).unwrap(), data.len());
            }
            let mut seen = [false; 512];
            AsyncNetTimer::timeout(Duration::from_secs(2), async {
                for _ in 0..512 {
                    let BufResult(result, data) = receiver.recv([0_u8; 1000]).await;
                    assert_eq!(result.unwrap(), data.len());
                    let index = u16::from_le_bytes([data[0], data[1]]) as usize;
                    assert!(!seen[index]);
                    seen[index] = true;
                }
            })
            .await
            .unwrap();
            assert!(seen.into_iter().all(|received| received));
        });
    }
}
