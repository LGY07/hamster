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

Datagram 使用以下 postcard 枚举布局：

```text
0 Reliable { channel:ReliableChannel, id:u64, data:Vec<u8> }
1 Ack { channel:ReliableChannel, id:u64 }
2 Media { id:u64, index:u32, count:u32, total:u32, data:Vec<u8> }
3 Feedback { received_frames:u64, received_bytes:u64, received_media_fragments:u64,
             received_media_fragment_bytes:u64, media_backlog_bytes:u64, feedback_time_ms:u64,
             expired_frames:u64, received_datagrams:u64, highest_received_sequence:Option<u64> }
4 TimingProbe { sent_us:u64 }
5 TimingReply { sent_us:u64, received_us:u64, replied_us:u64 }
6 MediaAck { ranges:Vec<AckRange>, delay_us:u64, arrivals:Vec<Arrival> }
7 ProtectedMedia { track:Track, frame:u64, index:u32, total:u32, group:u8,
                   parity:bool, parity_shards:u8, data:Vec<u8> }
8 MediaNack { track:Track, frame:u64, missing:Vec<u32>, remaining_ms:u64 }
9 CongestionProbe { data:bytes } // authenticated padding, at most 1000 bytes
Arrival { sequence:u64, received_us:u64 }
AckRange: first:u64, last:u64
ReliableChannel: 0 Control, 1 Usb
```

`Reliable.data` 恰含一个 Control 消息。通道 0 承载握手、控制及输入；通道 1 只承载 Data(Message::Usb)，全部 USB 生命周期、请求、数据和完成消息均走通道 1。消息与通道不匹配时拒绝，不确认。

开发期版本仍为 1；Reliable/Ack 增加 channel 字段，与旧构建不兼容，两端必须同步更新。

Control 布局：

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

可靠控制中使用 `Data`：`04 || Message`；媒体使用 ProtectedMedia 分片（旧 Media 分支仍可接收），重组结果为 MediaPacket，不嵌套 Data 或 Message 编号。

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

`black_screen` 表示本地画面隐私，具体实现由受控端决定，不协商显示器电源策略。`PrivacyApplied` 确认已应用的隐私状态，不保证物理显示器已断电；平台清理、锁屏与恢复策略不属于线格式。当前 Windows 实现先应用采集排除的纯黑遮罩，再请求显示器休眠；输入唤醒后仍保留遮罩，不循环强制关屏。显示器电源请求本身不请求锁屏；会话断开时的既有锁屏策略保留。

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

输入法组合候选保留在主控端，只发送确认后的文本；退格、前向删除、回车等控制按键使用 `Key` 并与文本片段保持顺序。文本事件不读写受控端剪贴板，键盘权限不保证平台支持 Unicode 注入。

`Text` 追加在枚举尾部，已有事件编号 0–7 不变，开发期协议版本仍为 1；旧构建不能解析编号 8，使用虚拟键盘文本功能时主控和受控端必须同步更新。ACK
只证明协议接收，不证明文字已进入目标应用。

## 可靠控制

每方向的 Control 与 Usb 通道分别维护从 0 递增的 reliable id、32 条滑动窗口、expected 序号和重传 RTT 估计。Ack(channel,id) 只确认对应通道的消息；每通道接收端最多缓存 expected..expected+31，并严格按本通道 id 交付。通道间不保证交付顺序：USB 缺片不会形成输入/控制的顺序屏障，控制缺片也不阻塞 USB；USB 各设备仍共用一个有序 USB 通道。应用背压时不确认无法缓存的消息。初始 RTO 80 ms；无重传 ACK 采样 RTT，SRTT/RTTVAR 按 1/8、1/4 平滑，RTO=clamp(SRTT+4×RTTVAR,40 ms,2 s)，重试按 2 倍退避（最多 16 倍）；首次发送后 5 秒未确认则会话失败。

接收窗口内消息时缓存并 ACK，连续前缀按通道内顺序交付；较小 id 仅重发该通道 ACK；超出窗口的 id 忽略。两个通道共用最多 64 条可靠发送积压、64 项接收重排/事件额度及原有内存上限；USB 在发送和接收可靠积压中各最多占 28 项，保留非 USB 准入空间。接收队列满时不确认新消息。所有通道与媒体共用包序号、flight 字节窗口、GCC 与 pacer；通道独立不保证公共预算耗尽时仍能发送。任一可靠通道超时仍结束整个会话。ACK 只表示协议接收，不代表
OS 操作完成。

## 媒体载荷与分片约束

每片最多 1000 字节，index 从 0 开始，末片可更短。旧 Media 的 `count=ceil(total/1000)`，同一帧的 id/count/total 必须一致，所有轨道共用 media id；ProtectedMedia 使用每轨独立 frame 序号，见下文。

ProtectedMedia 按轨排序，期限内可通过 MediaNack 选择性补发数据片。旧 Media 分支保留无重传行为。HEVC 使用 Annex B，AV1 使用 OBU；关键帧应携带解码所需参数。PCM 使用交错小端采样块，Opus
使用单个编码包。PyroWave 使用 v1 原始帧：一个 8 字节 StartOfFrame 头及其声明的全部 block（各含块头），不含 PWV1 文件容器；每个
MediaPacket 恰含一帧。采用 YUV 4:4:4、BT.709 矩阵、limited range、sRGB 色域及传递函数、center chroma
siting。所有帧为独立关键帧，keyframe=true；尺寸必须与协商结果一致。接收端拒绝截断、嵌套帧头及块数量不符。

| 项目          | 上限/行为                                      |
|---------------|------------------------------------------------|
| 序列化媒体帧  | 16 MiB；原始 data 上限减去 1024 字节元数据预算 |
| ProtectedMedia 重组 | 视频按协商期限，音频取 min(协商期限,40 ms)；视频 64 帧、两条音频轨各 32 帧，共享 32 MiB 预留上限 |
| 旧 Media 重组 | 按本地重组期限（默认 150 ms），最多并行 8 帧 |
| 可靠控制 data | 最多 1000 字节                                 |
| 心跳          | 每秒 Ping，10 秒无合法消息则超时               |

超限或过期媒体丢弃；接收端可发送 RequestKeyframe 请求新的关键帧。

本版支持可选 RS FEC 和 GCC 拥塞控制；不支持 NAT 穿透或地址迁移。PSK 不提供前向保密；初始握手没有 cookie，伪造 HELLO 可能占用 listener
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
Datagram.Ack(Control,300)       01 00 AC 02
Datagram.Ack(Usb,300)           01 01 AC 02
InputEvent.MouseWheel(-1, 1)    04 01 02
Control.Data(Input(ReleaseAll)) 04 01 07
Selection(HEVC 2x2, 1fps, 64kbps; PCM 8000Hz mono; all permissions false):
02 01 00 01 00 00 02 02 01 40 00 C0 3E 01 00 00 00 00 00 00 00 96 01 01 00 14 0A 01 96 01 00 00 14 0A 01
```

## 并发会话

同一受控端 UDP 端口可以服务多个主控端。每个会话独立执行全部握手阶段，并拥有独立的随机数、session_id、方向密钥、包序号、防重放窗口、可靠消息
ID、媒体 ID 和协商参数。

以源 IP:端口与 session_id 共同确定会话归属；源地址或会话标识不匹配的数据报不得交付给其他会话。HELLO 尚无 session_id，以源
IP:端口和 client_nonce 标识候选握手；同一源地址的重复 HELLO 回应原
REPLY，不创建新会话。一个对端的错误、超时或关闭不得终止其他会话。并发上限由受控端决定，超出时可拒绝接入。

会话之间不隐含共享媒体参数或输入状态。显示源是否共享及同时控制的业务规则不属于传输协议。

## 双向传输选择

TransportCapabilities 字段顺序：gcc:bool, rs:bool, max_data_shards:u8, max_parity_shards:u8。
TransportConfig 字段顺序：downlink:DirectionConfig, uplink:DirectionConfig。下行为受控→主控的视频/系统音频，上行为主控→受控的麦克风。
DirectionConfig 字段顺序：reassembly_timeout_ms:u64, congestion:CongestionAlgorithm, fec:FecConfig, gcc:GccParameters。
CongestionAlgorithm 编号：0 Off（固定速率 pacing）、1 Gcc。FecConfig 编号：0 Off、1 Rs { data_shards:u8, parity_shards:u8 }。

重组期限为 1–10000 ms，作用于方向接收端；音频实际期限取 min(协商期限,40 ms)。RS 为 4–32 数据片、1–8 校验片，并受能力上限约束。默认下行 GCC 开、上行 GCC 关，双向 FEC 关、重组期限 150 ms。主控只能选择双方支持的参数；无法接受时拒绝，Ready 确认原 Selection，禁止静默替换。

GccParameters 的字段按以下顺序编码：

| 字段 | 类型 | 有效范围 |
| --- | --- | --- |
| initial_rtt_ms | u64 | 1–5000 |
| initial_window_packets | u32 | 2–8192 |
| bandwidth_probe | bool | false / true |

## 分片确认、恢复与采样

ProtectedMedia 的 frame 从 0 起每轨递增。无 FEC 时 group=0、parity_shards=0；启用 RS 时 group 为数据片数，parity_shards 为校验片数，须符合协商数据分组及校验上限。每帧允许 group=0/parity_shards=0 省略 FEC，或使用 1 至协商上限的校验片；同一帧头必须一致。数据片 index 为帧内数据片下标；校验片 index=组序号×parity_shards+组内校验序号。每组数据后发送校验，尾组立即补校验；校验片始终 1000 字节，尾数据片补零参与编码。

RS 使用 GF(256)、多项式 0x11d、系统化 Vandermonde 生成矩阵；尾组以实际数据片数构建系统码。组内任意最多 parity_shards 个数据/校验片丢失可恢复。全部分片须先认证，恢复不伪造原包 ACK。按轨顺序交付，迟到旧帧不复活；视频损失后等待关键帧恢复，完整关键帧可在至少 20 ms 乱序宽限后跳过损坏参考链。RequestKeyframe 最短间隔为 max(100 ms,2×探测 RTT)。

MediaAck 的 arrivals 最多 16 条，按 sequence 严格递增且属于 ranges，received_us 是接收端会话单调微秒时间，不要求两端时钟同步。接收端分批发送全部保留的时间戳（队列上限 8192，每次维护最多 16 批），发送端允许确认先释放 flight、时间戳后到，后到样本不重复计入交付/丢失统计；等待时间戳最多五秒。确认数据报丢失可能丢失部分时间样本。

MediaAck 最多包含 32 个升序、不重叠闭区间，确认媒体及已接受的 Reliable 数据报包序号；背压拒收的消息不确认。delay_us 为最高已收数据序号的接收等待时间，上限 100000。新数据最短每 5 ms 批量确认，末次数据后 200 ms 内每 25 ms 重发快照。重复确认不重复记账。Ack(channel,id) 结束对应通道消息重试，MediaAck 释放对应包的网络预算，两者独立；均不证明应用或 OS 操作完成。

MediaNack 只请求数据片的绝对索引，每请求 1–64 项，不请求校验片。每帧最多两轮；先等待 clamp(RTT/4,5 ms,20 ms) 供乱序/RS 恢复，且剩余期限须大于 RTT+5 ms。只请求已收数据片高水位之前的空洞，见到同轨后继帧后才请求前帧尾片。完全未见的帧没有尺寸元数据，不发送 NACK；补发使用新认证序号并受原帧期限限制。

Feedback 为累计观测，约每 100 ms 发送，不确认分片或触发补发。帧数/字节数为完成接收累计值，分片数/字节数为首次接收有效片累计值；backlog 包括未完成重组及完成待消费媒体。feedback_time_ms 为本端传输建立后的单调毫秒数，仅用于相邻快照差值；highest_received_sequence 为已认证包高水位。缺失序号估计可能因乱序到达而减少，不等于最终丢包数。

TimingProbe/TimingReply 使用各端单调微秒时钟。请求端抵达时间为 t4，RTT=(t4-t1)-(t3-t2)，peer-minus-local offset=((t2-t1)+(t3-t4))/2。未知、重复、不合理处理时间或超过五秒的响应不采纳，不重传采样。每端最多每 250 ms 请求一次；时钟估计与提交时间均不等同物理显示延迟。


GCC 实现位于 rat-gcc，来源与固定 WebRTC main 提交见该 crate README。通过逐包发送/到达时间驱动 InterArrivalDelta、Trendline、AIMD、RobustThroughput、LossBasedBweV2、ALR 和探测控制器；没有引入 RTP/RTCP、ICE 或 WebRTC 会话层。CongestionProbe 与原始媒体、RS、补发、可靠消息共用 flight/pacer，使用独立认证序号，接收后仅触发确认，不交付应用。

恢复策略采用发送端 GCC RTT：≤40 ms 优先 ARQ，≥80 ms 优先 FEC，中间保留滞回（ARQ 保持至60 ms，FEC 保持至60 ms）。ARQ 优先最多连续两片补发后发送原始片，FEC 优先每四片原始片允许一片补发；无原始片时仍允许有效补发。补发预计无法在剩余期限到达时淘汰。已取得 ACK 速率样本、低延迟、丢包≤3%且剩余发送期限足够时可省略每帧 FEC，已取得 ACK 速率样本且期限足够的其他低延迟情况至多一片校验；高延迟保留协商冗余上限。FEC 关闭时不会自动开启，冗余不绕过拥塞预算。此策略属于 hamster 的恢复调度，非 WebRTC GCC 自带的 ARQ/FEC 实现。

开发期协议 VERSION 保持 1；GCC 参数布局、MediaAck 时间戳和 CongestionProbe 是线格式变更，必须同时更新两端，不与旧 CDG 构建互通。
