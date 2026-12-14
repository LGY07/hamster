//! Worker-local shader setup and the monitor's configured SDR white level.
use super::{WinResult, required};
use windows::{
    Win32::Graphics::{
        Direct3D::{Fxc::*, ID3DBlob},
        Direct3D11::*,
        Dxgi::DXGI_ERROR_UNSUPPORTED,
    },
    core::{PCSTR, s},
};
use windows_sys::Win32::Devices::Display::*;

const SHADER: &str = r#"
Texture2D<float4> desktop : register(t0);
SamplerState linearClamp : register(s0);
struct Vertex { float4 position : SV_Position; float2 uv : TEXCOORD; };
Vertex vs(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.position = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float4 ps(Vertex v) : SV_Target {
    float3 color = desktop.SampleLevel(linearClamp, v.uv, 0).rgb;
    // scRGB is linear with 1.0 = 80 nits. Normalize using the monitor's SDR white.
    // The stream is SDR: out-of-gamut and above-white highlights are clipped.
    if (HDR) {
        color = saturate(color / SDR_WHITE);
        color = float3(
            color.r <= 0.0031308 ? 12.92 * color.r : 1.055 * pow(color.r, 1.0 / 2.4) - 0.055,
            color.g <= 0.0031308 ? 12.92 * color.g : 1.055 * pow(color.g, 1.0 / 2.4) - 0.055,
            color.b <= 0.0031308 ? 12.92 * color.b : 1.055 * pow(color.b, 1.0 / 2.4) - 0.055);
    }
    return float4(color, 1);
}
"#;

pub(super) fn create(
    device: &ID3D11Device,
    hdr: bool,
    white: f32,
) -> WinResult<(ID3D11VertexShader, ID3D11PixelShader, ID3D11SamplerState)> {
    let source = format!(
        "#define HDR {}\n#define SDR_WHITE {:.6}\n{}",
        u8::from(hdr),
        white,
        SHADER
    );
    let vertex_code = compile(&source, s!("vs"), s!("vs_4_0"))?;
    let pixel_code = compile(&source, s!("ps"), s!("ps_4_0"))?;
    let mut vertex = None;
    let mut pixel = None;
    let mut sampler = None;
    // SAFETY: Bytecode blobs own the ranges used during shader creation. Created objects
    // own their COM references; the sampler uses initialized valid enum constants.
    unsafe {
        device.CreateVertexShader(
            std::slice::from_raw_parts(
                vertex_code.GetBufferPointer().cast(),
                vertex_code.GetBufferSize(),
            ),
            None,
            Some(&mut vertex),
        )?;
        device.CreatePixelShader(
            std::slice::from_raw_parts(
                pixel_code.GetBufferPointer().cast(),
                pixel_code.GetBufferSize(),
            ),
            None,
            Some(&mut pixel),
        )?;
        device.CreateSamplerState(
            &D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxAnisotropy: 1,
                MaxLOD: f32::MAX,
                ..Default::default()
            },
            Some(&mut sampler),
        )?;
    }
    Ok((required(vertex)?, required(pixel)?, required(sampler)?))
}
fn compile(source: &str, entry: PCSTR, target: PCSTR) -> WinResult<ID3DBlob> {
    let mut code = None;
    // SAFETY: Source bytes stay live for the compile; entry and target are static C strings.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            None,
        )?;
    }
    required(code)
}

pub(super) fn sdr_white_level(device_name: &[u16; 32]) -> WinResult<f32> {
    // SAFETY: System calls receive sized, initialized arrays and device-info headers.
    // Query only: no display, HDR or brightness settings are changed.
    unsafe {
        for _ in 0..3 {
            let mut path_count = 0;
            let mut mode_count = 0;
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
                != 0
            {
                break;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let result = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            );
            if result == 122 {
                continue;
            } // ERROR_INSUFFICIENT_BUFFER: display topology raced.
            if result != 0 {
                break;
            }
            for path in &paths[..path_count as usize] {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    ..Default::default()
                };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                    || source.viewGdiDeviceName != *device_name
                {
                    continue;
                }
                let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                        size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                        adapterId: path.targetInfo.adapterId,
                        id: path.targetInfo.id,
                    },
                    SDRWhiteLevel: 0,
                };
                if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                    return Ok(white.SDRWhiteLevel as f32 / 1000.0);
                }
            }
            break;
        }
    }
    // Unknown HDR white must not silently produce an incorrectly exposed image.
    Err(DXGI_ERROR_UNSUPPORTED.into())
}
