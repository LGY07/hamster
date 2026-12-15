# rat-backend

rat-core 契约的具体实现，不依赖 rat-session。

- security：Psk、ChaCha20-Poly1305 与 HKDF-SHA256。
- codec：pcm、opus、ffmpeg、emberwave-cpu、emberwave feature 选择具体编解码器。
- io：compio、async-net、tokio feature 选择异步 UDP/Timer 实现。

默认 std feature 不启用运行时或编解码器。UDP 适配器使用本地新类型包装运行时 socket，可通过 From<运行时Socket> 包装已有 socket。AsyncNetUdpSocket 与 TokioUdpSocket 公开元组字段 .0，直接接收到调用者缓冲；CompioUdpSocket 通过 Deref 访问底层 socket，保留一个挂起接收 Future 和 64 KiB 缓冲，使超时取消后仍能接续接收，再复制有效载荷到调用者缓冲。Compio 适配器使用 Rc/RefCell，限于所属执行器线程，不提供 Send/Sync 或并发接收保证。抽象及公共类型通过 rat-core 引用。

验证编解码器和 IO：

```sh
cargo test -p rat-backend --features pcm,async-net,tokio,compio
cargo test -p rat-backend --features ffmpeg --test ffmpeg
cargo test -p rat-backend --features emberwave-cpu --test emberwave
cargo test -p rat-backend --features opus,pcm --test opus
```

See this crate's Rust API documentation for codec-specific contracts and acceleration behavior.

Windows 的可选 windows-gpu feature 提供 WindowsGpu::from_luid。FfmpegVideo::hardware_gpu 优先将硬件编码绑定到指定 LUID 对应的 D3D11 设备，QSV 从该设备派生；PyroWave::builder().hardware_gpu 优先按同一 LUID 选择 DX12 adapter。指定 GPU 为初始化优先项：先尝试该 GPU，失败后使用 FFmpeg/wgpu 自动硬件候选；Auto 最后允许软件回退，HardwareOnly 禁止软件，Software 跳过 GPU。运行时故障仍返回错误，不中途迁移编码器。未指定 GPU 的 SDK 调用保持原有自动选择；FFmpeg 解码设备选择不受该编码选项影响。桌面设备识别与选择时机由应用负责，绑定同一显卡不等于纹理直送或免 CPU 中转。

FFmpeg NVENC 使用超低延迟 preset/tune、CBR、关闭 lookahead、单帧 VBV 和协商最大码率，限制关键帧/场景变化突发；复杂画面可能降低瞬时画质。未实现 GPU 纹理直接输入，公共编码接口仍为 RGB24。可显式运行 ffmpeg 测试中的 nvenc_bounds_desktop_keyframe_bursts_without_buffering，验证真实 HEVC/AV1 高熵场景与请求关键帧的即时输出和发送预算。
