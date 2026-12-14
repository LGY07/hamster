//! Android GPU presentation. The native window outlives its wgpu surface.
use jni::{
    EnvUnowned,
    objects::{JByteArray, JClass, JObject, JString},
    sys::{jboolean, jlong},
};
use rat_backend::codec::emberwave::{GpuContext, GpuOptions, wgpu};
use rat_backend::codec::{EmberWave, EmberWaveDecoder};
use rat_core::{
    codec::VideoCodecBackend,
    protocol::{MediaPacket, Track, VideoFormat},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(
        env: *mut jni::sys::JNIEnv,
        surface: jni::sys::jobject,
    ) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_getWidth(window: *mut c_void) -> i32;
    fn ANativeWindow_getHeight(window: *mut c_void) -> i32;
}
struct NativeWindow(NonNull<c_void>);
// Android native windows are reference-counted and may be used on worker threads.
// Access to each renderer is serialized by RENDERERS; Kotlin uses one media worker.
unsafe impl Send for NativeWindow {}
impl Drop for NativeWindow {
    fn drop(&mut self) {
        unsafe { ANativeWindow_release(self.0.as_ptr()) };
    }
}
struct Renderer {
    // Fields drop in declaration order: release the surface before its native window.
    surface: wgpu::Surface<'static>,
    window: NativeWindow,
    context: Arc<GpuContext>,
    decoder: EmberWaveDecoder,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    binding: wgpu::BindGroup,
    decoded: wgpu::TextureView,
    reconfigure: bool,
}
static RENDERERS: OnceLock<Mutex<HashMap<i64, Arc<Mutex<Renderer>>>>> = OnceLock::new();
static NEXT: AtomicI64 = AtomicI64::new(1);
fn renderers() -> &'static Mutex<HashMap<i64, Arc<Mutex<Renderer>>>> {
    RENDERERS.get_or_init(Mutex::default)
}

const SHADER: &str = r#"
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;
struct Vertex { @builtin(position) position: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@builtin(vertex_index) index: u32) -> Vertex {
    let positions = array<vec2f, 3>(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
    let p = positions[index];
    return Vertex(vec4f(p, 0., 1.), vec2f((p.x + 1.) * 0.5, (1. - p.y) * 0.5));
}
@fragment fn fs(v: Vertex) -> @location(0) vec4f {
    let rgb = textureSample(image, image_sampler, v.uv).rgb;
    // The codec returns gamma-encoded SDR. Undo gamma only for an sRGB attachment,
    // whose render-target conversion applies it again.
    if (SRGB_TARGET) {
        let linear = select(pow((rgb + vec3f(0.055)) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
        return vec4f(linear, 1.);
    }
    return vec4f(rgb, 1.);
}
"#;
impl Renderer {
    async fn new(window: NativeWindow, format: VideoFormat) -> Result<Self, String> {
        format.validate().map_err(|e| e.to_string())?;
        let options = GpuOptions::default();
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(descriptor);
        // ANativeWindow_fromSurface acquired a reference, retained until after surface destruction.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Android(
                    wgpu::rwh::AndroidDisplayHandle::new(),
                )),
                raw_window_handle: wgpu::rwh::RawWindowHandle::AndroidNdk(
                    wgpu::rwh::AndroidNdkWindowHandle::new(window.0),
                ),
            })
        }
        .map_err(|e| e.to_string())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return Err("No hardware presentation adapter".into());
        }
        let width = unsafe { ANativeWindow_getWidth(window.0.as_ptr()) }.max(1) as u32;
        let height = unsafe { ANativeWindow_getHeight(window.0.as_ptr()) }.max(1) as u32;
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or("Surface is not supported")?;
        let caps = surface.get_capabilities(&adapter);
        config.format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm
                )
            })
            .unwrap_or(config.format);
        config.present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        config.desired_maximum_frame_latency = 1;
        let context = Arc::new(
            GpuContext::from_adapter(adapter, &options)
                .await
                .map_err(|e| e.to_string())?,
        );
        let decoder = EmberWave::new(context.clone())
            .create_decoder(format)
            .map_err(|e| e.to_string())?;
        let image = decoder
            .create_texture(wgpu::TextureFormat::Rgba8Unorm)
            .map_err(|e| e.to_string())?;
        let decoded = image.create_view(&Default::default());
        let device = context.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("PyroWave surface shader"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "const SRGB_TARGET: bool = {};\n{}",
                    config.format.is_srgb(),
                    SHADER
                )
                .into(),
            ),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("PyroWave surface presentation"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("PyroWave decoded texture"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&decoded),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        surface.configure(device, &config);
        Ok(Self {
            surface,
            window,
            context,
            decoder,
            config,
            pipeline,
            binding,
            decoded,
            reconfigure: false,
        })
    }
    fn render(&mut self, packet: MediaPacket) -> Result<bool, String> {
        if let Some(error) = self.context.lost() {
            return Err(error);
        }
        let width = unsafe { ANativeWindow_getWidth(self.window.0.as_ptr()) };
        let height = unsafe { ANativeWindow_getHeight(self.window.0.as_ptr()) };
        if width <= 0 || height <= 0 {
            return Ok(false);
        }
        if self.reconfigure
            || self.config.width != width as u32
            || self.config.height != height as u32
        {
            self.config.width = width as u32;
            self.config.height = height as u32;
            self.surface.configure(self.context.device(), &self.config);
            self.reconfigure = false;
        }
        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(output) => output,
            wgpu::CurrentSurfaceTexture::Suboptimal(output) => {
                self.reconfigure = true;
                output
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.reconfigure = true;
                return Ok(false);
            }
            other => return Err(format!("PyroWave surface unavailable: {other:?}")),
        };
        let mut commands = self
            .context
            .device()
            .create_command_encoder(&Default::default());
        self.decoder
            .record_to_texture(&packet, &self.decoded, &mut commands)
            .map_err(|e| e.to_string())?;
        let target = output.texture.create_view(&Default::default());
        {
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("PyroWave display"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.binding, &[]);
            pass.draw(0..3, 0..1);
        }
        self.context.queue().submit([commands.finish()]);
        self.context.queue().present(output);
        Ok(true)
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroCreateSurface(
    mut env: EnvUnowned,
    _: JClass,
    json: JString,
    surface: JObject,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<_> {
        let result = catch_unwind(AssertUnwindSafe(|| -> Result<i64, String> {
            let text: String = json.mutf8_chars(env).map_err(|e| e.to_string())?.into();
            let format: VideoFormat = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let window =
                NonNull::new(unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) })
                    .ok_or("Invalid Android surface")?;
            let renderer =
                futures_lite::future::block_on(Renderer::new(NativeWindow(window), format))?;
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            renderers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, Arc::new(Mutex::new(renderer)));
            Ok(id)
        }));
        match result {
            Ok(Ok(id)) => Ok(id),
            error => {
                let message = match error {
                    Ok(Err(e)) => e,
                    _ => "PyroWave surface initialization panicked".into(),
                };
                env.throw_new(
                    jni::jni_str!("java/lang/IllegalStateException"),
                    jni::strings::JNIString::from(message),
                )?;
                Ok(0)
            }
        }
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroRenderSurface(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    data: JByteArray,
    timestamp: jlong,
) -> jboolean {
    env.with_env(|env| {
        let packet = env
            .convert_byte_array(data)
            .map(|bytes| MediaPacket {
                track: Track::Video,
                keyframe: true,
                timestamp_us: timestamp as u64,
                data: bytes.into(),
            })
            .map_err(|e| e.to_string());
        render_java(env, id, packet)
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroRenderPacketSurface(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    token: jlong,
) -> jboolean {
    env.with_env(|env| {
        render_java(
            env,
            id,
            crate::native_frames::take(token).map_err(|e| e.to_string()),
        )
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
fn render_java(
    env: &mut jni::Env<'_>,
    id: i64,
    packet: Result<MediaPacket, String>,
) -> jni::errors::Result<bool> {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<bool, String> {
        let packet = packet?;
        let renderer = renderers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or("PyroWave renderer missing")?;
        let result = renderer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render(packet);
        result
    }));
    match result {
        Ok(Ok(presented)) => Ok(presented),
        error => {
            let message = match error {
                Ok(Err(e)) => e,
                _ => "PyroWave surface rendering panicked".into(),
            };
            env.throw_new(
                jni::jni_str!("java/lang/IllegalStateException"),
                jni::strings::JNIString::from(message),
            )?;
            Ok(false)
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroDestroySurface(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) {
    let removed = renderers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    drop(removed);
}
