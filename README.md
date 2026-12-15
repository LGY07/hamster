# hamster

自用局域网远程串流工具。

> 本项目大量使用 LLM 开发，代码质量暂未完整审阅

支持：

- Chacha20 加密

- HEVC,AV1,PyroWave 视频编码，Opus 音频编码

- 键盘、鼠标、触屏、触控板输入

- 透传 USB 设备

- 黑屏与静音的隐私保护功能

# Crates

- [hamster-android](android/README.md)：Android 原生主控端（Kotlin / Material 3）
- [hamster-input](crates/hamster-input/README.md)：跨平台输入采集与物理 USB
- [hamster-wheel](crates/hamster-wheel/README.md)：受控端无头守护进程
- [rat-core](crates/rat-core/README.md)：传输协议基本类型与抽象，默认 no_std
- [rat-session](crates/rat-session/README.md)：连接、握手和传输
- [rat-backend](crates/rat-backend/README.md)：编解码、加密和运行时实现

# 使用

> 目前暂未维护协议版本，每次commit都可能导致协议改变，更新需要两端同时更新，确保使用从同一个 Action/Release 下载的版本

## 受控端

1. 下载 Release 或 Action 的 `wheel` 二进制(如果存在)

或使用 cargo 编译安装：

```
cargo build -p hamster-wheel --release
```

2. 生成配置

```
wheel config generate
```

获取配置中的密钥信息用于主控端连接

3. (可选，仅 Windows) 安装 USB 驱动

```
wheel driver install usbip
```

4. 运行

```
wheel
```

可注册服务自动启动：`wheel service install --config wheel.toml`，再运行 `wheel service start`。查询使用
`wheel service status`，停止/卸载使用 `wheel service stop` 和 `wheel service uninstall`。Linux 为 systemd 用户服务，Windows
为原生 SCM 服务（需管理员终端）；详细限制和日志位置见 [wheel 文档](crates/hamster-wheel/README.md)。

## 主控端

目前仅实现 Android 应用，有支持其他平台的计划

下载 Release 或 Action 的安装包(如果存在)并安装

或使用 Gradle 编译
