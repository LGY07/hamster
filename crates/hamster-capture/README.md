# hamster-capture

桌面视频、系统输出音频和本地隐私控制库，许可证为 MIT OR Apache-2.0。由 wheel 组合使用，不负责网络、会话、输入注入或服务安装。

## 公共契约

- VideoCapture：prepare 完成本地授权，可重复调用；capture 按请求尺寸返回紧密排列的 RGB24。平台资源留在拥有它们的线程，取消请求不破坏后续读取。
- AudioCapture：next_chunk 返回以调用方 epoch 为基准的微秒时间戳和交错 S16LE。系统音频以 20 ms 分块，容量三的队列满时替换最旧块，时间戳保留缺口；Drop 停止并回收工作线程。
- PrivacyControl：查询、事务应用黑屏与本地静音。成功结果只表示应用的状态，不验证显示器物理休眠；Drop 恢复自有资源。Windows 保留首次开启黑屏的会话退出锁屏策略。

这些异步接口可以由任意执行器轮询，不依赖 compio 或 Tokio 的运行时上下文。超时使用 async-io 的独立定时器，Linux 像素转换使用 blocking 线程池。rat-core 仍传递依赖 compio-buf 作为缓冲区契约，它不提供执行器。接口采用静态分派，不要求平台 Future 为 Send。

## 平台实现

默认无平台 feature。windows 提供 WindowsCapture（DXGI，必要时 GDI）、WASAPI loopback 和 privacy_windows::Privacy；wayland 提供 WaylandCapture（ScreenCast Portal + PipeWire）并启用 pipewire-audio。独立 pipewire-audio 仅启用 Linux 系统音频。Linux 隐私使用 UnsupportedPrivacy，不能宣告支持黑屏或静音。

Windows 捕获虚拟桌面，Linux Portal 请求用户选择一个显示器；当前没有跨平台的单窗口选择或窗口枚举 API。Windows GPU 选择及共享 GPU 句柄供 wheel 配置编码器，不代表零拷贝。输入注入仍属于 hamster-device，服务身份与生命周期仍由 wheel 管理。

视频转换需要 FFmpeg 开发库；ffmpeg-static 选择静态链接。Linux 另需 PipeWire/SPA、pkg-config、libclang 和桌面 Portal。第三方依赖及 FFmpeg 构建的许可证需单独遵守，库源码双许可证不改变它们的条款。

## 验证

Windows 非交互检查：

~~~sh
cargo test -p hamster-capture --release --no-default-features --features windows
cargo clippy -p hamster-capture --release --all-targets --no-default-features --features windows --no-deps -- -D warnings
~~~

真实采集、GPU、音频、隐私测试默认 ignored；隐私测试可能关屏、锁屏，只有明确授权时才运行。静态检查和合成帧测试不等于实际桌面及硬件验证。
