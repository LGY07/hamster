//! Host adapter composition: capture lives in hamster-capture, input/USB in hamster-device.
use crate::{Error, Result};
use rat_core::backend::HostBackend;
use rat_core::protocol::AudioFormat;
use rat_core::protocol::InputEvent;
use rat_core::protocol::MediaPacket;
#[cfg(test)]
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub use hamster_capture::{AudioCapture, VideoCapture};
#[cfg(any(all(target_os = "windows", feature = "windows"), test))]
mod recovery;
/// Concrete codec composition, preserving static codec dispatch.
pub type HostVideo = rat_core::codec::Backends<
    rat_core::codec::Backends<
        rat_backend::codec::FfmpegVideo<rat_backend::codec::Hevc>,
        rat_backend::codec::FfmpegVideo<rat_backend::codec::Av1>,
    >,
    rat_backend::codec::PyroWave,
>;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod wayland;
#[cfg(all(target_os = "windows", feature = "windows"))]
pub mod windows;

#[allow(async_fn_in_trait)]
pub trait PlatformBackend: HostBackend + hamster_device::DeviceBackend {
    type Capture: VideoCapture;
    fn capture_source(&self) -> Self::Capture;
    type Video: rat_core::codec::VideoCodecBackend + 'static;
    async fn video_codecs(&self) -> Result<Self::Video>;
    type Audio: AudioCapture;
    /// Initialize the system output source before Ready.
    async fn audio_source(format: AudioFormat, epoch: std::time::Instant) -> Result<Self::Audio>;
}

#[derive(Debug)]
pub enum BackendKind {
    Windows,
    Wayland,
}

/// Select the compiled platform integration without a configuration override.
pub fn resolve() -> Result<BackendKind> {
    if cfg!(all(target_os = "windows", feature = "windows")) {
        return Ok(BackendKind::Windows);
    }
    if cfg!(all(target_os = "linux", feature = "wayland")) {
        return Ok(BackendKind::Wayland);
    }
    Err(Error::Unsupported(
        "backend unavailable: enable the platform feature".into(),
    ))
}

pub fn no_microphone(_: &AudioFormat, _: &MediaPacket) -> Result<()> {
    Err(Error::Unsupported(
        "microphone playback is unavailable".into(),
    ))
}
pub fn unsupported_input(event: &InputEvent) -> Error {
    let _ = event;
    Error::Unsupported("input event is unsupported by this backend".into())
}

#[cfg(test)]
struct CancelCommand(Arc<AtomicBool>);
#[cfg(test)]
impl Drop for CancelCommand {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Wait on the shared blocking pool. Drop or timeout kills and reaps the helper.
/// stdin and stdout are pumped concurrently so a full pipe cannot deadlock the worker.
#[cfg(test)]
pub async fn output(
    mut command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW.
    }
    let cancel = CancelCommand(Arc::new(AtomicBool::new(false)));
    let cancelled = cancel.0.clone();
    let result = crate::worker_task(move || {
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take()
            .ok_or_else(|| Error::Backend("platform helper stdout missing".into()))?;
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || {
                if let (Some(mut stdin), Some(input)) = (stdin, input) { stdin.write_all(&input)?; }
                Ok::<(), std::io::Error>(())
            });
            let reader = scope.spawn(move || {
                let mut bytes = Vec::new();
                let mut stdout = stdout;
                stdout.read_to_end(&mut bytes)?;
                Ok::<_, std::io::Error>(bytes)
            });
            let deadline = Instant::now() + timeout;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) if !cancelled.load(Ordering::Acquire) && Instant::now() < deadline =>
                        std::thread::sleep(Duration::from_millis(5)),
                    result => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(result.err().map(Error::Io).unwrap_or_else(||
                            Error::Backend("platform helper cancelled or timed out".into())));
                    }
                }
            };
            let written = writer.join().map_err(|_| Error::Backend("helper writer failed".into()))?;
            let bytes = reader.join().map_err(|_| Error::Backend("helper reader failed".into()))?;
            if !status?.success() {
                return Err(Error::Backend(
                    "platform helper exited unsuccessfully; check desktop permissions and dependencies".into()));
            }
            written?;
            Ok(bytes?)
        })
    }).await.map_err(|_| Error::Backend("platform helper worker failed".into()))?;
    drop(cancel);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_process_fixture() {
        if std::env::var_os("WHEEL_TEST_HELPER_SLEEP").is_some() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }
    #[test]
    fn compio_helper_timeout_kills_and_reaps_process() {
        crate::runtime().unwrap().block_on(async {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "backend::tests::child_process_fixture"])
                .env("WHEEL_TEST_HELPER_SLEEP", "1");
            let start = Instant::now();
            let error = output(command, None, Duration::from_millis(100))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("timed out"));
            assert!(start.elapsed() < Duration::from_secs(5));
        });
    }
}
