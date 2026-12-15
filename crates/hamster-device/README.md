# hamster-device

受控端输入应用；公共事件类型来自 `rat-core`，wheel 只负责会话分发及输入工作线程。`DeviceRuntime::input` 校验事件并传递源时间戳，`finish` 同时尝试释放输入和 USB。时间戳来自远端时钟，目前按接收顺序立即应用，不作为本机内核事件时间。

Linux 使用 evdev/uinput，直接创建键盘、相对鼠标、绝对指针及按源设备隔离的触屏/触控板。支持接触点的 Down/Move/Up/Cancel、压力、触控板按键及已解释的移动/滚动；断连时释放所有按键和接触点。触控板接触数据由桌面的 libinput 解释，具体手势取决于合成器配置。输入路径不启动子进程。

运行账户需要读写 `/dev/uinput`。先确保内核加载 `uinput` 模块；设备权限应通过发行版的 udev/服务配置授予专用账户，不要将节点设为所有用户可写。新设备由 udev/libinput 异步识别，创建成功不代表合成器已经接管；首帧和实际桌面兼容性仍需 Linux 真机验证。

Windows 使用 SendInput 支持物理键位、相对/绝对鼠标、五个鼠标按钮及双轴滚轮；CreateSyntheticPointerDevice/InjectSyntheticPointerInput 支持最多 16 点触屏、压力和 Down/Move/Up/Cancel。触屏映射到物理像素虚拟桌面，支持负坐标及混合 DPI，未变化的触点保留在完整帧中，断连取消全部接触。WindowsDevice::new 初始化触控设备，失败返回错误；capabilities 按已初始化后端返回权限。注入需 Windows 10 1809 或更新系统的交互桌面，受 UIPI 完整性级别约束。

Windows wheel 检测到 usbip-win2 驱动和客户端后，会额外挂载 hamster-device 提供的本地 USB Boot HID 键盘。按键状态由 8 字节键盘报告保持，Windows HID 键盘栈负责系统 typematic 重复；Android 重复 KeyEvent 不通过网络转发。驱动不可用时回退到 SendInput。合成键盘与 USB/IP 真实设备桥接并行工作；断连/会话清理会释放所有 HID 按键。该路径目前有 HID 描述符、报告和 USB/IP 请求单元覆盖，尚未在实体 Windows 主机上验证系统枚举及实际长按重复。

Windows 触控板支持已解释的移动、双轴滚动和按钮；原始接触在 device 中解释为单指指针移动与多指滚动，保留小幅移动余量。此路径不创建 Windows Precision Touchpad，不支持其系统三/四指手势或原始触控板设备身份。Linux 保留 uinput 原始触控板，交由 libinput 解释。

DeviceBackend::capabilities 返回实际平台输入能力，wheel 直接使用它注册协商能力，并继续与宿主策略、Token 权限求交。USB、麦克风和隐私控制未实现时不声明支持。

USB 虚拟接入使用 `usbip::UsbIpBridge`：仅监听随机 IPv4 回环端口，将本机 USB/IP 1.1.1 请求转换为已有 rat USB 请求/数据/完成消息。Linux 使用内核 `vhci-hcd` 的 sysfs 接口（不启动 `usbip` 子进程），Windows 使用 [usbip-win2](https://github.com/vadimgrn/usbip-win2) 的 `usbip2_ude` 驱动及 `usbip.exe`。wheel 负责泵送请求和会话反向发送，网络认证与权限继续由 rat 管理，不开放 LAN USB/IP 端口。

Linux 需管理员预先加载 `vhci-hcd`，无需安装 `usbip` 命令。检测 `/sys/devices/platform/vhci_hcd.0/{status,attach,detach}`；运行账户需要读取 status/status.N 并写入 attach/detach 的权限。桥接以非阻塞状态机完成本地 USB/IP IMPORT，将 socket FD、设备 ID 和速度写入 attach；扫描 status.N 的全局端口，区分 USB 2/3 hub 并在端口竞争 EBUSY 时尝试下一个。端口/权限不足会报错并结束会话。检测节点存在不证明具有写权限或驱动实际可用。Windows 需安装匹配系统架构的 usbip-win2 签名驱动和客户端；wheel 提供 `driver install usbip` 显式安装命令（构建时嵌入官方安装器），正常启动仅警告缺失依赖；当前通过 SCM 查询 `usbip2_ude` 服务为 Running，并检测 `%ProgramFiles%/USBip/usbip.exe`，兼容 DriverStore 隔离驱动路径。库提供显式 install_driver 接口；正常初始化不安装驱动、加载模块或提权。检测不到这些依赖时不声明 USB 能力，attach 失败会报错并结束会话。

收到已授权设备公告后，桥接通过 rat 控制请求读取第一个配置描述符，再接入本机虚拟驱动（Linux 直接 sysfs，Windows 启动客户端 attach）。控制、bulk、interrupt 支持双向数据、部分完成、取消及有界缓冲；配置切换转为释放接口、设置配置、重新声明接口的顺序操作。仅支持第一个配置、默认 alternate setting，拒绝等时传输和无法表达的传输 flags。物理采集端必须已授权所有需要的接口和 device-control；设备公告本身不会授予系统访问权限。nusb 对 IN 长度的包对齐等限制仍适用。ReleaseAll 不影响 USB；Linux 保存分配端口和内核状态中的设备/socket 标识，分离/析构时核对归属后尝试显式 detach，并关闭 socket；清理失败属于尽力释放，仍需实机验证端口复用及恢复。设备分离/会话清理关闭客户端连接，已导入连接意外断开会结束 rat 会话，以便采集端清理物理占用。

当前 Windows 单元与 TCP 回环测试已覆盖导入、IN/OUT、取消、配置生命周期及非法数据，Linux sysfs 改动本轮仅做交叉静态检查，未执行 Linux 测试。尚未安装/验证真实 vhci-hcd 或 usbip-win2 驱动连接，不将回环通过视为任意 USB 硬件已支持。视频采集由 wheel 负责。

验证命令：

```sh
cargo test -p hamster-device
cargo clippy -p hamster-device --all-targets -- -D warnings
cargo check -p hamster-device --all-targets --target x86_64-unknown-linux-gnu
```

## 输入法文本

InputEvent::Text 按键盘权限验证，每条 1–256 字节 UTF-8，禁止 NUL；长输入由发送端分片并按序排队，不通过系统剪贴板。Windows 使用 Unicode SendInput（受桌面/UIPI 限制）；Linux uinput 暂不支持 Unicode 文本，返回 Unsupported。协议见根 docs/PROTOCOL.zh-CN.md，两端需同步更新。

Windows USB/IP 后端与内嵌安装器由 `usbip-win2` feature 启用（库默认关闭）。开启后构建时使用 ureq / 系统 TLS 获取最新正式版本，校验官方 SHA-256 和大小；调用 `usbip::install_driver()` 才安装。关闭时不编译下载依赖、不联网、不嵌入安装器，Windows 系统 USB/IP 能力返回不可用；Linux vhci-hcd 不受影响。
安装器日志保留在临时目录的 hamster-usbip-install-*.log，命令输出具体路径。退出码 3010 表示安装完成且需要重启，不立即按驱动未运行判为失败。
