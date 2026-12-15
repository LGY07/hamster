# rat-core

共享基本类型和扩展契约，不依赖会话层、实现后端或运行时。

| feature | 内容 | 环境要求 |
| --- | --- | --- |
| 默认（无 feature） | 编码/加密标识、媒体格式、权限、角色、设备 ID、触点、USB 请求/完成、Security/PacketCipher | no_std，无 alloc |
| alloc | 自有输入/USB/媒体消息、能力列表、配置、编解码和宿主接口、静态后端组合 | no_std + alloc |
| std | UDP/Timer 自有缓冲契约和 I/O 错误 | std，包含 alloc |

PacketCipher 使用调用者提供的切片，尾部预留 TAG_LEN 字节，无需分配。默认错误诊断持有静态字符串；alloc 模式使用 String。编码器 encode/flush 返回 MediaPackets（SmallVec<[MediaPacket; 1]>），单包内联，多包可堆分配；解码器仍返回 Vec。自有消息使用 Vec/String/Bytes，因此放在 alloc feature 下。UDP 契约使用 std::io 和 compio-buf，目前需要 std。

```toml
[dependencies]
rat-core = { path = "../rat-core", default-features = false }
```

基本类型的 Serde 字段和枚举顺序不因拆分改变。协议布局见 [协议文档](../../docs/PROTOCOL.zh-CN.md)。
