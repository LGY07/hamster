# hamster-android

Hamster 的 Android 原生主控端，网络基于 rat-session / rat-backend，输入采集基于 hamster-input。UI 使用 Kotlin、Jetpack Compose Material 3，支持系统深色和动态配色；最低 Android 8.0 / API 26，目标 API 36。

## 构建与真机调试

使用 Android Studio 打开本目录。需要 Microsoft OpenJDK 21（已通过 Gradle daemon JVM criteria 固定，避免本机 GraalVM 的 Android jlink 模块错误）、SDK Platform 37.1（compileSdk；targetSdk 仍为 36）、NDK 30.0.16248370、Rust 工具链。设置 ANDROID_HOME 或 local.properties 的 sdk.dir。

默认构建 ARM64 真机；Gradle 自动编译并打包 JNI 动态库，无需手工复制 so。

```powershell
winget install --id Microsoft.OpenJDK.21 -e
rustup target add aarch64-linux-android
.\gradlew.bat :app:assembleDebug
adb install --no-streaming -r app\build\outputs\apk\debug\app-debug.apk
adb shell am start -n moe.rosmontis.hamster/.MainActivity
```

其他架构按需启用（先安装相应 Rust target），不会自动创建或启动模拟器：

```powershell
.\gradlew.bat :app:assembleDebug -PandroidAbis=arm64-v8a,armeabi-v7a,x86_64,x86
```

若网络需要代理，为本地 Gradle 配置代理；仓库不保存机器代理地址或凭据。Linux/macOS 首次使用可执行 `sh gradlew :app:assembleDebug`。

## 连接 wheel

1. 在电脑上按 wheel 的 README 配置并启动守护进程，放行其 UDP 端口，手机与电脑连接同一局域网。
2. 在“实例”页点击“创建实例”，填写名称，点击“查找局域网主机”或输入 `电脑IP:24800`，IPv6 使用 `[地址]:端口`。
3. 输入 wheel.toml 中对应 [[token]].key 的 64 位十六进制共享密钥；选择主机支持的视频编码（HEVC、AV1 或 PyroWave）；传输统一使用 ChaCha20-Poly1305。
4. 保存后点击实例卡片连接。默认按能力回退：AV1/HEVC 互退，PyroWave 可退 AV1/HEVC，Opus/PCM 互退，权限只缩减；开启“强制生效”时，不满足预设即连接失败。解码器、AudioTrack 和所需 AudioRecord 初始化成功后才发送 Ready。

输入通过 hamster-input 的 Android API 后端采集：实体键盘使用物理按键映射，鼠标使用指针捕获，触控板与触屏保留各自事件。主机需在对应 `[[token]]` 的权限中分别开放 `keyboard`、`mouse`、`touchpad`、`touchscreen`；触屏区域直接发送触点，不再转换成相对鼠标。全屏侧栏展示串流信息、协商后的开关状态、已选择并授权的 USB 设备及客户端最近一秒的帧率和延迟。USB 列表不代表受控端驱动接入成功；延迟不含网络和物理屏幕。“扩展按键”按钮打开分组弹窗，提供 Esc/Tab、编辑/导航键、方向键、F1–F12 和系统键；组合键开关默认关闭，所有按键（含 Ctrl/Alt/Shift/Win）点击即独立发送；开启后点击录入/取消选择，点“发送”才统一按下并逆序释放，发送、切换模式后清空选择。全部通过已有 Key 事件与 IME 队列发送，无新增协议。虚拟键盘按钮收起侧栏并直接唤起系统输入法，无本地输入框或发送按钮。组合候选在本地编辑，确认后以 Unicode 文本分片发送；粘贴无固定字符数限制，队列满时按顺序延后发送，退格/回车保持顺序。Windows 主机需同步更新以支持 Text 事件；Linux uinput 暂不支持 Unicode 文本注入。失焦、设备拔出和断开时释放远端输入；进入后台断开，旋转时重建 Surface 并请求关键帧。

实例保存名称、地址和独立串流配置；共享密钥使用 Android Keystore 中的 AES-GCM 密钥加密后保存，不写入日志或发现信息。应用关闭备份，卸载后需要重新创建实例。“设置”页提供新实例的默认串流配置和关于信息。mDNS 仅用于发现，认证和媒体传输使用 rat-session / rat-backend 共享密钥协议，所有媒体载荷使用 ChaCha20-Poly1305 加密、认证并防重放。

## 概览与外设

底栏依次为“概览 / 实例 / 外设 / 设置”。概览展示本机、解码器和 USB Host 能力；没有设备不代表 OTG 已关闭，Android 公共 API 无统一的厂商 OTG 开关查询。实例与外设为空时显示居中背景图标。

外设页只枚举额外物理 USB 设备，如手柄，右侧开关选择并申请 Android USB 授权；键鼠、触屏等 Android Input 设备自动接收。所选设备经 hamster-input 的 AndroidUsbCapture / NusbCapture 进入 Message::Usb 双工通道；USB 与控制/输入分别可靠排序和确认，共用 flight/CDG/pacer 与总积压额度，两端需同步更新，热插拔、关闭开关、失败及断开均释放会话资源；协议不含等时传输。当前选择覆盖设备全部接口，接入期间按 VID/PID 抑制其解析输入，避免双重发送；相同 VID/PID 的解析设备也可能被一起抑制。受控端虚拟 USB 另由受控端实现。

设置 → 输入提供无障碍捕获和键盘映射子菜单。映射按类别逐项选择或捕获，支持自定义来源和“仅显示已修改”，全局保存并在下次采集生效。Activity 在系统返回处理前转发物理键盘事件，无障碍捕获复用同一路径；仅在前台串流采集视图有焦点时接收，默认显式配置“物理 Back → Escape”，可在映射页修改或移除；移除后物理 Back 执行本地返回，恢复默认会重新加入此配置。Back 与 Escape 是独立来源，不做隐式转换；厂商未分发的按键不能保证捕获。串流虚拟键盘通过专用 InputConnection 接收 IME 文本与控制键，不提供远程编辑器周边文本或选区同步。

## 架构与边界

- `app/`：Material 3 UI、ViewModel、系统 NSD 发现、SurfaceView / MediaCodec 视频解码、AudioTrack PCM S16LE 播放。
- `native/`：JNI + rat-session / rat-backend 会话、认证、UDP 重组、hamster-input 采集和统计；JNI 在专用网络线程运行，媒体解码不阻塞网络线程，视频/音频队列均有上限。
- I/O 使用 **async-net + async-io + futures-lite（smol 生态）**，未为 Android 引入 Tokio。async-io 在 Android 使用 polling/epoll reactor。
- 不选择 io_uring：Android 普通应用受到 seccomp、SELinux 和厂商内核策略限制，内核版本较新也不保证该接口可用，compio 的 polling fallback 无法保证避免被 seccomp 终止。当前手机内核为 6.6，ADB 无权读取 io_uring_disabled；未将“无法读取”当作支持或禁用的证据。
- HEVC/AV1 原始 access unit 交给 Kotlin MediaCodec。PyroWave 帧通过共享原生 MediaPacket 的单次消费 token 进入 Kotlin 有界队列，消费、丢弃和关闭均释放 token，避免编码载荷 byte[] 往返；MediaCodec、音频及 CPU 像素回传仍有复制。PyroWave GPU 会话在与 Android Surface 兼容的 Vulkan 设备上解码到纹理，再直接缩放绘制并提交显示，省去整帧 GPU 读回、JNI IntArray 和 Bitmap/Canvas。优先 Mailbox，设备不支持时使用 FIFO，并请求一帧的显示队列；超时/遮挡跳过当前独立帧。Auto 仅初始化失败时回退 CPU/Bitmap；HardwareOnly 不回退，Software 不创建 GPU，运行中错误结束会话。Surface 重建时释放旧渲染器和 native window 引用。解码在媒体线程，网络线程不等待解码；独立帧只保留最新待显示帧。主机端仍有采集读回与编码上传，尚非全链路零拷贝。
- 媒体 UDP socket 请求 4 MiB 接收缓冲，系统可能限制实际大小；读取仍立即进行，原有重组截止时间不变。这用于吸收大帧分片的短时突发，不是增加播放等待。
- 分辨率预设覆盖 720p–8K，可自定义偶数宽高 2–8192；帧率可自定义 1–240；码率精确到 kbps，可输入 64–500000 kbps（0.064–500 Mbps），并提供高码率预设。上述为当前 SDK 的有效范围，设备/主机后端可能有更低限制。
- 音频支持 Opus / PCM S16LE；系统音频解码后由 AudioTrack 播放。麦克风使用 Android AudioRecord，连接前申请 RECORD_AUDIO，协商授权后按 20 ms PCM 帧编码到 Microphone 上行音轨；仅在 Ready 和初始隐私确认完成后开始录音，断开时停止并释放。有界麦克风队列满时丢最旧音频，输入生命周期事件仍保持顺序。USB 经 hamster-input 的 Android 授权 FD / nusb 后端处理，不依赖受控端是否已经完成虚拟 USB。隐私预设通过 SetPrivacy/PrivacyApplied 确认。尚无自动重连或完整音视频同步时钟。
- 支持按方向协商 CDG 与 RS FEC，默认下行 CDG 开、上行关，双向 FEC 关；高级配置可选择 RS 数据/校验片数及重组期限。音频实际组装期限不超过 40 ms。不包含 NAT 穿透；实时性能受网络、调度及 wheel 采集/编码后端限制。视频队列溢出会丢弃积压并请求关键帧，断开会话时限时发送 ReleaseAll 和 Close。
- NDK 链接器设置 16KB ELF 页面兼容，APK 使用 AGP 的现代 JNI 打包方式。

## 检查

```powershell
cargo test -p hamster-android-native
cargo clippy -p hamster-android-native --all-targets -- -D warnings
.\gradlew.bat :app:assembleDebug :app:lintDebug
```

Rust 测试包含密钥/地址校验、队列上限，以及真实加密 UDP 回环的握手、媒体交付和断开释放输入。真机启动验证不等于已验证与真实桌面主机端到端串流。

Debug APK 自带独立 JNI / Keystore / 实例与设备存储、映射解析和采集初始化冒烟检查（测试使用独立存储，不修改用户实例）：

```powershell
adb shell am instrument -w moe.rosmontis.hamster/.NativeSmokeInstrumentation
```

检查输出中的 passed=true。

默认串流配置位于设置子页面；已有实例使用独立全屏编辑页，基础配置展开、高级配置折叠。两页均编辑本地草稿，有改动才出现“保存”，保存后返回；“默认”只恢复草稿，实例使用当前全局默认，全局配置使用内置预设，均保留地址。未保存退出需确认放弃。实例与外设管理页不显示数量，概览保留统计。
概览在后台实际创建并释放 720p PyroWave 解码器，显示选中的 GPU / CPU 后端；结果是本机初始化探测，实际会话按协商参数重新初始化。HEVC / AV1 显示系统默认解码器名称与软硬件类型。音频支持 Opus（libopus）和 PCM S16LE，实例与默认配置中可选择；默认 Opus。两种音频均在 JNI 会话解码为 PCM S16LE，再交给 AudioTrack。实例持久化保存独立音频与传输配置；已有格式的兼容读取以 InstanceStore 的当前实现为准，默认配置仅用于新实例或显式恢复草稿。
设置首页的解码后端提供全局优先级，保存后重新探测概览并用于后续连接：PyroWave 为 GPU 优先（初始化失败回退 CPU）/ 仅 GPU / 仅 CPU；HEVC、AV1 为硬件优先 / 仅硬件 / 仅软件。Android 的 HEVC/AV1 使用 MediaCodec，采用与 SDK FFmpeg 一致的策略语义，并未链接 FFmpeg。自动模式会在初始化失败时尝试下一解码器；运行中解码失败会停止会话。概览中 PyroWave 与 HEVC/AV1 使用同一视频图标，PCM 与 Opus 使用同一音频图标。
Ready、麦克风与 USB 的本轮验证：native 27 项、session 26 项单元通过；native/session 本机及 native Android 目标严格 Clippy、assembleDebug/lintDebug 通过。HA21F8AS 实机 instrumentation passed=true，包含 Surface/PyroWave CPU/AudioTrack 的 Ready 前准备和 AudioRecord 48 kHz 双声道采集。另经独立 rat 测试主机验证 GameSir G7 SE 的真实 USB GET_DESCRIPTOR、接口 0 Claim/Release 和三帧麦克风 Opus 上行解码；未验证手柄按键、震动、持续 USB 数据吞吐或受控端虚拟 USB 驱动。

可选实物测试需显式执行：电脑先运行 `cargo test -p hamster-android-native --test tablet_io -- --ignored --nocapture`，再在同网平板执行 `adb shell am instrument -w -e physical_endpoint 电脑IP:24802 moe.rosmontis.hamster/.NativeSmokeInstrumentation` 并确认指定 GameSir 手柄的 OS USB 授权。该短时测试主机只使用公开的隔离测试凭据，不读取用户实例、密钥或存储设备；麦克风检查需要预先授予 RECORD_AUDIO，测试不保存录音。

Debug 性能测试可通过 MediaPerformanceInstrumentation 的 bitrate_kbps 覆盖本次码率；pyro_legacy=true 仅用于对照旧 GPU 读回/Bitmap 路径，surface_rebind=true 检查释放后重建与恢复提交。PyroWave 的 rendered 计数表示提交给显示的次数；GPU 路径 output_measurement=gpu_submission，收包到提交的时间不代表 GPU 完成或屏幕延迟。原始性能结果与验证边界见根 AGENTS.md。
