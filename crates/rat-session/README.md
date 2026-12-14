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
