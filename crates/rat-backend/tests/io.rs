#![cfg(any(feature = "async-net", feature = "tokio", feature = "compio"))]
use rat_backend::io::{BufResult, IoBuf, Timer, UdpSocket};
use std::{
    cell::Cell,
    io::ErrorKind,
    time::{Duration, Instant},
};

async fn contract<U: UdpSocket>() {
    let a = U::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let b = U::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let payload = bytes::Bytes::from_static(&[7, 8, 9]);
    let pointer = payload.as_ptr();
    let BufResult(result, payload) = a.send(payload).await;
    assert!(result.is_err()); // Unconnected UDP send must still return its buffer.
    assert_eq!(payload.as_ptr(), pointer);
    assert_eq!(payload.as_ref(), [7, 8, 9]);
    let address = a.local_addr().unwrap();
    a.send_to(payload, b.local_addr().unwrap()).await.0.unwrap();
    // Empty BytesMut with spare capacity works with all three runtimes.
    let buffer = bytes::BytesMut::with_capacity(64);
    let pointer = buffer.as_ptr();
    let ((n, peer), buffer) = b.recv_from(buffer).await.unwrap();
    assert_eq!(peer, address);
    assert_eq!(n, 3);
    assert_eq!(&buffer.as_init()[..n], [7, 8, 9]);
    assert_eq!(buffer.as_ptr(), pointer);
    a.connect(b.local_addr().unwrap()).await.unwrap();
    b.connect(address).await.unwrap();
    assert_eq!(a.peer_addr().unwrap(), b.local_addr().unwrap());
    assert_eq!(a.send([42]).await.0.unwrap(), 1);
    let (n, buffer) = b.recv(buffer).await.unwrap();
    assert_eq!(n, 1);
    assert_eq!(&buffer.as_init()[..n], [42]);
    // A zero-byte datagram is valid, and is not an EOF.
    a.send(Vec::<u8>::new()).await.0.unwrap();
    assert_eq!(b.recv([0; 8]).await.0.unwrap(), 0);

    // Timeout with no peer must yield to a second task on the same thread.
    let progressed = Cell::new(false);
    let started = Instant::now();
    futures_lite::future::zip(
        async {
            let result = U::Timer::timeout(
                Duration::from_millis(50),
                b.recv(bytes::BytesMut::with_capacity(8)),
            )
            .await;
            assert!(matches!(result, Err(e) if e.kind() == ErrorKind::TimedOut));
            assert!(progressed.get(), "UDP receive blocked the executor");
        },
        async {
            U::Timer::sleep(Duration::from_millis(1)).await;
            progressed.set(true);
        },
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(feature = "async-net")]
#[test]
fn async_net_buffer_and_timeout_contract() {
    futures_lite::future::block_on(contract::<rat_backend::io::AsyncNetUdpSocket>());
}
#[cfg(feature = "tokio")]
#[test]
fn tokio_buffer_and_timeout_contract() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(contract::<rat_backend::io::TokioUdpSocket>());
}
#[cfg(feature = "compio")]
#[test]
fn compio_buffer_and_timeout_contract() {
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(contract::<rat_backend::io::CompioUdpSocket>());
}
