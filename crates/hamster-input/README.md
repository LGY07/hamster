# hamster-input

跨平台输入采集及物理 USB 后端契约，不选择异步运行时，已有 Android、Linux、Windows 后端；Android 的有限实物验证范围见下文，不能外推为全部平台和设备已验证。

- `capture::InputCapture`：设备枚举、开始/停止采集、热插拔及解析后的键盘、鼠标、触控板、触屏事件。
- `usb::UsbCapture`：物理 USB 枚举、独占接口、请求提交、双向数据及完成事件、取消和释放契约。
- 协议类型使用 `rat_core::input`；权限、消息方向检查、序列化和 UDP 传输仍属于 `rat-core` 与 `rat-session`。

Android 使用 KeyEvent/无障碍、指针捕获、MotionEvent 和 USB 授权接口；Linux 使用 evdev，Windows 使用 Raw Input，物理 USB 使用 nusb。平台授权和 USB 访问能力不能由网络请求替代。Windows USB 访问受 WinUSB 驱动绑定条件限制；Android 使用授权 FD。

应用将 `CaptureEvent::Input.event` 交给 `Session::send(Message::Input(...))`。USB 的物理端事件通过 `Message::Usb` 发送；受控端请求送入 `UsbCapture::submit`，OUT 数据送入 `write_data`。应用负责会话生命周期、背压、接口归属及输入释放，媒体消息仍走现有 Session 分发。远端虚拟 USB 驱动不在本 crate 中。

Linux 使用 async-io 等待 evdev 可读，同步扫描和打开设备使用 blocking::unblock。热插拔目录每秒扫描；输入读取不再定时轮询。USB 等待传输/热插拔事件及最近请求超时，不进行固定间隔轮询。不依赖 Tokio。

Android 的 `android_usb::AndroidUsbCapture` 接收 JavaVM 和 UsbPeripheralManager 全局引用；`synchronize()` 只在选择/授权/热插拔通知后调用。Kotlin 将授权连接复制为自有 FD，Rust 使用 NusbCapture::authorize_fd，按本次设备 lease 管理所有权；Drop 先释放 USB 再恢复解析输入。应用将 Request/Data 转入后端，将 Attach/Detach/Data/Complete 经独立 USB 可靠通道送出（与输入共用网络预算），持续处理 ACK 并限制未确认数量。当前本地选择授权整个设备全部接口，解析输入按 VID/PID 抑制；这会同时影响 VID/PID 相同的解析设备。协议暂不支持等时传输。

HA21F8AS 的 GameSir G7 SE 已验证授权 FD、GET_DESCRIPTOR 和接口 0 Claim/Release 经加密 rat 会话收发成功；不代表按键/震动或受控端虚拟 USB 已验证。显式测试入口与范围见 [Android 文档](../../android/README.md)。
