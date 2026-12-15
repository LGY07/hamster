# rat-session

连接、鉴权握手、能力选择、会话编解码初始化、UDP 分片/可靠重传、同端口并发监听与 mDNS 发现。依赖 rat-core/std，生产依赖不包含 rat-backend，不选择内置运行时或编解码器。

mDNS 注册与浏览统一由本 crate 实现。`discovery::publish::<S>(name, hostname, bound_address, timeout)` 在阻塞工作线程等待本机公告确认，支持通配监听地址按 IP 地址族选择网卡，返回的 `Publication` 在销毁时关闭公告；本机确认不代表远端已收到。应用只提供产品身份和实际绑定地址，无需直接依赖 mdns-sd。

应用通过 SessionBuilder/HostBuilder 注册 rat-core 的编解码、安全和 UDP trait 实现。HostBuilder.authentication 接受任意 Security；PreparedHost<V, A, S> 保留具体安全类型。

```rust
use rat_core::{config::HostConfig, codec::{VideoCodecBackend, AudioCodecBackend}};
use rat_backend::security::Psk;
use rat_session::session::HostBuilder;

fn prepare<V: VideoCodecBackend, A: AudioCodecBackend>(config: HostConfig, video: V, audio: A) {
    let _host = HostBuilder::new(config)
        .video(video).audio(audio)
        .authentication(Psk::new([7; 32])).build();
}
```

示例密钥仅说明接口；实际使用带外随机 PSK。接口说明见本 crate 的 Rust 文档注释，协议阶段及字节布局见 [协议](../../docs/PROTOCOL.zh-CN.md)。

集成测试和 loopback 示例位于本 crate。test-pcm、test-async-net、test-tokio、test-compio、test-ffmpeg 仅配置 dev-dependency 的实现，生产依赖不包含 rat-backend。

```sh
cargo test -p rat-session --features test-pcm,test-async-net,test-tokio,test-compio
cargo run -p rat-session --features test-pcm,test-async-net,test-ffmpeg --example loopback -- hevc
```

传输实现按配置、统计、线格式和回归测试拆为 transport/ 子模块，公开 API 路径保持不变。当前上下行调度、可靠共享预算及恢复限制见 [数据路径](../../AGENTS.md#数据路径调度与资源边界)，工作区依赖边界见 [项目结构](../../AGENTS.md#项目结构与职责)。

USB 使用独立可靠通道，与控制/输入分别排序、确认和重试；媒体和两个可靠通道共用 flight/GCC/pacer 与有界总积压，USB 不能占满非 USB 的准入空间。pending_controls() 继续表示全部可靠消息积压。Reliable/Ack 新增通道字段，开发期版本仍为 1，两端构建须同步更新。

连接地址支持：`SessionBuilder::connect_host::<U>("host.example:24800")`（PreparedSession 同名方法）通过系统 DNS 解析，使用统一 `blocking` 池，最多等待 5 秒。IPv4 与 `[IPv6]:端口` 也可使用此入口；原 `connect(SocketAddr)` API 保留。解析结果按系统顺序选择首个与 `Config.bind` 地址族相同的可用地址，不自动重试其他地址。需要自定义 selection/prepare 时，先调用 `session::address::resolve::<U::Timer>`，按绑定地址族选择，再调用原有连接接口。主机名不替代密钥认证；协议版本与线格式不变。

GCC 核心算法由 [rat-gcc](../rat-gcc/README.md) 提供，固定上游版本及验证边界见其说明。认证逐包到达反馈驱动时延/吞吐/丢包与探测；恢复调度按 RTT 和帧剩余期限优先 ARQ 或协商上限内的 RS。开发期 VERSION 仍为 1，但 GCC 参数、MediaAck 时间戳与探测报文线格式已变化，主机与客户端须同步更新。Android 已保存 CDG 设置仅在本地迁移共享参数，旧主机不兼容。
