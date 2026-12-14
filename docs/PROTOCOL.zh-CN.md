# Rat Stream Protocol v1

本文规定报文、阶段、数据布局及合法性约束。主控端发起连接并选择会话参数；受控端声明可用能力。协议版本为 1；开发期线格式变更不保证与旧构建兼容。

## 编码约定

HELLO、REPLY、CREDENTIAL_REJECTED 和加密数据报包头使用下文指定的固定布局。其余结构使用 **postcard 1.x 原始编码**，不使用
COBS；解码后存在尾随字节则拒绝。

| 逻辑类型              | 线上编码                                              |
|-----------------------|-------------------------------------------------------|
| u8 / i8               | 一个字节；i8 为补码                                   |
| u16 / u32 / u64       | unsigned LEB128，低 7 位组优先，最高位表示后续字节    |
| i16 / i32 / i64       | ZigZag 后按 unsigned LEB128 编码                      |
| bool                  | 00 或 01                                              |
| 枚举                  | 从 0 开始的变体编号（变长无符号整数），后接该变体字段 |
| 结构体 / 元组         | 按本文字段顺序拼接，无字段名、填充或整体长度          |
| [T;N]                 | 恰好 N 个元素，无长度前缀                             |
| Vec<T>                | 元素数量（变长无符号整数），后接各元素                |
| String                | UTF-8 字节数（变长无符号整数），后接 UTF-8 字节       |
| Option<T>             | 00 表示无值；01 后接 T 表示有值                       |
| DeviceId / TransferId | 按 u64 编码，无额外封装                               |

下文 `字段:类型` 按顺序排列。u16/u32/u64 默认表示上述变长编码，只有明确标注 BE/LE 的字段使用固定宽度大端/小端。`Vec<u8>`
表示带长度前缀的字节序列。

## 阶段总览

```text
主控端                                      受控端
  | -- HELLO(mode, client_nonce, token_id) ------------> |
  | <-- REPLY(mode, client_nonce, server_nonce, token_id) |
  |              双方派生方向密钥              |
  | -- Authenticate（加密认证证明）-----------> |
  |                         验证主控端身份成功  |
  | <-- Capabilities（完整可用能力）----------- |
  | 验证受控端身份成功                          |
  | -- Selection（唯一一份会话选择）----------> |
  |              各自准备所选参数              |
  | -- Ready --------------------------------> |
  | <-- Ready -------------------------------- |
  |                  会话数据                  |
```

两个 Ready 没有先后依赖：任一端准备好即可发送。双方均须已发送自身 Ready 并收到对方 Ready 才完成握手。受控端只验证主控端选择，不发送
Selected、不重新选择、不回传媒体参数或裁剪权限。无法接受选择时发送 Rejected 并结束握手。

HELLO/REPLY 未认证，不能据此执行输入、USB 或隐私操作。Authenticate 起的全部消息使用加密数据报和可靠控制通道。受控端收到合法
Authenticate 后才披露能力；主控端收到合法 Capabilities 时确认受控端身份，不另设鉴权成功确认消息。

## 阶段一：随机数交换

HELLO：主控端 → 受控端，恰好 53 字节。

| 偏移 | 长度 | 字段                           |
|------|------|--------------------------------|
| 0    | 4    | ASCII `RSH1`                   |
| 4    | 1    | mode:u8                        |
| 5    | 32   | client_nonce:[u8;32]           |
| 37   | 16   | token_id:[u8;16]，公开凭据标识 |

REPLY：受控端 → 主控端，恰好 85 字节。

| 偏移 | 长度 | 字段                     |
|------|------|--------------------------|
| 0    | 4    | ASCII `RSA1`             |
| 4    | 1    | mode:u8，须与 HELLO 一致 |
| 5    | 32   | client_nonce，原样回显   |
| 37   | 32   | server_nonce:[u8;32]     |
| 69   | 16   | token_id，原样回显       |

CREDENTIAL_REJECTED：受控端发现未知 token_id 时返回，恰好 53 字节；布局与 HELLO 相同，仅 magic 改为 ASCII `RSJ1`
。mode、client_nonce、token_id 均原样回显。主控端仅接受来自目标地址且全部回显字段匹配当前 HELLO 的拒绝，返回
`Error::CredentialRejected`；未知标识不建立候选会话，也不占用会话名额。响应不大于请求。此响应未认证，只表示对端声称凭据不被识别，不能证明身份或授予权限；hamster
的 token_id 由共享密钥派生，因此界面提示检查实例密钥。显式指定相同 token_id 但 PSK 不同的情况仍会在加密认证阶段超时，不能由本响应识别。

mode=1 表示 ChaCha20-Poly1305；其余值拒绝，不降级。两个 nonce 均为密码学随机数。主控端约每 100ms 重发 HELLO，最多等待 5 秒；重复
HELLO 对应同一 REPLY。该阶段仅建立候选会话，不证明身份。

## 阶段二：密钥派生与身份认证

每个 token_id 对应独立的随机 32 字节 PSK 和权限上限。token_id 不是秘密，不构成身份凭据；未知标识不建立候选会话。主控端验证
REPLY 的 mode、client_nonce 和 token_id 与 HELLO 一致。hamster-wheel 从 PSK 的 SHA-256 前 16 字节派生 token_id，配置端无需另设
ID。密钥派生为：

```text
salt = client_nonce || server_nonce
IKM = PSK
info = ASCII("rat-stream/udp/v1/session-and-direction-keys") || mode:u8 || token_id:[u8;16]
material = HKDF-SHA256(salt, IKM, info, length=80)
session_id = material[0..16]
主控→受控密钥 = material[16..48]
受控→主控密钥 = material[48..80]
```

主控端发送可靠消息 `Authenticate`，其序列化内容恰为 `00`，没有额外字段。身份凭据由外层 AEAD 标签证明，不发送
PSK。受控端成功校验标签、会话标识、防重放窗口及消息阶段后，才进入能力阶段。错误 PSK 或被篡改的数据报不能推进握手。全零
token_id 表示默认凭据，也参与上述密钥派生；只有完成认证才能将标识视为可信身份。

## 所有认证后阶段的外层布局

UDP payload 最多 1200 字节：

| 偏移 | 长度 | 字段                                    |
|------|------|-----------------------------------------|
| 0    | 4    | ASCII `RSU1`                            |
| 4    | 16   | session_id                              |
| 20   | 8    | packet_sequence:u64 BE，每方向从 0 递增 |
| 28   | 可变 | 加密后的 Datagram                       |
| 末尾 | 16   | ChaCha20-Poly1305 标签                  |

AEAD nonce 为 `0:u32 BE || packet_sequence:u64 BE`；前 28 字节为 AAD。两个方向使用独立密钥，重传必须使用新包序号。序号耗尽前必须结束会话，不能回绕。每方向维护
8192 包防重放窗口（固定 1 KiB 位图），认证失败不能更新窗口。

Datagram 枚举在 Reliable、Ack、Media 后追加 `Feedback`（序号 3）：
`received_frames:u64, received_bytes:u64, received_media_fragments:u64, received_media_fragment_bytes:u64, media_backlog_bytes:u64, feedback_time_ms:u64, expired_frames:u64, received_datagrams:u64, highest_received_sequence:Option<u64>`
。字段是本端累计接收完成的媒体帧数/编码字节数、首次接收的有效媒体分片数及其编码字节数、当前媒体缓冲字节数（未完成重组帧及已完成但尚未消费的媒体）、重组超时帧数、已认证数据报数量及已认证包序号最高值。feedback_time_ms
是本端 Transport 建立后经过的单调毫秒数，只用于计算相邻快照间隔，不跨端比较绝对值。反馈按固定 100 ms
周期发送，即使计数未变化也发送，以便区分停流、静默链路和反馈陈旧。发送端按对端 feedback_time_ms
差值与分片字节差估算接收速率，并按最高序号差和已收数据报数差估算窗口缺失数；这是近似值，受乱序和反馈窗口边界影响。对端通过
`Stats.peer_*` 暴露累计计数与当前缓冲；`peer_missing_datagrams` 是最高序号范围内尚未观察到的序号差值，可能因乱序到达而减少，不是最终丢包计数；
`peer_feedback_age_ms` 是本机测量的反馈年龄；`peer_feedback_round_trip_ms` 是最高已收包从本机发送到反馈到达的时间，包含对端最多约
100 ms 的周期等待，属于 RTT 上界估计。`peer_window_lost_datagrams` 是相邻反馈间按序号跨度估算的新缺失数。Feedback
不确认单帧或分片、不触发媒体重传；CDG 的交付、RTT 与丢包由独立 MediaAck 驱动，Feedback 仅供累计观测。旧 v1
构建不认识该数据报；开发期两端须同步更新。

Datagram 使用以下 postcard 枚举布局：

```text
0 Reliable { id:u64, data:Vec<u8> }
1 Ack(u64)
2 Media { id:u64, index:u32, count:u32, total:u32, data:Vec<u8> }
```

`Reliable.data` 恰含一个 Control 消息：

| 编号 | Control      | 字段            | 合法阶段 / 方向        |
|------|--------------|-----------------|------------------------|
| 0    | Authenticate | 无              | 身份认证；主控 → 受控  |
| 1    | Capabilities | 见阶段三        | 能力声明；受控 → 主控  |
| 2    | Selection    | 见阶段四        | 会话选择；主控 → 受控  |
| 3    | Ready        | 无              | 准备完成；双向         |
| 4    | Data         | message:Message | 会话建立后；按消息方向 |
| 5    | Rejected     | 无              | 认证后拒绝握手；双向   |

枚举编号是线格式的一部分。`Ready` 编码为 `03`，`Rejected` 为 `05`；不携带空结构长度。除 Rejected 外，握手消息必须符合当前阶段；会话建立前不交付
Data 或 Media。

## 阶段三：受控端完整能力

受控端鉴权成功后发送一次 Capabilities，其中权限为当前 Token 上限、受控端策略与实际支持能力的交集。完整能力仅指该身份可用的能力，不披露其他
Token 权限；Selection 超出此能力时拒绝，不静默缩减。

Capabilities 布局：

```text
01
version:u16
video_codecs:Vec<VideoCodec>
audio_codecs:Vec<AudioCodec>
encryption_modes:Vec<Encryption>
input:Permissions
transport:TransportCapabilities
```

列表表示本次连接的全部可用编码、安全模式和允许权限，不表示偏好顺序。三种列表各有 1–16 项；version 必须为
1。权限声明已经包含受控端授权限制，未授予的权限必须为 false。能力包在受控→主控方向密钥下认证，因此同时完成受控端身份证明。

```text
VideoCodec: 0 HEVC, 1 AV1, 2 PyroWave
AudioCodec: 0 PCM S16LE, 1 Opus
Encryption: 0 ChaCha20Poly1305
Permissions:
  keyboard:bool, mouse:bool, touchpad:bool, touchscreen:bool,
  usb:bool, microphone:bool, privacy:bool
```

注意 Encryption 的 postcard 编号为 0，而 HELLO/REPLY 固定 mode 字节为
1。这是两套不同字段，不能互换。媒体数值参数使用下一阶段列出的协议范围；本版能力包不携带额外的设备特定数值范围。

## 阶段四：主控端选择

主控端发送唯一一份 Selection：

```text
02
version:u16
encryption:Encryption
video_codecs:Vec<VideoCodec>
video:VideoFormat
audio:AudioFormat
permissions:Permissions
transport:TransportConfig

VideoFormat:
  codec:VideoCodec, width:u32, height:u32, fps:u32, bitrate_kbps:u32
AudioFormat:
  codec:AudioCodec, sample_rate:u32, channels:u8
```

`video_codecs` 为主控端可接收的视频编码列表，1–16 项，必须包含 `video.codec`；最终编码仅由 `video.codec` 指定，不允许受控端从列表重新选择。

选择约束：

- version=1；encryption 必须与 HELLO 的模式对应，并属于能力声明。
- video.codec、audio.codec 必须属于受控端的相应列表。
- permissions 必须为能力权限的子集，不允许静默取交集。
- width、height 为 2–8192 的偶数；fps 为 1–240；bitrate_kbps 为 64–500000。
- sample_rate 为 8000、12000、16000、24000、44100、48000 或 96000；channels 为 1 或 2；Opus 必须为 48000Hz。

主控端也必须能够接收所选格式。任一端无法准备所选参数时拒绝；禁止回退编码、降低尺寸/帧率/码率或替换权限后继续握手。

## 阶段五：双方 Ready

双方完成所选参数准备后各发送一次 `Ready`（`03`）。Ready 表示接受同一份 Selection 并已准备就绪，不携带新的选择。只有发送和接收
Ready 均完成，才允许交付会话消息。

任一认证后的握手阶段均可发送 `Rejected`（`05`）终止；无附加字段。等待下一握手消息最多 5 秒；无效认证包不推进阶段、不重置等待预算。可靠
ACK 仅确认消息接收，不表示鉴权成功、选择被接受或对端 Ready。

## 阶段六：会话消息

可靠控制中使用 `Data`：`04 || Message`；媒体使用 Datagram.Media 分片，重组结果为 MediaPacket，不嵌套 Data 或 Message 编号。

| 序号 | Message                      | 方向                                  |
|------|------------------------------|---------------------------------------|
| 0    | Media(MediaPacket)           | 线上使用 Media 分片，不放入 Reliable  |
| 1    | Input(InputEvent)            | 主控 → 受控                           |
| 2    | SetPrivacy(PrivacyState)     | 主控 → 受控                           |
| 3    | PrivacyApplied(PrivacyState) | 受控 → 主控，操作成功后确认           |
| 4    | RequestKeyframe              | 主控 → 受控                           |
| 5/6  | Ping(u64) / Pong(u64)        | 双向                                  |
| 7    | Close { reason:String }      | 双向，reason 最长 256 字节            |
| 8    | Usb(UsbMessage)              | 双向，需 usb 权限；各子消息方向见下文 |

```text
PrivacyState: black_screen:bool, mute_local_audio:bool
MediaPacket: track:Track, timestamp_us:u64, keyframe:bool, data:Vec<u8>
Track: 0 Video, 1 SystemAudio, 2 Microphone
```

`black_screen` 表示本地画面隐私，具体实现由受控端决定，不协商显示器电源策略。Windows wheel 先启用排除于采集的黑屏遮罩，再尽力请求显示器休眠；关屏失败或显示器被输入唤醒时仍保留遮罩。`PrivacyApplied` 确认遮罩状态，不保证物理显示器已断电。取消隐私或清理会话时请求恢复显示。会话首次成功应用的隐私请求若开启黑屏，则该会话退出、断连或错误清理时先请求 Windows 锁屏，等待锁定确认（最多 2 秒）后再恢复显示并移除遮罩；后续切换隐私不改变该策略，仅静音不触发锁屏。锁屏失败或确认超时会记录错误，仍继续资源清理；强杀进程不保证锁屏或恢复。

视频和系统音频由受控端发送，麦克风由主控端发送。输入、麦克风、隐私按协商权限检查。时间戳为媒体时钟的相对微秒。

```text
InputEvent:
  0 Key { usage:u16, pressed:bool }
  1 MouseMove { dx:i32, dy:i32 }
  2 MouseAbsolute { x:u16, y:u16 }
  3 MouseButton { button:u8, pressed:bool }
  4 MouseWheel { horizontal:i16, vertical:i16 }
  5 Touchpad { device:DeviceId, event:TouchpadEvent }
  6 Touchscreen(TouchFrame)
  7 ReleaseAll
  8 Text(String)
```

键码使用 USB HID usage page 0x07；绝对鼠标坐标归一化为 0–65535。滚轮单位为格。ReleaseAll 无需设备权限，取消所有保持中的按键、鼠标按钮和触点。手柄及其他
USB 设备使用独立透传。

`Text` 是输入法已提交的 UTF-8 文本，受 `permissions.keyboard` 限制，使用可靠控制按序交付。每条正文必须为 1–256 字节有效
UTF-8，禁止 NUL；String 按 postcard 的字节长度 varint 后接 UTF-8 字节编码。分片必须位于 Unicode
标量边界。该限制属于单包预算，不是一次输入或粘贴的长度上限；发送方可缓存整次提交，按接收预算分批发送，队列满时继续驱动网络后重试，不能重复发送已经入队的片段。

输入法组合候选保留在主控端，只发送确认后的文本；退格、前向删除、回车等控制按键使用 `Key` 并与文本片段保持顺序。文本事件不读写受控端剪贴板。Windows
后端通过 Unicode SendInput 注入；Linux uinput 不提供通用 Unicode 文本提交，目前明确返回 Unsupported，不能将键盘权限等同
Unicode 注入支持。

`Text` 追加在枚举尾部，已有事件编号 0–7 不变，开发期协议版本仍为 1；旧构建不能解析编号 8，使用虚拟键盘文本功能时主控和受控端必须同步更新。ACK
只证明协议接收，不证明文字已进入目标应用。

## 可靠控制

每方向独立 reliable id，从 0 递增；32 条有界滑动窗口，ACK(id) 独立确认已接收的消息；接收端最多缓存 expected..expected+31，仍严格按 id 交付。应用背压时不确认无法缓存的消息。初始 RTO 80 ms；无重传 ACK 采样 RTT，SRTT/RTTVAR 按 1/8、1/4 平滑，RTO=clamp(SRTT+4×RTTVAR,40 ms,2 s)，重试按 2 倍退避（最多 16 倍）；首次发送后 5 秒未确认则会话失败。

接收窗口内消息时缓存并 ACK，连续前缀按序交付；较小 id 仅重发 ACK；超出窗口的 id 忽略。接收队列满时不确认新控制消息。ACK 只表示协议接收，不代表
OS 操作完成。

## 媒体载荷与分片约束

每片最多 1000 字节，`count=ceil(total/1000)`，index 从 0 开始，末片可更短。同一帧的 id/count/total 必须一致；每方向所有轨道共用
media id。

ProtectedMedia 按轨排序，期限内可通过 MediaNack 选择性补发数据片。旧 Media 分支保留无重传行为。HEVC 使用 Annex B，AV1 使用 OBU；关键帧应携带解码所需参数。PCM 使用交错小端采样块，Opus
使用单个编码包。PyroWave 使用 v1 原始帧：一个 8 字节 StartOfFrame 头及其声明的全部 block（各含块头），不含 PWV1 文件容器；每个
MediaPacket 恰含一帧。采用 YUV 4:4:4、BT.709 矩阵、limited range、sRGB 色域及传递函数、center chroma
siting。所有帧为独立关键帧，keyframe=true；尺寸必须与协商结果一致。接收端拒绝截断、嵌套帧头及块数量不符。

| 项目          | 上限/行为                                      |
|---------------|------------------------------------------------|
| 序列化媒体帧  | 16 MiB；原始 data 上限减去 1024 字节元数据预算 |
| 重组          | 150 ms，最多并行 8 帧                          |
| 可靠控制 data | 最多 1000 字节                                 |
| 心跳          | 每秒 Ping，10 秒无合法消息则超时               |

超限或过期媒体丢弃；接收端可发送 RequestKeyframe 请求新的关键帧。

本版支持可选 RS FEC 和 CDG 拥塞控制；不支持 NAT 穿透或地址迁移。PSK 不提供前向保密；初始握手没有 cookie，伪造 HELLO 可能占用 listener
至超时。

## 触控数据布局

```text
DeviceId: u64，会话内设备脱离后不得复用
TouchFrame: device:DeviceId, contacts:Vec<TouchContact>
TouchContact: id:u32, phase:ContactPhase, x:u16, y:u16, pressure:Option<u16>
ContactPhase: 0 Down, 1 Move, 2 Up, 3 Cancel
TouchpadEvent:
  0 Motion { dx:i32, dy:i32 }
  1 Scroll { horizontal:i16, vertical:i16 }
  2 Button { button:u8, pressed:bool }
  3 Contacts(Vec<TouchContact>)
```

触控板和触屏分别使用 touchpad / touchscreen 权限。每帧包含发生变化的触点，1–16 个，同帧 ID 不重复；ID 在 Down 到 Up/Cancel
之间稳定。坐标及可选压力归一化至 0–65535。跨帧触点状态必须保持合法。仅有解释后的触控板事件时使用
Motion/Scroll/Button，不伪造原始接触点。

## USB 数据布局

```text
UsbMessage:
  0 Attach(UsbDevice)                         主控 -> 受控
  1 Detach { device:DeviceId }                 主控 -> 受控
  2 Request(UsbRequest)                       受控 -> 主控
  3 Data(UsbData)                             双向
  4 Complete(UsbCompletion)                   主控 -> 受控
UsbDevice: id:DeviceId, speed:UsbSpeed, descriptor:[u8;18]
UsbSpeed: 0 Low, 1 Full, 2 High, 3 Super, 4 SuperPlus
TransferId: u64，每次设备连接内不得复用
UsbRequest: device:DeviceId, id:TransferId, timeout_ms:u32, operation:UsbOperation
UsbOperation:
  0 Control { setup:[u8;8] }
  1 Transfer { endpoint:u8, kind:TransferKind, length:u32 }
  2 ClaimInterface { interface:u8 }
  3 ReleaseInterface { interface:u8 }
  4 SetConfiguration { configuration:u8 }
  5 SetAlternateSetting { interface:u8, alternate:u8 }
  6 ClearHalt { endpoint:u8 }
  7 Reset
  8 Cancel { transfer:TransferId }
TransferKind: 0 Bulk, 1 Interrupt
UsbData: device:DeviceId, transfer:TransferId, offset:u32, data:Vec<u8>
UsbCompletion: device:DeviceId, transfer:TransferId, status:UsbStatus, actual_length:u32
UsbStatus: 0 Success, 1 Stall, 2 Cancelled, 3 TimedOut, 4 Disconnected,
           5 Unsupported, 6 PermissionDenied, 7 Error
```

主控持有物理 USB，受控端发起 USB 请求。Attach 携带原始 USB device descriptor（18 字节，类型 1）；配置、字符串及其他描述符通过
Control 请求获取。setup 保持 USB 小端序，bmRequestType 决定方向，wLength 决定长度；非控制端点使用地址的方向位且端点号必须非零。当前不定义等时传输，不支持的操作必须返回
Unsupported。

请求 timeout_ms 为 1–60000，普通传输最长 1 MiB；Control 最长由 u16 wLength 决定。Data 每片 1–512 字节，offset
从零连续递增，保持单条可靠消息低于 1000 字节上限。OUT 数据由受控端发送，物理端收齐声明长度后提交；零长度操作无需 Data。IN
数据由主控发送，先发送全部实际数据，再发送 Complete；短传输有效，actual_length 也可包含失败前的部分传输。非数据操作
actual_length 为零。

接口独占、设备存活、ID 唯一性、数据方向、连续偏移、请求长度、完成长度及每请求恰好一次完成均为协议约束；接收方必须验证字段、权限、方向和请求状态。Cancel
自身具有独立请求 ID，目标请求仍需完成；完成与取消竞态不得重复完成。Detach
终止该设备所有未完成请求并释放占用，后续迟到数据不得注入新设备。会话断开同样释放接口及虚拟设备。重传 ACK 只确认接收，不代表
USB 操作完成。

ReleaseAll 只结束解析输入的保持状态，不断开 USB 透传设备。

## 发现

mDNS 服务为 `_ratstream._udp.local.`，地址和端口指向 UDP 会话入口。TXT 为 `version=1`、`authentication=psk`、
`encryption=chacha20_poly1305`；不发布密钥。发现信息不证明身份，不替代阶段二的认证。

## 序列化校验样本

以下均为加密前的 postcard 字节，不含 UDP 包头或 AEAD 标签：

```text
Authenticate                   00
Ready                          03
Rejected                       05
Datagram.Ack(300)               01 AC 02
InputEvent.MouseWheel(-1, 1)    04 01 02
Control.Data(Input(ReleaseAll)) 04 01 07
Selection(HEVC 2x2, 1fps, 64kbps; PCM 8000Hz mono; all permissions false):
02 01 00 01 00 00 02 02 01 40 00 C0 3E 01 00 00 00 00 00 00 00 96 01 01 00 14 0A 02 F4 03 00 00 00 00 00 00 32 40 CD 3B 7F 66 9E A0 E6 3F 00 00 00 00 00 00 E0 3F 64 01 05 E8 07 96 01 00 00 14 0A 02 F4 03 00 00 00 00 00 00 32 40 CD 3B 7F 66 9E A0 E6 3F 00 00 00 00 00 00 E0 3F 64 01 05 E8 07
```

## 并发会话

同一受控端 UDP 端口可以服务多个主控端。每个会话独立执行全部握手阶段，并拥有独立的随机数、session_id、方向密钥、包序号、防重放窗口、可靠消息
ID、媒体 ID 和协商参数。

以源 IP:端口与 session_id 共同确定会话归属；源地址或会话标识不匹配的数据报不得交付给其他会话。HELLO 尚无 session_id，以源
IP:端口和 client_nonce 标识候选握手；同一源地址的重复 HELLO 回应原
REPLY，不创建新会话。一个对端的错误、超时或关闭不得终止其他会话。并发上限由受控端决定，超出时可拒绝接入。

会话之间不隐含共享媒体参数或输入状态。显示源是否共享及同时控制的业务规则不属于传输协议。

# 会话协商

主控端决定本次会话参数，受控端决定允许的能力上限。报文编号、字段顺序、编码和超时见本文件前文。

wheel 的 TOML 仅配置 daemon 与 token，不接受 `[stream]`。串流策略由主控端通过 Selection 选择；wheel 的传输能力来自内置实现，不提供 TOML 覆盖入口。SDK 的宿主能力限制接口仍保留，供其他集成声明其实际支持范围。

## 阶段与职责

| 阶段       | 发送方      | 消息及含义                                                                    |
|------------|-------------|-------------------------------------------------------------------------------|
| 随机数交换 | 主控 → 受控 | HELLO：Token 标识、安全模式和主控随机数                                       |
| 随机数交换 | 受控 → 主控 | REPLY：回显 Token 标识、模式、主控随机数并提供受控随机数                      |
| 身份认证   | 主控 → 受控 | Authenticate：以派生密钥加密的身份凭据证明                                    |
| 完整能力   | 受控 → 主控 | Capabilities：该 Token 可用的全部编码、安全模式和授权权限；同时证明受控端身份 |
| 会话选择   | 主控 → 受控 | Selection：精确媒体参数、安全模式和启用权限                                   |
| 准备完成   | 双向        | Ready：接受该选择并已准备就绪                                                 |

受控端验证 Authenticate 成功后才发送能力。声明权限为 Token 权限上限、宿主策略与平台支持的交集，不披露其他 Token 的权限。受控端不发送
Selected 或其他选择回执；Ready 不携带媒体参数，也不修改主控端选择。双方 Ready 无先后依赖，任一端须已发送并收到 Ready 才能进入会话。

## 选择约束

主控端选择的视频编码、音频编码及安全模式必须属于能力列表，启用权限必须为声明权限的子集。权限包括键盘、鼠标、触控板、触屏、USB、麦克风和隐私。未授权权限为
false。

视频尺寸、帧率、码率及音频采样率、声道由主控端精确指定，并满足协议范围。受控端只接受或拒绝，不重新选择编码、不降低参数、不裁剪权限。任一端无法准备该选择时发送
Rejected 并结束握手。

## 身份与完整性

HELLO/REPLY 不证明身份。双方使用预共享的随机 32 字节 PSK、Token
标识、两个随机数和模式派生会话标识及独立方向密钥。Authenticate、Capabilities、Selection、Ready、Rejected 都受
ChaCha20-Poly1305 保护，包头参与认证，8192 包窗口防止重放。

鉴权失败不能推进握手，可靠 ACK 不代表选择被接受。没有独立的受控端选择阶段，也没有明文降级。PSK 不提供前向保密。

### CDG 与时钟采样（开发期 v1）

Datagram 追加序号 4 `TimingProbe { sent_us:u64 }` 和序号 5
`TimingReply { sent_us:u64, received_us:u64, replied_us:u64 }`，均经过原有认证与防重放。三个时间戳使用各自 Transport
的单调微秒时钟；请求端记录本地抵达时刻 t4。RTT 为 `(t4-t1)-(t3-t2)`，peer-minus-local offset 为 `((t2-t1)+(t3-t4))/2`
。未知请求、重复响应、不合理处理时间、超过五秒的响应不采纳。响应限频，最多保留八个待采样请求；不为采样重传。

时钟采样两端均最多每 250 ms 请求一次，实际取决于 poll/tick 驱动；合计最多约 16 个请求/响应数据报每秒，每包 UDP payload 小于
100 字节。CDG RTT 改由媒体 ACK 采样。原有累计反馈仍为 100 ms。TimingStats 提供实际采样发包数和 UDP 字节数。所有流量计入
pacing 债务；可靠输入/USB/控制遵守共享 pacing/字节窗口，ACK、反馈和采样允许抢先以驱动恢复。

Datagram 追加序号 6 `MediaAck { ranges:Vec<AckRange>, delay_us:u64 }`，AckRange 按 `first:u64,last:u64` 编码，最多 32
个升序、不重叠的闭区间，使用原有数据报序号，确认媒体及已接受的可靠数据包。收到新数据后最短每 5 ms 批量反馈；最后数据收到后 200 ms 内每 25 ms
重发快照，防止末尾 ACK 丢失锁窗。delay_us 是最大已收数据序号的接收等待时间，最多编码 100000；重复快照不产生重复 RTT 样本。ACK
经过认证和防重放，不触发媒体重传。Stats 暴露在途字节、已确认/丢失分片及实际发送 ACK 包数和 UDP payload 字节。

rat-session 的 enable_cdg 为显式选择。最多追踪 8192 个在途媒体/可靠数据包，发送前按实际数据报字节及网络开销预留；窗口不足时等待
ACK，同时保持控制接收与 tick 驱动。发送额度额外包含 rate×5 ms 的批量 ACK 等待补偿，不提高 pacing 速率；pacing 最多追赶 100
微秒的调度误差，空闲后不积攒无限发送额度。乱序缺口须落后最高确认序号超过 3 且包龄超过 max(9/8 smoothed RTT,20 ms) 才判丢；没有
ACK 的包在 max(4 RTT,200 ms) 后释放。该时间门槛是 UDP 适配参数，可能误判超长乱序；MediaAck 本身不触发补发，补发由 MediaNack 请求。

媒体 ACK 提供交付与扣除 ACK 等待的 RTT；以发送时间边界推进 RTT 轮次，轮次至少 max(RTT,25 ms)，启动轮次至少 8 个 RTT
样本，后续轮次至少 2 个；RTT 按 100 ms 时间常数平滑，避免 ACK 频率改变滤波速度。应用受限综合窗口阻塞、pacing
等待占比（25%）和实际供给速率（目标的 85%），Stats 使用相同判定。应用受限时不据此扩窗；初始窗口最多 10 MSS，按交付增长进入慢启动。HyStart
实现延迟分支：轮次最小 RTT 相比历史基线升高超过 clamp(base RTT/8,4 ms,16 ms) 时退出；批量 ACK 会污染 ACK
train，故未启用该分支。随后使用八轮 min/max 梯度、概率退让、加性增长、shadow window 和无效退让检测；每次延迟退让后至少观察 max
(4 RTT,200 ms)，队列最小 RTT 下降超过 1 ms 表示有效，持续增长不计为无效；连续五次平坦观察允许最多 500 ms 的有限 shadow
恢复，每轮最多补偿 1 MSS，真实丢包清除此状态；保留 1 ms 平均梯度噪声门槛和 200 ms 延迟退让间隔。恢复边界记录退让时已发送的媒体：该批旧包的后续丢失不重复降窗，其
ACK 不长窗，新批次交付后退出恢复。针对无线调度噪声的延迟退让采用 2 ms 平均梯度门槛、500 ms 最小间隔和较低的概率系数（18），每次延迟退让仍将窗口乘以约 0.707；丢包退让仍减半。仍为 CDG UDP 适配，不等同 TCP CDG；复杂网络、公平性和长反馈延迟需受控验证。

wheel 默认启用，用户视频码率作为上限，额外预留协议和音频预算，最低媒体目标降至 256 kbps（仍受最小分片窗口与 RTT
限制，并非任意弱链路保证）。编码器按 5% 变化阈值、至少间隔 250 ms
调整目标；不能动态调整的实现按编码字节预算限制下一次编码，只丢弃尚未编码的旧采集帧，保持已编码参考依赖顺序，待发送编码批次队列最多
1 项以限制排队延迟。

wheel 视频 timestamp_us 使用传输单调时钟，采样点为调用平台 capture 之前，因此包括 capture 调用耗时，并不代表桌面像素实际生成时刻。主控端使用最低
RTT 的短期时钟偏移估算帧龄，附半 RTT 与 200 ppm 漂移 allowance；不是时钟硬件校准或确定的精度保证。时钟样本过期后不显示旧估计。JNI
复用视频回调携带本地采集帧龄与误差估计，不增加逐帧网络数据。Android 每秒更新汇总，帧关联记录最多 128 项；MediaCodec
使用有效渲染时间，厂商时间无效时标记 callback arrival；PyroWave 使用 GPU submission 或 Canvas post，均不能等同屏幕实际发光时间。


## 开发期版本 1：统一传输协商与 RS 恢复（2026-12-14）

版本保持 1，Release 前线格式仍允许调整；不是与旧 v1 构建兼容的迁移实现，双方须同步更新。
Capabilities 末尾追加 TransportCapabilities：cdg:bool, rs:bool, max_data_shards:u8, max_parity_shards:u8。
Selection 的 Offer 末尾追加 TransportConfig，顺序为 downlink:DirectionConfig, uplink:DirectionConfig。
下行是 Host → Controller（视频/系统音频），上行是 Controller → Host（麦克风）。
DirectionConfig 顺序：reassembly_timeout_ms:u64, congestion:CongestionAlgorithm, fec:FecConfig, cdg:CdgParameters。
CongestionAlgorithm 编号 0 Off（固定码率 pacing）、1 Cdg。FecConfig 编号 0 Off、1 Rs { data_shards:u8, parity_shards:u8 }。
RS 参数范围：4..32 数据片、1..8 校验片。默认两个方向均关闭 FEC；下行 CDG 开启，上行 CDG 关闭，重组期限均 150 ms。
CdgParameters 字段顺序与 rat-core/src/transport.rs 一致：initial_rtt_ms:u64, initial_window_packets:u32,
delay_gradient_ms:u32, delay_backoff_interval_ms:u64, delay_probability_factor:f64, delay_backoff_multiplier:f64,
loss_backoff_multiplier:f64, rtt_smoothing_ms:u64, bandwidth_probe:bool, probe_queue_budget_ms:u32, probe_interval_ms:u64。
参数范围在共享类型 validate 中约束。主控选择双方均支持的参数，主机验证能力范围，Ready 确认原 Selection；禁止静默替换。
关闭 CDG 后仍保留固定码率 pacing。拥塞状态由各方向发送端实时计算，主控不设置实时窗口或 RTT。
重组期限作用于该方向接收端。配置仅存在于本次会话，不修改主机 TOML。

新媒体使用 Datagram 编号 7 ProtectedMedia，字段顺序：
track:Track, frame:u64, index:u32, total:u32, group:u8, parity:bool, parity_shards:u8, data:bytes。
frame 是每轨独立且从 0 起始的编码发送序号。数据片 1000 字节，末片按 total 裁短。
group=0、parity_shards=0 表示无 FEC；否则 group 是每组数据片数，parity_shards 是每组校验片数。
每组数据后发送所有校验片，尾组立即补校验；校验片始终 1000 字节，尾数据片编码时补零。
数据片 index 为帧内数据片下标；校验片 index=组序号×parity_shards+组内校验序号。
RS 使用 reed-solomon-erasure 6 的 galois_8 系统码（GF(256)，多项式 0x11d，系统化 Vandermonde 生成矩阵）。
尾组以实际数据片数构建相同 RS 系统码。组内任意最多 parity_shards 个数据/校验丢失可恢复原始数据。
算法配置通过协商确定，同时随媒体包携带解码元数据；双方配置不需要手动保持相同。
所有分片先认证后参与重组；校验占共享媒体 flight/pacing，原始缺包仍计入拥塞控制，恢复不伪造 ACK。
视频最多 64 帧、系统音频和麦克风各 32 帧独立重组额度，数据/位图/校验预留仍受共享 32 MiB 上限；额度是上限，交付仍受配置期限约束。每个编码组只计算一次所有校验并缓存。
按轨序号顺序交付，缺帧等待协商期限，迟到旧帧不会重建。
视频不可恢复损失后丢弃非关键帧并请求关键帧，限频为 max(100 ms,2×探测 RTT)。完整关键帧可在等待至少 20 ms 乱序宽限后跳过损坏参考链。

JSON 配置例（JSON 的 enum 外部标签不等于 Postcard 布局）：
~~~json
{"downlink":{"congestion":"cdg","fec":{"rs":{"data_shards":8,"parity_shards":2}},"reassembly_timeout_ms":500},"uplink":{"congestion":"off","fec":"off"}}
~~~

### 期限内媒体补发（开发期 v1）

追加 Datagram 编号 8 `MediaNack { track, frame:u64, missing:Vec<u32>, remaining_ms:u64 }`，缺片为绝对数据片索引，不请求校验片；每请求 1..64 索引。必须认证及通过防重放。每帧最多两轮，先等 clamp(RTT/4,5 ms,20 ms) 供乱序/RS 恢复；尾片未到时额外等一个宽限。仅当本地剩余期限 > RTT+5 ms 时请求，每维护轮最多一条。完全未见的整帧没有尺寸/分片元数据，暂不请求，按缺帧期限恢复。

发送端缓存最近最多 64 帧和 32 MiB 编码明文，按协商期限淘汰；补发队列最多 128 项，去重并受请求剩余期限及原缓存期限双重限制。每 tick 最多四片，沿用同一 flight/CDG/pacer，使用新认证包序号；不伪造原片 ACK、不掩盖真实丢包。Stats.retransmissions 包含控制重试与媒体补发，不可单独当作 NACK 成功数。FEC 仍默认关闭、固定协商参数，尚无自适应冗余。CDG 反馈黑洞判断改为 max(4×SRTT,500 ms)，保留真实丢包减半策略。

### 丢包观测与音频期限修正（2026-12-14）

媒体ACK同时汇总确认及判丢字节，每 max(8 SRTT,1秒) 观察一次。至少8 MSS确认、丢字节占比≤3%、且周期最低RTT未超过基线 max(2×probe_queue_budget_ms,10ms) 时，将稀疏丢包保留为丢失统计但不再逐次减半。其余丢包仍按配置退让；超时flight丢失、反馈黑洞仍直接退让，延迟梯度控制保留。该启发式不能可靠区分所有随机损失和真实拥塞，也未完成公平性验证。

MediaNack只请求已接收的数据片高水位之前的缺片；见到同轨后继帧才可请求上一帧尾片，避免把尚未发出的分片当丢失。音频重组等待取 min(协商期限,40ms)，视频期限不变；当前音频NACK仍按方向期限筛选，但迟到修复片不能复活已交付的帧。


## 本地调度与期限实现（2026-12-14）

线格式与 VERSION=1 不变。两方向分别执行共享调度：视频、系统音频、麦克风独立 FIFO；原始数据、RS 校验、补发共享 pacing/媒体 flight。关闭 CDG 的固定速率同样限制补发和可靠数据。视频组装使用协商期限；音频组装、NACK 可行性及发送缓存统一取 min(协商期限,40ms)。修复每轨最多64片，缓存视频32帧、两条音频轨各16帧，共享32MiB缓存上限。替代历史全局128片补发队列及每tick四片修复的实现说明。

可靠窗口仍使用全局ID与有序交付，窗口内按控制/输入/USB分类选择发送，不代表独立可靠交付通道。ACK与恢复反馈允许抢先发送，字节计入pacing债务；可靠数据同时使用 MediaAck 包级 flight；Ack(id) 只结束消息重试，不额外释放 flight。握手尚未启用 CDG/固定速率时不登记 flight。详细数据路径、取消语义及验证边界见 [DATA-PATH.zh-CN.md](DATA-PATH.zh-CN.md)。

### 2026-12-14：USB 与媒体统一拥塞预算

仍使用 VERSION=1，MediaAck 布局不变，但确认范围增加已接受的 Reliable 包（含已交付消息的新序号重试）；因背压拒收的消息不确认。发送方按每个认证包的实际字节登记，共享媒体/可靠总窗口、pacer、CDG 交付/RTT/丢失反馈。消息 Ack(id) 与包级区间 ACK 独立：前者结束重试，后者只释放对应网络预算；重复区间不重复采样或记账。超时释放网络预算不等于消息交付，可靠重试仍有效。Stats 的 reliable_in_flight_bytes 为总在途的子集，新增 acknowledged_reliable_datagrams/lost_reliable_datagrams，原媒体计数保持媒体专用。两端需同步更新；没有增加协议协商项。

### 内联批次存储（2026-12-14）

ACK内部容器改为四区间内联、最多32区间的有界列表。Postcard仍编码长度及first/last字段序列，0/1/32项与原Vec字节一致；33项在解码时拒绝。Android输入临时四槽批次及编码MediaPackets单包内联仅改变本地存储，不改变消息、顺序或VERSION=1。
