//! DXGI desktop duplication, GPU resizing and scRGB-to-SDR conversion.
use super::{CaptureImage, draw_cursor_scaled};
use crate::{Error, Result};
use rat_core::protocol::VideoFormat;
use std::{ptr, time::Instant};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST},
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};
mod shader;

type WinResult<T> = windows::core::Result<T>;
fn backend(error: windows::core::Error) -> Error {
    Error::Backend(format!("DXGI capture: {error}"))
}

pub(super) struct Duplication {
    output: IDXGIOutput,
    duplication: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    source: ID3D11Texture2D,
    source_view: ID3D11ShaderResourceView,
    alternate_source: Option<SourceResources>,
    target: ID3D11Texture2D,
    target_view: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    image: CaptureImage,
    bounds: (i32, i32, i32, i32),
    has_frame: bool,
    separate_cursor: bool,
}
struct SourceResources {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    pixel: ID3D11PixelShader,
}
struct AcquiredFrame(IDXGIOutputDuplication);
impl Drop for AcquiredFrame {
    fn drop(&mut self) {
        // SAFETY: Constructed only after successful AcquireNextFrame, on the same worker.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}
struct MappedTexture<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        // SAFETY: Constructed only after successful Map on subresource zero.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}
fn required<T>(value: Option<T>) -> WinResult<T> {
    value.ok_or_else(|| DXGI_ERROR_INVALID_CALL.into())
}

impl Duplication {
    pub(super) fn matches(&self, format: &VideoFormat) -> bool {
        self.image.dimensions == (format.width as i32, format.height as i32)
    }
    pub(super) fn new(
        bounds: (i32, i32, i32, i32),
        format: &VideoFormat,
        gpu: Option<&rat_backend::windows_gpu::WindowsGpu>,
    ) -> Result<Self> {
        Self::create(bounds, format, gpu).map_err(backend)
    }
    fn create(
        bounds: (i32, i32, i32, i32),
        format: &VideoFormat,
        gpu: Option<&rat_backend::windows_gpu::WindowsGpu>,
    ) -> WinResult<Self> {
        // SAFETY: Interfaces own their references and stay on the desktop worker. Outputs
        // covering only part of the virtual desktop or requiring rotation use GDI instead.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut adapter_index = 0;
            loop {
                let adapter = match factory.EnumAdapters1(adapter_index) {
                    Ok(adapter) => adapter,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                adapter_index += 1;
                let adapter_desc = adapter.GetDesc1()?;
                let luid = u64::from(adapter_desc.AdapterLuid.LowPart)
                    | ((adapter_desc.AdapterLuid.HighPart as u32 as u64) << 32);
                if gpu.is_some_and(|gpu| gpu.luid() != luid) {
                    continue;
                }
                let mut output_index = 0;
                loop {
                    let output = match adapter.EnumOutputs(output_index) {
                        Ok(output) => output,
                        Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(error) => return Err(error),
                    };
                    output_index += 1;
                    let desc = output.GetDesc()?;
                    let rect = desc.DesktopCoordinates;
                    if !desc.AttachedToDesktop.as_bool()
                        || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                        || (
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                        ) != bounds
                    {
                        continue;
                    }
                    let mut device = None;
                    let mut context = None;
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )?;
                    let device = required(device)?;
                    let context = required(context)?;
                    let duplication = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    // ModeDesc may report the HDR scanout format even when acquired desktop
                    // textures are BGRA. Resource descriptors are authoritative for GPU copies.
                    let mut first_info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut first_resource = None;
                    duplication.AcquireNextFrame(50, &mut first_info, &mut first_resource)?;
                    let first_frame = AcquiredFrame(duplication.clone());
                    let first_texture: ID3D11Texture2D = required(first_resource)?.cast()?;
                    let mut first_desc = D3D11_TEXTURE2D_DESC::default();
                    first_texture.GetDesc(&mut first_desc);
                    let source_format = first_desc.Format;
                    if ![DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT]
                        .contains(&source_format)
                        || first_desc.Width != bounds.2 as u32
                        || first_desc.Height != bounds.3 as u32
                    {
                        return Err(DXGI_ERROR_UNSUPPORTED.into());
                    }
                    let hdr = source_format == DXGI_FORMAT_R16G16B16A16_FLOAT;
                    let white = if hdr {
                        shader::sdr_white_level(&desc.DeviceName)?
                    } else {
                        1.0
                    };
                    let (vertex, pixel, sampler) = shader::create(&device, hdr, white)?;
                    let source_desc = D3D11_TEXTURE2D_DESC {
                        Width: bounds.2 as u32,
                        Height: bounds.3 as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: source_format,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    };
                    let source = texture(&device, &source_desc)?;
                    context.CopyResource(&source, &first_texture);
                    drop(first_frame);
                    let mut source_view = None;
                    device.CreateShaderResourceView(&source, None, Some(&mut source_view))?;
                    let target_desc = D3D11_TEXTURE2D_DESC {
                        Width: format.width,
                        Height: format.height,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        ..source_desc
                    };
                    let target = texture(&device, &target_desc)?;
                    let mut target_view = None;
                    device.CreateRenderTargetView(&target, None, Some(&mut target_view))?;
                    let staging = texture(
                        &device,
                        &D3D11_TEXTURE2D_DESC {
                            Usage: D3D11_USAGE_STAGING,
                            BindFlags: 0,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            ..target_desc
                        },
                    )?;
                    let image = CaptureImage::new(format.width as i32, format.height as i32)
                        .map_err(|_| windows::core::Error::from_thread())?;
                    tracing::debug!(
                        hdr,
                        sdr_white = white,
                        width = format.width,
                        height = format.height,
                        "DXGI GPU conversion ready"
                    );
                    return Ok(Self {
                        output,
                        duplication,
                        context,
                        source,
                        source_view: required(source_view)?,
                        alternate_source: None,
                        target,
                        target_view: required(target_view)?,
                        staging,
                        vertex,
                        pixel,
                        sampler,
                        image,
                        bounds,
                        has_frame: true,
                        separate_cursor: first_info.PointerPosition.Visible.as_bool(),
                    });
                }
            }
            Err(DXGI_ERROR_UNSUPPORTED.into())
        }
    }
    pub(super) fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        let started = Instant::now();
        self.readback().map_err(backend)?;
        if self.separate_cursor {
            draw_cursor_scaled(
                self.image.resources.memory,
                self.bounds.0,
                self.bounds.1,
                f64::from(format.width) / f64::from(self.bounds.2),
                f64::from(format.height) / f64::from(self.bounds.3),
            )?;
        }
        // SAFETY: Complete cursor writes to the worker-owned DIB before CPU conversion.
        if unsafe { windows_sys::Win32::Graphics::Gdi::GdiFlush() } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        tracing::trace!(
            readback_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Windows DXGI capture"
        );
        self.image.convert(format)
    }
    fn readback(&mut self) -> WinResult<()> {
        // SAFETY: D3D resources and context are worker-local. Acquisitions and maps have
        // guards. RowPitch is validated before writing the correctly sized top-down DIB.
        unsafe {
            let desc = self.output.GetDesc()?;
            let rect = desc.DesktopCoordinates;
            if !desc.AttachedToDesktop.as_bool()
                || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                || (
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                ) != self.bounds
            {
                return Err(DXGI_ERROR_ACCESS_LOST.into());
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self.duplication.AcquireNextFrame(
                if self.has_frame { 0 } else { 50 },
                &mut info,
                &mut resource,
            ) {
                Ok(()) => {
                    let _frame = AcquiredFrame(self.duplication.clone());
                    let texture: ID3D11Texture2D = required(resource)?.cast()?;
                    let mut actual = D3D11_TEXTURE2D_DESC::default();
                    let mut expected = D3D11_TEXTURE2D_DESC::default();
                    texture.GetDesc(&mut actual);
                    self.source.GetDesc(&mut expected);
                    if !self.has_frame {
                        tracing::debug!(
                            format = actual.Format.0,
                            width = actual.Width,
                            height = actual.Height,
                            "DXGI acquired texture"
                        );
                    }
                    if actual.Width != expected.Width || actual.Height != expected.Height {
                        return Err(DXGI_ERROR_ACCESS_LOST.into());
                    }
                    if actual.Format != expected.Format {
                        self.change_source_format(actual.Format)?;
                    }
                    self.context.CopyResource(&self.source, &texture);
                    self.has_frame = true;
                    if info.LastMouseUpdateTime != 0 {
                        self.separate_cursor = info.PointerPosition.Visible.as_bool();
                    }
                }
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT && self.has_frame => {}
                Err(error) => return Err(error),
            }
        }
        self.render_readback()
    }
    /// Windows can alternate BGRA and FP16 resources within one duplication session.
    fn change_source_format(&mut self, format: DXGI_FORMAT) -> WinResult<()> {
        if ![DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT].contains(&format) {
            return Err(DXGI_ERROR_UNSUPPORTED.into());
        }
        // SAFETY: Source descriptors and resources remain worker-local. Cache both formats
        // so normal desktop HDR/SDR changes never compile a shader on every frame.
        unsafe {
            let replacement = match self.alternate_source.take() {
                Some(source) => source,
                None => {
                    let device = self.context.GetDevice()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    self.source.GetDesc(&mut desc);
                    desc.Format = format;
                    let source = texture(&device, &desc)?;
                    let mut view = None;
                    device.CreateShaderResourceView(&source, None, Some(&mut view))?;
                    let hdr = format == DXGI_FORMAT_R16G16B16A16_FLOAT;
                    let white = if hdr {
                        shader::sdr_white_level(&self.output.GetDesc()?.DeviceName)?
                    } else {
                        1.0
                    };
                    let (_, pixel, _) = shader::create(&device, hdr, white)?;
                    tracing::debug!(
                        hdr,
                        sdr_white = white,
                        "DXGI alternate texture format prepared"
                    );
                    SourceResources {
                        texture: source,
                        view: required(view)?,
                        pixel,
                    }
                }
            };
            self.alternate_source = Some(SourceResources {
                texture: std::mem::replace(&mut self.source, replacement.texture),
                view: std::mem::replace(&mut self.source_view, replacement.view),
                pixel: std::mem::replace(&mut self.pixel, replacement.pixel),
            });
        }
        Ok(())
    }
    fn render_readback(&mut self) -> WinResult<()> {
        // SAFETY: All resources belong to this worker. The shader fully covers the target;
        // Map/Unmap delimit the CPU read and the validated row pitch covers each copy.
        unsafe {
            let (width, height) = self.image.dimensions;
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vertex, None);
            self.context.PSSetShader(&self.pixel, None);
            self.context
                .PSSetShaderResources(0, Some(&[Some(self.source_view.clone())]));
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context
                .OMSetRenderTargets(Some(&[Some(self.target_view.clone())]), None);
            self.context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            self.context.Draw(3, 0);
            self.context.PSSetShaderResources(0, Some(&[None]));
            self.context.OMSetRenderTargets(None, None);
            self.context.CopyResource(&self.staging, &self.target);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let _mapped = MappedTexture(&self.context, &self.staging);
            let stride = width as usize * 4;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < stride {
                return Err(DXGI_ERROR_INVALID_CALL.into());
            }
            for row in 0..height as usize {
                ptr::copy_nonoverlapping(
                    mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize),
                    self.image.bits.cast::<u8>().add(row * stride),
                    stride,
                );
            }
            Ok(())
        }
    }
}
fn texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> WinResult<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: Descriptor is initialized and CreateTexture2D owns the returned COM reference.
    unsafe {
        device.CreateTexture2D(desc, None, Some(&mut texture))?;
    }
    required(texture)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a single unrotated interactive Windows desktop with DXGI"]
    fn gpu_scaling_preserves_channels_orientation_and_sdr_gamma() {
        let _dpi = super::super::DpiContext::physical_pixels().unwrap();
        // SAFETY: Desktop geometry queries acquire no handles.
        let bounds = unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let format = VideoFormat {
            codec: rat_core::config::VideoCodec::Hevc,
            width: 128,
            height: 96,
            fps: 60,
            bitrate_kbps: 1000,
        };
        let mut duplication = Duplication::create(bounds, &format, None).unwrap();
        // Upload deterministic quadrants, independent of the user's desktop contents.
        for source_format in [
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_FORMAT_B8G8R8A8_UNORM,
        ] {
            let mut current = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                duplication.source.GetDesc(&mut current);
            }
            if current.Format != source_format {
                duplication.change_source_format(source_format).unwrap();
            }
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                duplication.source.GetDesc(&mut desc);
            }
            let hdr = desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            let bytes_per_pixel = if hdr { 8 } else { 4 };
            let mut pixels =
                vec![0_u8; desc.Width as usize * desc.Height as usize * bytes_per_pixel];
            for y in 0..desc.Height as usize {
                for x in 0..desc.Width as usize {
                    let quadrant = usize::from(x >= desc.Width as usize / 2)
                        + 2 * usize::from(y >= desc.Height as usize / 2);
                    let rgb = match quadrant {
                        0 => [true, false, false],
                        1 => [false, true, false],
                        2 => [false, false, true],
                        _ => [true, true, true],
                    };
                    let offset = (y * desc.Width as usize + x) * bytes_per_pixel;
                    if hdr {
                        for (channel, &active) in rgb.iter().enumerate() {
                            pixels[offset + channel * 2..offset + channel * 2 + 2].copy_from_slice(
                                &(if active { 0x3400_u16 } else { 0 }).to_le_bytes(),
                            );
                        }
                        pixels[offset + 6..offset + 8].copy_from_slice(&0x3c00_u16.to_le_bytes());
                    } else {
                        pixels[offset..offset + 4].copy_from_slice(&[
                            if rgb[2] { 64 } else { 0 },
                            if rgb[1] { 64 } else { 0 },
                            if rgb[0] { 64 } else { 0 },
                            255,
                        ]);
                    }
                }
            }
            // SAFETY: The upload holds exactly height rows of the specified byte stride.
            unsafe {
                duplication.context.UpdateSubresource(
                    &duplication.source,
                    0,
                    None,
                    pixels.as_ptr().cast(),
                    desc.Width * bytes_per_pixel as u32,
                    0,
                );
            }
            duplication.render_readback().unwrap();
            let frame = duplication.image.convert(&format).unwrap();
            let expected = if hdr {
                let name = unsafe { duplication.output.GetDesc().unwrap().DeviceName };
                let linear = (0.25 / shader::sdr_white_level(&name).unwrap()).clamp(0.0, 1.0);
                let srgb = if linear <= 0.0031308 {
                    12.92 * linear
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                (srgb * 255.0).round() as u8
            } else {
                64
            };
            for ((x, y), wanted) in [
                ((32, 24), [expected, 0, 0]),
                ((96, 24), [0, expected, 0]),
                ((32, 72), [0, 0, expected]),
                ((96, 72), [expected; 3]),
            ] {
                let offset = (y * 128 + x) * 3;
                for channel in 0..3 {
                    assert!(
                        frame[offset + channel].abs_diff(wanted[channel]) <= 3,
                        "wrong channel, orientation or gamma at ({x},{y}): {:?}, wanted {wanted:?}",
                        &frame[offset..offset + 3]
                    );
                }
            }
        }
    }
}
