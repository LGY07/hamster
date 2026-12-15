use crate::{Result, VideoCapture};
use rat_core::protocol::VideoFormat;
#[derive(Default)]
pub struct WaylandCapture(Option<super::portal::Capture>);
impl VideoCapture for WaylandCapture {
    async fn prepare(&mut self) -> Result<()> {
        if self.0.is_none() {
            self.0 = Some(super::portal::Capture::start().await?);
        }
        Ok(())
    }
    async fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        if self.0.is_none() {
            self.0 = Some(super::portal::Capture::start().await?);
        }
        self.0
            .as_mut()
            .expect("initialized portal capture")
            .pixels(format)
            .await
    }
}
