//! Headless host policy, platform integration and rat-session orchestration.
pub mod backend;
pub mod config;
pub mod daemon;
mod discovery;
pub mod service;
pub mod usb_driver;

pub use rat_core::{Error, Result};

/// UDP/timer runtime with its internal blocking pool disabled.
/// Blocking work must use the workspace's shared blocking executor.
/// Compio filesystem/DNS/Asyncify operations are intentionally unavailable here.
pub fn runtime() -> std::io::Result<compio::runtime::Runtime> {
    let mut proactor = compio::driver::ProactorBuilder::new();
    proactor.thread_pool_limit(0);
    compio::runtime::Runtime::builder()
        .with_proactor(proactor)
        .build()
}

pub(crate) fn worker_task<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> blocking::Task<std::thread::Result<T>> {
    blocking::unblock(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)))
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use rat_backend::io::{CompioUdpSocket, UdpSocket};
    #[test]
    fn udp_timers_and_shared_workers_run_with_compio_pool_disabled() {
        runtime().unwrap().block_on(async {
            let sender = CompioUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let receiver = CompioUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            sender
                .connect(receiver.local_addr().unwrap())
                .await
                .unwrap();
            let rat_core::io::BufResult(result, _) = sender.send(vec![42u8]).await;
            assert_eq!(result.unwrap(), 1);
            let rat_core::io::BufResult(result, bytes) = receiver.recv_from(vec![0u8; 8]).await;
            assert_eq!(result.unwrap().0, 1);
            assert_eq!(bytes[0], 42);
            compio::time::sleep(std::time::Duration::from_millis(1)).await;
            assert_eq!(worker_task(|| 7).await.unwrap(), 7);
            assert!(worker_task(|| panic!("worker failure")).await.is_err());
        });
    }
}
