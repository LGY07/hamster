# wheel

默认开启 `ffmpeg-static` feature，使用预先安装的 FFmpeg 静态库（包括所需传递依赖），不自动从源码构建 FFmpeg。Linux 动态链接使用 `cargo build -p hamster-wheel --no-default-features --features wayland`；Windows 动态链接使用 `cargo build -p hamster-wheel --no-default-features --features windows`。静态链接仅针对 FFmpeg，不代表整个程序完全静态链接；开发库和运行时 DLL 的要求适用于动态链接构建。

当前配置仅包含 daemon 和 token，不接受 stream 或 backend 小节；旧配置需删除这些小节。GCC、带宽探测、FEC 与帧组装参数由主控端按方向选择，wheel 声明内置实现支持的能力并验证请求，不提供 TOML 策略或能力上限覆盖。生成配置的 daemon.name 优先使用有效本机 hostname，读取失败或名称不合法时回退 wheel。Windows/Linux 后端按平台自动选择。

Linux 视频捕获使用 ashpd ScreenCast Portal + PipeWire 链接库；监听前通过桌面授权界面选择一个显示器，不再运行 grim。每次重新监听会重新授权，不保存恢复令牌。需要 xdg-desktop-portal、对应桌面 portal backend、PipeWire 及用户 D-Bus 会话。构建需要 PipeWire/SPA 开发包、pkg-config 和 libclang。当前只接收 CPU 映射 BGRA/RGBA，使用最新帧队列并复用静态画面，不支持 DMA-BUF 或多显示器拼接。拆分前曾通过 Linux x86_64 目标 all-targets 检查；本次 hamster-capture 拆分因本机缺少 Linux FFmpeg/sysroot 未完成交叉检查，未验证最终链接或实机采集。

局域网远程桌面的受控端无头守护进程。rat-core 提供协议与抽象，rat-session 负责协商和 UDP，rat-backend 提供加密与编解码实现；hamster-capture 提供 VideoCapture、AudioCapture、PrivacyControl 及平台实现，hamster-device 提供输入注入；wheel 负责 TOML 配置、组合这些实现和会话生命周期。使用 compio 运行时、CompioUdpSocket 和 compio 定时器；无 GUI，以前台进程运行，交给服务管理器管理。

命令行由 clap 解析，--help 查看帮助，--version 查看版本。示例配置通过 include_str! 编译进二进制，生成时无需安装模板文件，且自动生成随机密钥。配置中逐项注释了单位、范围及平台限制。

UDP 绑定后自动发布 `_ratstream._udp.local.` mDNS 服务。收到本机 mDNS 公告事件后记录 `mDNS service published`；注册失败或 5 秒内未确认公告则记录警告，UDP 监听继续运行。通配监听地址自动使用对应地址族的网卡地址，公告中不包含 token 或密钥。本机公告成功不代表远端已收到。监听及会话结束时撤销公告，下次监听重新发布。

生成配置：wheel config generate [PATH]，省略 PATH 时写入 wheel.toml；已有文件会报错，避免覆盖。使用 wheel config generate - 输出到标准输出，可重定向或通过管道处理。

从源码生成：cargo run -p hamster-wheel -- config generate crates/hamster-wheel/wheel.toml

运行：cargo run -p hamster-wheel --release -- --config crates/hamster-wheel/wheel.toml

校验：cargo run -p hamster-wheel -- config check --config crates/hamster-wheel/wheel.toml

先运行 wheel config generate 生成 wheel.toml。每个 [[token]] 含控制端共享的 16 字节 id、32 字节 key（均以十六进制文本表示）和独立的 permissions 权限上限；生成器会随机生成 id 和 key。控制端需配置相同凭据。无需单独的密钥文件，请保护配置文件；Unix 上生成文件的权限为 0600。config check 校验配置及内嵌凭据，不启动网络、采集或注入，也不检查外部程序。可复制 [[token]] 段增加凭据。

会话使用 compio 运行时，有界队列使用 async-channel；Portal 使用 async-io，PipeWire 事件循环位于专用线程。信号经 ctrlc（Unix 含 termination）桥接到异步退出队列，退出会等待输入释放并关闭采集。Linux 系统音频直接使用 PipeWire 默认播放设备的 monitor，不再依赖 parec 或 PulseAudio 兼容服务；`pipewire-audio` feature 默认开启，`wayland` 也会启用它。采集使用独立的普通 PipeWire 连接，协商所选采样率/声道的 S16LE，由 PipeWire 转换和重采样，累计为 20 ms 帧，空闲时发送静音。队列有界，退出会断开流并回收线程；默认设备切换行为由会话管理器策略决定，尚未实机验证。
采集转换直接使用工作区 ffmpeg-next 链接的原生库，不启动 FFmpeg 子进程，也不需要 ffmpeg 可执行文件。Windows 优先 DXGI/GPU 缩放，不支持的桌面布局回退 GDI 捕获虚拟桌面；Linux 使用 Portal/PipeWire 获取像素，再由原生 FFmpeg 缩放，输入由 hamster-device 直接使用 Linux uinput，需要 /dev/uinput 访问权限。Windows 构建需安装 MSVC 对应的 FFmpeg 开发库，动态链接时将匹配的 bin 目录加入 PATH。

受控端在 `[daemon]` 配置设备名称和监听地址；每个 `[[token]]` 独立配置权限，生成模板默认全部开启。会话权限仍受当前后端实际能力限制，键盘、鼠标、触控板和触屏按平台实际能力公布，USB、麦克风和隐私还受后端初始化结果限制。不配置媒体或加密首选项；控制端精确选择 HEVC/AV1/PyroWave、Opus/PCM 格式和 ChaCha20-Poly1305。

Windows 采集以线程级每显示器 DPI 感知读取虚拟桌面的物理坐标，支持负坐标显示器布局，并把当前可见鼠标光标按热点绘入画面。采集完成或失败后恢复阻塞工作线程的 DPI 上下文，不修改整个进程的 DPI 设置。

Windows 会话内每 500 ms 检查活动输出的 GPU LUID、显示器名称、坐标及旋转，变化时释放旧采集资源并按新拓扑重建；显示器暂时消失或枚举失败时供应黑帧并继续探测。HEVC/AV1 和 PyroWave 优先使用当前输出显卡，初始化失败后由 FFmpeg/wgpu 自动尝试其他硬件，Auto 最后可回退软件。HardwareOnly 允许其他 GPU，但禁止软件；Software 跳过硬件。桌面跨多张显卡时捕获可回退 GDI 虚拟桌面，编码自动选卡，不强制 CPU。拓扑变化或运行中编码设备 Backend/Io 错误会触发编码器重建；失败后每秒重试，连续恢复超过 10 秒无有效输出则结束会话。恢复保持协商编码、尺寸、帧率和当前码率，并等待新关键帧才继续发送，期间网络、音频、输入任务继续运行。此截止时间限制重试调度，不能中断卡死的驱动调用。配置/协议错误不作为设备恢复吞掉。Intel AV1 不可用时可以回退 NVIDIA NVENC，具体取决于硬件和 FFmpeg 构建。当前仍有 GPU 读回、CPU 转换和编码上传，同卡优先不代表零拷贝。GPU/显示器恢复已通过合成状态机回归，尚未实测 Advanced Optimus/MUX、热插拔或游戏完整切换，不保证切换零黑帧或无停顿。

真实 Windows 桌面采集测试默认忽略；在已登录桌面会话中运行 cargo test -p hamster-capture --features windows desktop_capture_uses_physical_pixels_and_restores_thread_dpi -- --ignored。测试连续采集三帧并检查线程 DPI 恢复，不写入截图文件，也不注入输入。

Windows 动态链接 FFmpeg 的构建分发时，需要把匹配版本的 FFmpeg 运行库放到可执行文件同目录，或确保启动进程的 PATH 已包含其 bin 目录；文件名称随所用 FFmpeg SDK 版本变化。缺少依赖 DLL 可能在进入 main 前以 0xC0000135 退出，此时程序无法输出自己的错误信息。默认 ffmpeg-static 构建不依赖 FFmpeg DLL，但仍须核对其他原生依赖。已有终端不会自动继承新设置的系统 PATH。

Windows 优先在专用线程使用 DXGI 桌面复制和 D3D11 双线性缩放，仅 CPU 读回目标尺寸；支持 BGRA/FP16 实际纹理及同一会话内切换。FP16 按显示器 SDR 白亮度转换 sRGB 并裁剪高光，不是 HDR 串流。多屏拼接、旋转或不支持时回退缓存 DIB/DC 的 GDI 路径，访问丢失后回退并重试。光标按缩放后位置、尺寸和热点绘制，逐帧恢复 DPI，断连回收线程；仍有 RGB24 转换及编码上传，不是零拷贝。

采集与编码并行，容量一的原始帧队列过载时替换旧帧，已编码媒体保持顺序和背压。NVENC 固定 CBR/单帧 VBV 控制编码突发；固定发送 pacing 按实际尾片字节计费，不会让短音频包等待整片长度。性能测试使用 release，RUST_LOG=hamster_wheel=debug 每两秒显示采集、编码、原始队列等待和视频发送耗时；hamster_capture::windows=trace 可细分读回与转换。配置 60 fps 不代表持续达到该速率；实机结果和边界见根 AGENTS.md。

真实桌面检查：cargo test -p hamster-capture --release --no-default-features --features windows --lib desktop_ -- --ignored --test-threads=1；GPU 色块与动态格式检查筛选 gpu_scaling_preserves，隐私路径筛选 real_privacy_excludes。硬件检查应与性能测量串行运行，不保存截图。动态链接运行前需检查二进制旁是否残留旧 FFmpeg DLL。

Windows USB 驱动由显式命令 `hamster-wheel driver install usbip` 安装，无需 wheel.toml。此命令解包内嵌的官方 usbip-win2 安装器，通过 Windows UAC 请求管理员权限，仅安装核心文件、客户端驱动及 VC++ 运行库；不会自动重启电脑，若安装器要求重启则在完成后提示。正常启动绝不自动安装或提权；配置请求 USB 而驱动/客户端缺失时记录警告，并在能力协商中关闭 USB。安装后重启 wheel，真实设备导入仍取决于系统驱动状态及设备兼容性。

hamster-device 的 usbip-win2 feature 构建脚本使用 ureq 查询 usbip-win2 最新正式 GitHub Release，按目标 x64/ARM64 选择安装器，核对官方资产 SHA-256 和大小后嵌入。构建需要联网，下载或校验失败会中止；运行安装命令时无需联网下载 USBip。OUT_DIR 中的 usbip-build.json 记录版本、架构、URL 和摘要，usbip-LICENSE.txt 保存对应版本许可证；发布包应附带该许可证（当前副本见 ../hamster-device/USBIP-LICENSE.txt）。Cargo 的未变更构建复用既有产物；干净构建会重新查询最新版，也可改变 HAMSTER_USBIP_REFRESH 环境变量强制刷新（如设为当天日期）。已安装驱动不会随启动静默升级。
wheel 默认启用 `usbip-win2`，转发至 hamster-device。动态 Windows 构建启用：`cargo build -p hamster-wheel --no-default-features --features windows,usbip-win2`；仅 `--features windows` 时关闭 Windows USB/IP 和内嵌安装器。`driver install usbip` 在未启用时返回明确错误。
服务管理使用以下命令（首次安装注册自动启动，立即运行需再执行 start；重复安装保留运行状态）：

```text
wheel config generate
wheel config check --config wheel.toml
wheel --config wheel.toml
wheel driver install usbip
wheel driver status usbip
wheel service install --config wheel.toml
wheel service status
wheel service start
wheel service stop
wheel service uninstall
```

无参数默认在前台运行，读取当前目录的 wheel.toml；使用 --config PATH（或 -c PATH）选择配置文件。配置、驱动和服务管理使用显式子命令；不提供 run 子命令，原来的 --generate-config、--check、--install-usb-driver 参数已移除。服务安装会先验证配置并保存配置与当前可执行文件的绝对路径，不复制可执行文件、DLL 或凭据。重复安装时，程序和配置路径相同则保留运行状态并修复安装；路径变化须先停止服务，再执行 install 原位更新注册，无需卸载。安装中途失败可修正原因后重试，错误不会报告为安装成功。卸载前先停止服务；卸载保留配置和日志。移动程序或配置后需从新程序路径重新执行安装。

Linux 仅实现 systemd 用户服务，单元写入 `$XDG_CONFIG_HOME/systemd/user/hamster-wheel.service`（未设置时使用 `~/.config`）。使用 `systemctl --user`，不需要 sudo，不安装系统服务、不启用 linger。服务随 `graphical-session.target` 启停；桌面须支持该 target，并向用户服务管理器导入 WAYLAND_DISPLAY、XDG_CURRENT_DESKTOP 等会话环境。Portal 仍会在桌面请求授权，不支持无人登录的屏幕采集。通过 `journalctl --user -u hamster-wheel.service` 查看日志；状态查询也会报告未安装、inactive 或 failed。不实现 OpenRC。

Windows 使用 SCM 原生服务 `HamsterWheel`，自动启动，管理操作须在管理员终端执行；不创建计划任务。安装会创建或更新唯一的受管防火墙规则，绑定当前 exe 和 wheel.toml 的 daemon.bind UDP 端口（须非零），所有网络配置文件下仅允许 LocalSubnet 来源；不会开放全部端口或修改其他规则。Tailscale 等跨网来源需另外显式放行。重复安装可在不停止同路径服务的情况下修复规则；修改配置中的端口后仍需重启服务才能让监听端口生效。防火墙失败会明确报告服务已注册但规则未就绪，可再次 install 修复；卸载清理本程序拥有的规则，即使服务已删除也可重试清理。服务复制自身的 SYSTEM 主令牌，设置活动控制台 SessionId，在该会话中无窗口启动同一 exe 的 daemon；start 不弹窗、不激活桌面。采集与输入线程检测当前输入桌面，在 Default、锁屏/登录、UAC 安全桌面切换时释放旧资源并重新绑定，暂时无法访问时发送黑帧并重试，不重复上一桌面画面；永久 GPU/配置错误仍传播。SYSTEM 的用户音频线程临时使用当前会话用户身份访问端点，无可用端点时供应静音并定期重试。控制台会话切换时回收 daemon，退出后有界重试；不支持 RDP 多会话或 SendInput 模拟 Ctrl+Alt+Delete。status 的 RUNNING 只代表管理进程运行，不保证已串流。安全桌面的实际采集、键鼠解锁、UAC 切换及音频恢复仍需对应系统和驱动的实机验证。

Windows 在配置文件名后追加 `.service.log` 和 `.agent.log` 保存管理进程和桌面代理日志，服务和 daemon 均以 SYSTEM 读取配置并在配置所在目录写入日志。FFmpeg DLL 应随 exe 放置；程序及 DLL 目录不能允许不可信用户修改，因为 SCM 会以 LocalSystem 加载程序。驱动 status 只查询已加载驱动/客户端（Linux 为 vhci sysfs）是否存在，不导入设备，也不保证 OS 权限或端到端转发可用。

配置文件缺失时，默认运行、config check 和 service install 会报告实际查找的绝对路径，并提示使用 config generate 或 --config；不会自动生成凭据。读取权限不足或文件不是 UTF-8 时有专门说明。

直接启动仍在前台监听和采集，不自动提权或安装服务；启动前检查身份，普通用户/管理员只具备普通桌面能力，安全桌面需要 LocalSystem 且处于目标非零 Session。隐私使用独立 Default 桌面遮罩线程，纯黑背景且排除采集；遮罩及静音事务成功后，通过自有窗口发送 SC_MONITORPOWER 请求显示器休眠；取消或清理时请求亮屏。输入可能唤醒显示器，唤醒后保留黑色遮罩，不逐次输入强制关屏。消息成功返回不代表物理关屏已验证；SC_MONITORPOWER 本身不请求锁屏，不修改 Windows 密码、电源方案或锁屏策略。首次成功隐私请求开启黑屏时，断连清理仍按既有策略请求锁屏。

USB 使用独立可靠序号、ACK 和有序交付，与控制/输入及媒体共用网络预算和限速；USB 包丢失不再成为键鼠消息的排序屏障。Reliable/Ack 线格式已增加通道字段，开发期版本仍为 1，主控端与 wheel 必须同步更新。共享预算耗尽和可靠超时仍可能影响整个会话，不提供 USB 设备间独立通道。

Android 打开侧栏会释放输入捕获并发送 ReleaseAll。Windows 检测到 usbip-win2 驱动和客户端时，用本地合成 USB HID 键盘保持键态，由 Windows 键盘栈执行系统按键重复；未检测到时键盘回退到 SendInput。SendInput 被拒绝或无错误码失败时，记录当前桌面输入不可用并保持媒体会话；合成触摸权限被拒绝时，仅停用该桌面的合成触摸能力并清理触点，继续尝试释放键鼠，保持媒体会话；其他 I/O 错误仍会终止会话并记录具体操作。切换桌面后重新建立输入设备。

通用阻塞任务统一提交 workspace 的 blocking 线程池。wheel::runtime 关闭 compio 内置阻塞池，仅运行 UDP 与定时器；不要在其中使用 compio 文件、DNS 或 Asyncify。需要固定线程持有平台资源的工作线程独立管理；编码和设备工作任务仍保留退出等待与错误回传。

GCC 核心算法由 [rat-gcc](../rat-gcc/README.md) 提供，固定上游版本及验证边界见其说明。认证逐包到达反馈驱动时延/吞吐/丢包与探测；恢复调度按 RTT 和帧剩余期限优先 ARQ 或协商上限内的 RS。开发期 VERSION 仍为 1，但 GCC 参数、MediaAck 时间戳与探测报文线格式已变化，主机与客户端须同步更新。Android 已保存 CDG 设置仅在本地迁移共享参数，旧主机不兼容。
