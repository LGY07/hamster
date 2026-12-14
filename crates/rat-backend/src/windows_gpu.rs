//! Stable Windows adapter identity shared by capture and hardware encoders.
use crate::{Error, Result};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory1,
};

/// A physical adapter identified by its locally unique identifier, never by vendor alone.
/// Reopening resolves the LUID again, so adapter enumeration changes cannot select another GPU.
#[derive(Clone, Debug)]
pub struct WindowsGpu {
    luid: u64,
    vendor_id: u32,
    name: String,
}

impl WindowsGpu {
    /// Physical Windows adapters available for initialization fallback.
    pub fn enumerate() -> Result<Vec<Self>> {
        let mut devices = Vec::new();
        // SAFETY: Read-only enumeration; all interfaces own their references.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(error)?;
            for index in 0.. {
                let adapter = match factory.EnumAdapters1(index) {
                    Ok(adapter) => adapter,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(error(e)),
                };
                let desc = adapter.GetDesc1().map_err(error)?;
                if desc.Flags & 2 != 0 {
                    continue;
                } // Software adapter.
                let luid = u64::from(desc.AdapterLuid.LowPart)
                    | ((desc.AdapterLuid.HighPart as u32 as u64) << 32);
                devices.push(Self::from_luid(luid)?);
            }
        }
        Ok(devices)
    }
    pub fn from_luid(luid: u64) -> Result<Self> {
        let adapter = find_adapter(luid)?;
        // SAFETY: adapter owns a live DXGI interface.
        let desc = unsafe { adapter.GetDesc1() }.map_err(error)?;
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        Ok(Self {
            luid,
            vendor_id: desc.VendorId,
            name: String::from_utf16_lossy(&desc.Description[..end]),
        })
    }

    pub fn luid(&self) -> u64 {
        self.luid
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn vendor_id(&self) -> u32 {
        self.vendor_id
    }

    #[cfg(feature = "emberwave")]
    pub(crate) async fn pyro_context(&self) -> Result<crate::codec::emberwave::GpuContext> {
        use crate::codec::emberwave::{GpuContext, GpuOptions, wgpu};
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(descriptor);
        for adapter in instance.enumerate_adapters(wgpu::Backends::DX12).await {
            if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
                continue;
            }
            // SAFETY: Borrow the DX12 adapter only to read its DXGI LUID. No raw
            // object escapes; vendor/name alone cannot distinguish two identical GPUs.
            let matches = unsafe {
                match adapter.as_hal::<wgpu::hal::api::Dx12>() {
                    Some(hal) => {
                        let desc = hal
                            .raw_adapter()
                            .GetDesc2()
                            .map_err(|e| Error::Backend(e.to_string()))?;
                        let luid = u64::from(desc.AdapterLuid.LowPart)
                            | ((desc.AdapterLuid.HighPart as u32 as u64) << 32);
                        luid == self.luid
                    }
                    None => false,
                }
            };
            if matches {
                return GpuContext::from_adapter(adapter, &GpuOptions::default())
                    .await
                    .map_err(|e| Error::Backend(e.to_string()));
            }
        }
        Err(Error::Unsupported(format!(
            "selected GPU {:016x} is unavailable to PyroWave DX12",
            self.luid
        )))
    }

    #[cfg(feature = "ffmpeg")]
    pub(crate) fn adapter(&self) -> Result<IDXGIAdapter1> {
        find_adapter(self.luid)
    }

    #[cfg(feature = "ffmpeg")]
    pub(crate) fn supports_encoder(&self, name: &str) -> bool {
        matches!(
            (self.vendor_id, name.rsplit('_').next()),
            (0x10de, Some("nvenc")) | (0x8086, Some("qsv")) | (0x1002, Some("amf"))
        )
    }
}

fn find_adapter(luid: u64) -> Result<IDXGIAdapter1> {
    // SAFETY: Enumerated interfaces own their COM references; no global device is changed.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(error)?;
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(error(e)),
            };
            let desc = adapter.GetDesc1().map_err(error)?;
            let actual = u64::from(desc.AdapterLuid.LowPart)
                | ((desc.AdapterLuid.HighPart as u32 as u64) << 32);
            if actual == luid {
                return Ok(adapter);
            }
        }
    }
    Err(Error::Backend(format!(
        "selected GPU {luid:016x} is no longer available"
    )))
}

fn error(error: windows::core::Error) -> Error {
    Error::Backend(format!("Windows GPU: {error}"))
}

#[cfg(all(test, feature = "emberwave"))]
mod tests {
    use super::*;
    use crate::{codec::PyroWave, config::PyroWaveAcceleration};

    #[test]
    fn missing_preferred_gpu_obeys_acceleration_policy() {
        // Missing preferred devices use normal hardware discovery before policy fallback.
        let gpu = WindowsGpu {
            luid: u64::MAX,
            vendor_id: 0x8086,
            name: "missing test GPU".into(),
        };
        futures_lite::future::block_on(async {
            let automatic = PyroWave::builder()
                .hardware_gpu(&gpu)
                .build()
                .await
                .unwrap();
            assert_eq!(automatic.acceleration(), PyroWaveAcceleration::Auto);
            let default = PyroWave::builder().build().await.unwrap();
            assert_eq!(automatic.is_hardware(), default.is_hardware());
            let hardware = PyroWave::builder()
                .hardware_gpu(&gpu)
                .acceleration(PyroWaveAcceleration::HardwareOnly)
                .build()
                .await;
            match hardware {
                Ok(hardware) => assert!(hardware.is_hardware()),
                Err(_) => assert!(!default.is_hardware()),
            }
            let software = PyroWave::builder()
                .hardware_gpu(&gpu)
                .acceleration(PyroWaveAcceleration::Software)
                .build()
                .await
                .unwrap();
            assert_eq!(software.acceleration(), PyroWaveAcceleration::Software);
            assert!(!software.is_hardware());
        });
    }
}
