# hamster 工作区交接

更新日期：2026-12-15。适用于整个工作区；历史记录与当前代码冲突时以代码和用户最新指令为准。

## 用户反馈50→90ms延迟回归（2026-12-15，尚未解决）

- 用户明确反馈稳定性改善但整体延迟从50ms回归到90ms，不能以合成编码耗时下降宣称整体改善。最新2944×1840实机专用QSV提交约12–14ms，RGB复制约5ms/转换16–17ms，总编码约34ms，采集约22ms/原始帧驻留11–14ms，发包前帧龄66–73ms；发送均值约5ms，判丢0。后台测试每次encode输出对应本次输入PTS，未见新增整帧编码缓冲证据。Android已经设置支持时KEY_LOW_LATENCY，不能再当作缺失优化。
- Android日志累计capture_to_presentation约113ms、receive_to_output约28ms、时钟误差上界约8ms；所有render时间戳无效，使用render_callback_arrival，非物理显示测量。UI显示最近报告窗口，HamsterPerf JSON为会话累计，两者不能直接比较。原有22:10日志采集6–7ms/编码11–13ms/发包前约22ms，与当前明显不同，但当时缺尺寸字段，不能当同尺寸受控对照或直接归因最新QSV。已询问用户50/90具体指标及出现时点，尚无回答。
- 本轮消除CaptureImage的RGB AVFrame→Vec整帧复制，swscale直接写入有64字节初始化尾部填充的Vec，返回时截取有效RGB；不改RGB接口/格式/队列/码控。新增非桌面CPU逐像素对照：2/18/64/126等非对齐宽度、缩放、缓存重用/尺寸变化均与旧aligned AVFrame路径一致。隔离capture6通过/9硬件ignored，wheel23库/4main/7CLI通过，严格Clippy和Release构建及fmt/diff通过。单独主工作区capture windows feature检查暴露既有缺Win32_Devices_Display声明（完整wheel feature合并后可通过），该失败不冒充成功。日志direct-rgb-{pixels-test,isolated-test,clippy,build}.log。
- 23:03:31更新成功，备份D:\Hamster\hamster-wheel.exe.backup-20261215-230329，配置哈希不变，安装/构建SHA256一致6E7359E9BAB4759C20F9A3B4923F72F12BCE7E0D4A58B43EF8752E77A7D29BC9。隔离windows.rs仅加本次复制改动及CPU测试，其他六个GPU/HID文件核对HEAD一致，无动态GPU恢复模块。当前采集约20ms/发包前64–66ms，编码仍34–35ms；仅小幅变化，不能称恢复50ms。Android最近139样本由累计差分求capture→回调约102.05ms，实际延迟回归仍在；启动/编译期间短暂更慢不作为因果结论。
- 未改Android或用户分辨率/配置、未自动占屏/输入/切换GPU；日志latency-regression-{host,android}.log和direct-rgb-deployed-{host,android}.log。后续需核实原50ms与当前90ms的相同指标/尺寸，并对照原主机CPU转换/采集耗时，不能把时间戳改晚来降低显示数字。

## QSV 专用 HEVC 模式候选（2026-12-15，本轮构建，部署状态见后续记录）

- 继续按用户授权调查采集→编码→发送。后台2944×1840颜色转换A/B/B/A：直接RGB→NV12约8.39/8.81ms，经YUV420P中转约9.56/10.12ms，中转无收益，未接入生产路径；新增ignored CPU基准device_size_conversion_paths，日志android/build/conversion-path-baseline.log。采集BGRA读回→RGB→Vec→编码RGB帧仍存在整帧复制，本轮未改公共帧接口或不安全借用SIMD输入。
- HEVC QSV low_power=1合成编码约20ms但最大195398字节；加初始CBR后动态降码率重置失败，已撤回；单独max_frame_size提示无效。最终候选low_power=1/extbrc=1/max_frame_size=初始码率两帧字节预算，保留low_delay_brc=1，无bufsize/初始maxrate：同72帧场景两次均完整解码、时间戳/尺寸、10/20Mbps升降通过，编码均值18.514/16.038ms、最大81851字节；上一部署设置约32ms/80535字节。合成输出总字节不同，未测等画质或真实桌面前后对照，不宣称收益为纯硬件压缩或整体延迟下降。
- 只对hevc_qsv优先尝试专用模式；初始化失败销毁上下文并按原驱动模式重试，日志可区分成功。回退不覆盖后续encode错误，AV1保持原设置。最大帧提示基于初始预算且驱动可能调整，不是协议硬上限，动态码率时不自动更新此提示。没有新线程池、unsafe或协议变更。
- 隔离源码七个GPU/HID文件再次核对HEAD，恢复模块未编译。宿主23库/4main/7CLI及backend默认非硬件测试、all-targets严格Clippy、Release构建、fmt/diff通过；日志android/build/qsv-dedicated-{test,clippy,build}.log及qsv-low-power-*.log。根README未改，未占屏、注入输入或切换GPU。
- 22:51:37提升更新已完成UPDATE_SUCCESS；备份D:\Hamster\hamster-wheel.exe.backup-20261215-225135，配置哈希更新前后未变。安装与构建SHA256一致：81F869F3278D5DBB7813A788462D57D5D313651F887B972A06A18DD52A5C6832。服务已恢复并重新监听UDP24800；本轮曾等待Windows提升启动，最终已完成，不再是部署阻塞。新会话实际编码模式、运行时稳定性及性能仍待连接后采样。

## 编码分段与 QSV 突发修正（2026-12-15，当前部署，补充覆盖下节旧部署状态）

- 实际串流为2944×1840、hevc_qsv。新增FFmpeg五段INFO计时：RGB复制、swscale转换、显式硬件上传、send_frame提交、receive取包；QSV内部上传/等待可能计入submit，不把它等同纯硬件压缩。观测RGB复制约4–9ms、转换16–21ms、QSV提交20–67ms（峰值超过300ms），blocking排队约0.03–0.13ms，RTT多数3–9ms、观测判丢0。原始帧不断覆盖，约10–24fps退化已捕获，主机像素处理/编码是主要持续开销；未证明最初7fps的全部成因。
- swscale改为每个现有blocking工作线程最多8个上下文的线程本地LRU，避免逐帧创建；不跨线程移动!Send、不新增线程池。逐像素测试覆盖NV12/YUV420P、尺寸变化/淘汰并通过；已部署，但实机转换仍约16–21ms，没有受控证据证明延迟下降。
- QSV此前缺少低延迟码控，大帧约350–400KiB、单帧发送130–155ms。后台2944×1840合成测试发现单帧VBV报Invalid FrameType，四帧VBV静态编码通过但动态降码率报incompatible video parameters(-14)，均撤回、未部署。最终仅开启low_delay_brc=1，不设置QSV bufsize或初始maxrate。原设置动态升降码率合成最大333013字节，最终最小修正两次均80535字节，72帧完整软件解码/尺寸/时间戳及10/20Mbps切换通过，平均编码约32ms未改善。该测试是ignored显式后台硬件诊断，不捕获桌面；默认测试不自动运行。
- 隔离源码继续保留GCC，七个GPU/HID文件再次逐个核对HEAD一致；recovery模块不参与编译，未部署工作区GPU切换或合成HID。23库/4main/7CLI宿主测试、backend非硬件默认测试、all-targets严格Clippy、Release构建和格式/diff检查通过。日志android/build/qsv-{burst-*,final-test,final-clippy,final-build}.log。实验失败日志保留，不解释为当前部署故障。
- 22:36:35更新成功，备份D:\Hamster\hamster-wheel.exe.backup-20261215-223633；配置哈希未变，服务Running，代理PID7200监听UDP24800，Android自行重连。安装exe与构建SHA256一致：84A5EF335E73AA01F602C52B0E8593CBF9E02CB8DAE3C447A9F28DD56D7FD7EA。此前缓存版哈希36FC4064CCAEAFEBC7E6FF6716A4B239C5EC2DF355D88C09DAC7802456B52506，备份backup-20261215-222513。
- 修正后真实会话首批样本大帧约61–74KiB、发送窗口峰值24–29ms；编码仍约41–68ms，发包前帧龄约73–136ms，说明发送突发减轻而持续高延迟仍存在。非固定桌面前后对照，画质可能受码控约束影响，未测等画质、物理显示延迟或长期稳定性，不能宣称整体延迟已修复。下一步主要是RGB读回/重复复制/CPU颜色转换与QSV提交同步路径；不应继续归因于线程池排队或局域网RTT。未自动开界面、注入输入、关屏/锁屏、切换GPU或修改用户配置。

## 采集到发送延迟诊断（2026-12-15，当前部署）

- 用户授权修改并重启服务以调查采集到发包路径。daemon 每两秒 INFO 汇总采集、编码、编码 worker 排队/执行、预期编码节流等待、原始帧驻留、被替换原始帧、编码包生产者阻塞、帧大小/目标码率；发送汇总增加采集时间戳到 send_media_scheduled 调用前的帧龄。send_ms 包含整个分片调度/网络接收泵/flight/pacing 等待，不是裸 UDP 系统调用耗时；编码节流字段为请求等待时长，不含计时器超调；包生产者阻塞不等于包全部驻留时间，报告边界可偏一帧。不改变队列、编码策略、协议或客户端。
- 首次误将工作区 GPU 恢复/合成 HID 等待部署改动一并构建部署，出现 unsupported synthetic keyboard control request 会话错误后已恢复原 exe，确认原 SHA256 EA8EA8C1889DC4DE17DC4E80E821A61E73D1E7250B0D51B0B9C7AEB1257534E1。随后创建忽略目录 android/build/capture-send-diagnostic 隔离源码：保留已部署 GCC/隐私修复，七个 capture/backend/USB 文件逐一核对为 HEAD 原始静态实现，daemon 仅加入诊断及已部署 GCC 命名适配；recovery.rs 无模块声明、不参与编译。原工作区 GPU/HID 代码保留，不能直接从原工作区重建后覆盖此诊断版。
- 最终隔离版 Release 23 库/4 二进制/7 CLI 测试、all-targets 严格 Clippy --no-deps、构建通过。日志 android/build/capture-send-{test,clippy,build}.log，安全时序样本 capture-send-observed.log。原工作区初次 Clippy 曾遇 USBip GitHub API403，隔离版最终检查已通过。
- 22:09:38 更新成功，服务 Running/SCM PID25836，UDP24800监听，安装 exe 与最终构建哈希一致：CC0DC376A7E20854520ABCF70A050916ADC37CC408E2A065FEA1BA0D311C1159；备份 D:\Hamster\hamster-wheel.exe.backup-20261215-220936，原安装版备份为 backup-20261215-220646（更早 backup-20261215-215039 亦为原版）。配置哈希更新前后不变。上节 GPU 恢复仍未进入当前部署。未自动打开界面、注入输入、切换显示或GPU。
- 有效会话证据：RTT约3–9ms、观测窗口判丢0；编码worker排队约0.03–0.13ms，而执行约11–24ms（前一阶段编码总耗时曾达均值47ms）；采集约6–13ms，实际帧率约35–55fps且原始帧持续被覆盖，不能归因于blocking池排队。发包前帧龄约18–45ms，曾出现96ms均值；生产者包队列阻塞接近零。编码RGB复制→每帧新建swscale→RGB转NV12→硬件上传→QSV提交/取包为同一计时段，尚未细分其内部瓶颈，不把编码耗时等同硬件压缩本身。
- 周期大帧约400–450KiB，发送峰值约170–213ms，与20–24Mbps pacing下串行发送大帧的时间量级一致；统计最大帧和最慢帧尚非逐帧配对，不断言每次尖峰都是关键帧。源码GOP=format.fps，NVENC有单帧VBV/CBR约束，当前hevc_qsv只有veryfast/async_depth=1，没有对应峰值预算，是下一步重点。编码节流均值约1–5ms，撤回此前认定它为主要瓶颈的猜测；此前约7fps时段未复现，不能宣称完整复现或已修复高延迟。本轮未调整编码器或pacer策略。

## Windows 显示拓扑与GPU恢复（2026-12-15，当前，未部署）

- 用户要求应对系统游戏切换独显/显示器场景。wheel不再在daemon启动时固定GPU，WindowsCapture::
  dynamic每500ms探测输出LUID/名称/位置/旋转，变化时释放并重建DXGI/GDI；短暂无输出或枚举错误以黑帧维持会话，后续恢复重新绑定，跨GPU桌面使用自动编码/GDI回退。WindowsCapture::
  new固定GPU接口为SDK/硬件测试保留。
- wheel PlatformBackend增加关联Vkideo和video_codecs工厂；Windows使用RecoveringVideo包装原静态Backends
  HEVC/AV1/Pyro组合，采集代次变化或编码Backend/Io故障触发重建，保留协商格式和当前码率，请求并等待关键帧后输出。失败每秒重试，连续恢复10秒无有效输出才结束；计时不负责中断阻塞驱动调用。错误Config/Protocol不重试，重建阶段Unsupported视为设备暂不可用有界重试。继续使用workspace
  blocking，无新通用池；Pyro异步初始化在既有blocking任务内由futures-lite驱动。Wayland实现同关联Video工厂返回原静态组合，Linux缺少sysroot未交叉编译验证。
- 非交互Release测试capture6通过/9硬件ignored、wheel27库/4二进制/7CLI通过；Release
  all-targets严格Clippy及最终构建通过。新增同尺寸GPU迁移/跨GPU/断开拓扑、编码器重建/码率与时间戳保持/关键帧门控/退避与10秒截止/配置错误回归。日志android/build/gpu-switch-{check,test,clippy,build}.log。未切换本机GPU、显示器或游戏，不能声称Advanced
  Optimus/MUX实测无缝。wheel README同步，根README、协议及Android无改动；服务仍运行上节部署的触点修复版，GPU恢复版尚未部署。

## 保留关屏的触点修复已部署（2026-12-15，当前）

- 用户明确授权部署，后台更新脚本UPDATE_SUCCESS；备份D:\Hamster\hamster-wheel.exe.backup-20261215-195943。服务Running/SCM
  PID21300，代理PID9096监听UDP0.0.0.0:
  24800，安装exe与target/release哈希一致，配置哈希未变。当前继续SC_MONITORPOWER关屏，并包含触点尾事件恢复及隐私/关屏/清理锁屏日志；未实机注入输入或验证关屏效果。
-
只读审查显示/GPU切换：启动时select_capture_gpu并在daemon全生命周期复用；DXGI丢失回退GDI并每2秒重试，桌面几何变化重建。实际桌面输出迁移GPU或变为跨GPU时validate_capture_gpu会返回Backend错误，不自动迁移采集/编码GPU；需重启wheel重新选择。游戏仅改渲染GPU而输出GPU不变通常可继续，但跨GPU复制与游戏竞争可能增加开销，非实测结论。

## 隐私输入锁屏修复（2026-12-15，已部署，见上节）

- 用户反馈隐私开启后一输入即锁屏。实机日志显示先切至Winlogon、随后回Default后inject-input因invalid contact
  transition结束会话。确认桌面切换清空触点并丢弃触发事件后，旧Move/Up/Cancel会成为孤立事件并断连，再执行原有隐私退出锁屏；首次锁屏发生在该错误前，不能以此错误解释首次锁屏。系统唤醒密码策略为开启，但未复现实证其为首次锁屏根因。
- Windows触屏与触摸板接收孤立Move/Up/Cancel时忽略，只有Down新建触点；重复ID、重复Down及容量仍严格拒绝。原严格Contacts::
  plan保留，增加plan_after_reset及多触点混合新旧手势回归。
- 用户后续明确优先物理关屏省电，已撤回未部署的纯遮罩/SetThreadExecutionState方案和Power API
  feature。恢复原SC_MONITORPOWER关屏/亮屏路径，保留采集排除遮罩及断连锁屏；不在输入后反复强制关屏。补充电源请求前后、隐私成功及清理锁屏日志，区分首次锁屏和退出策略。SC_MONITORPOWER不是显式锁屏API，首次进入Winlogon原因仍未证实，不以唤醒密码设置推断因果。触点恢复修复保留，根README未改。
- Release非交互测试capture5/device22/wheel23库+4主程序+7CLI通过，硬件ignored不运行；Release
  all-targets严格Clippy、最终Release构建、fmt/diff通过，日志android/build/privacy-input-fix-{test,clippy,build,diff}.log。debug
  Clippy曾因USBip GitHub API403失败，改用Release已有校验缓存后通过。未自动关屏、锁屏、注入输入或实测观看。
-
恢复物理关屏后的非交互测试、Release严格Clippy、构建和fmt/diff再次通过，日志android/build/privacy-monitor-retain-{test,clippy,build,diff}.log。已生成target/release/hamster-wheel.exe，部署动作被自动审批审查拒绝，理由为本次修复未获明确服务中断/部署授权；该次尝试未替换运行程序；用户后续明确授权后已完成部署，见上节。Android无需变更。

## GCC 最新两端部署（2026-12-15，当前）

- 用户要求更新本地 wheel 服务并 ADB 安装。Windows Release 重新构建，配置校验通过；后台提升权限脚本 UPDATE_SUCCESS，备份 D:
  \Hamster\hamster-wheel.exe.backup-20261215-193242，配置哈希未变。服务 Running/SCM PID23208，安装 exe 与 target/release
  SHA256 相同，代理 PID20516/UDP0.0.0.0:24800 已监听。日志
  android/build/wheel-service-update-build.log、update-installed-service.log。
- Android assembleDebug/lintDebug通过，最新APK通过adb install -r -d安装至192.168.2.57:
  35819（Success），保留应用数据。设备原versionCode9、本地debug为1，普通-r被拒后使用调试包允许降版本安装；此版本号不代表源码新旧。日志android/build/adb-latest-{build,install}.log。未自动打开界面，未进行串流、输入或真实网络质量验证。两端已同步为GCC构建，旧的未安装/未更新记录不再代表当前部署。

## rat-gcc no_std + alloc（2026-12-15，当前）

- rat-gcc 无条件 no_std，集合/Box/String 改用 alloc；浮点函数统一使用 libm，整数幂用平方求幂。调用者需提供分配器，无 std
  feature、执行器、线程或阻塞池。riscv32imac-unknown-none-elf 裸机 check、23 项 GCC 行为测试及 all-targets 严格 Clippy
  通过；session 三运行时完整回归亦通过；日志 android/build/gcc-nostd-{bare,test,clippy,session}.log。
- 实测尝试 upstream submodule：主仓库 git 对象格式 SHA-256，官方 WebRTC 为 SHA-1，Git 拒绝混用。已还原源码快照与
  REVISION，撤回临时 submodule 配置，不改写主仓库历史。获取的固定提交稀疏检出仅留在忽略目录
  android/build/webrtc-submodule；不是已注册子模块。根 README、运行中服务及 Android 安装未改。

## WebRTC GCC 移植与恢复调度（2026-12-15，当前）

- 新增 rat-gcc，以获取时官方 WebRTC main 的 8c5615205550ae8701066fb6eb4953cdbd3d4fc1 为固定来源，保留 upstream 原始源码/测试及
  REVISION。翻译 InterArrivalDelta、Trendline（排序/cap/动态阈值）、AIMD/LinkCapacity、RobustThroughput、可选 Bayesian
  ACK、ALR/IntervalBudget、LossBasedBweV2、ProbeEstimator/Controller，以及发送端网络控制、RTT backoff、窗口/pushback
  事件组合。no_std + alloc，仅依赖禁用默认 features 的 libm，无执行器、线程或阻塞池；FieldTrials 改 typed Settings，提供可选
  predictor/estimator trait、约束/流配置/路由/网络可用性事件。上游衍生代码保留
  BSD-3-Clause、PATENTS、AUTHORS，其他库双许可证不变。模块映射和验证边界见 crates/rat-gcc/README.md；不宣称全部实验配置/上游
  API 已等价验证。
- rat-session 替换 CDG；GCC 不再由自行实现的相似算法冒充。认证 MediaAck 新增最多16条逐包到达时间，一次维护最多16批，保留最多8192条；先释放
  flight、后到时间样本不重复计交付/丢失，等时间戳最多5秒。认证 CongestionProbe 分支9承接探测及 LossV2
  padding，不交应用。原始媒体/RS/ARQ/可靠控制/输入/USB共享同一flight与pacer；固定速率路径释放过期反馈，避免积累。RTT
  更新与后到传播时间样本分离。
-
RTT≤40ms优先ARQ、≥80ms优先FEC，60ms滞回；最多连续两片补发后给原始片机会，FEC优先每四片原始片允许一片补发；补发超出帧剩余期限则淘汰。已获吞吐样本、低RTT、低丢包且期限足够时可省略帧级RS，其余受协商分组及校验上限约束；高RTT/期限不足保留冗余。默认FEC关闭不自动开启，过载不绕过公共预算。此为session策略，不属于WebRTC
GCC算法本身。
-
VERSION仍1，但GCC仅有initial_rtt_ms/initial_window_packets/bandwidth_probe三个会话参数，MediaAck布局及probe分支有变，旧CDG构建不兼容，必须同步更新两端。Android移除旧CDG调节项，本地持久化兼容读取旧cdg/cdg_enabled，仅迁移共享参数、启用状态/期限/RS；新增rat-gcc为Gradle原生输入。协议及子crate文档已更新，根README未改。
- 非占屏验证：GCC行为回归、session90单元/12三运行时协商/5SDK/2doctest、native36、wheel23库/4二进制/7CLI通过（原硬件ignored不执行）；严格all-targets
  Clippy --no-deps、core no-default/alloc、fmt/diff、Windows Release、Android
  assembleDebug/lintDebug通过。最终具体数量以gcc-regression/platform-final-tests日志为准。包含未修改上游C++
  InterArrivalDelta的2000条逐项差分、典型吞吐/探测向量、带宽1.5Mbps→300kbps模拟、低/高RTT和期限FEC、恢复公平性、分批时间戳/单次记账。其他算法未做全量C++差分，未验证真实网络公平性、实机观看或物理延迟，不以合成测试宣称完整等价。
- 日志android/build/gcc-*。ADB当前无在线设备，APK已生成但未安装；本轮未替换D:
  \Hamster或启停运行服务，防止只更新一端导致不兼容。未占屏、未修改用户实例/凭据。既有输入权限问题仍等待用户实机确认，不因本轮GCC完成而视为已修复。

## Android 当前设备尺寸（2026-12-15，当前）

- 共用 ProfileControls 的分辨率选项新增“当前设备尺寸 宽 × 高”，适用于实例创建/编辑和默认配置。取当前显示器物理像素（显示模式不可用时回退
  displayMetrics），横屏长边为宽，奇数向下取偶数以满足编码校验；不使用分屏窗口或扣除系统栏后的区域。点击填入宽高草稿，保留原保存/放弃逻辑；不新增自动跟随或持久化模式。
- Android assembleDebug/lintDebug、git diff --check 通过，日志 android/build/device-resolution-*。APK 已生成；ADB
  无在线设备，未安装/未打开界面，未更改用户已保存配置。

## Session DNS 连接地址（2026-12-15，当前）

- SessionBuilder/PreparedSession 新增 connect_host::<U>(host:port)，保留 connect(SocketAddr) 避免破坏旧调用的 parse
  类型推导。session::address::resolve::<Timer> 提供公共异步解析，供自定义 selection/prepare 使用；支持域名、IPv4、带方括号
  IPv6，显式非零数字端口，拒绝通配/组播结果，去重并保留系统顺序。
- DNS 只使用 workspace blocking 的系统解析，不引入执行器或其他阻塞池；等待上限 5 秒，已运行的系统调用可能在取消/超时后继续完成。SDK
  选第一个匹配 Config.bind 地址族的地址，不自动重试其他地址；Android 按首个可用结果选绑定地址族，解析期间支持取消，界面提示已同步。协议仍
  v1，线格式及密钥认证不变，根 README 本轮未改。
- session 102 单元通过/1 ignored、12 三运行时协商、5 SDK、2 doctest 通过，SDK 回环通过 localhost 进行真实握手；native 36
  单元通过/硬件 ignored，指定 features all-targets 严格 Clippy、fmt/diff、Android assembleDebug/lintDebug 通过。日志
  android/build/dns-*。APK 已生成，但 ADB 无在线设备，重连 192.168.2.57:38039 超时且 mDNS 无发现，因此本轮未安装、未做平板域名实机串流。
- 上一轮输入诊断清理版的待确认部署现已完成：安装日志 DEPLOY_SUCCESS，重复安装 SCM PID 31728 不变，安装 exe 与
  target/release 哈希相同。只读状态核对未重启服务；输入是否恢复仍待用户触摸/鼠标/键盘实测，不能宣称已修复全部输入。

## Windows 输入不可用调查（2026-12-15，进行中）

- 用户反馈所有输入不可用。只读查询运行中代理：LocalSystem、Session 1、完整性 0x4000、TokenUIAccess=0；不是 Session 0
  或普通用户完整性。线程模拟仅见用户音频端点相关线程；不能以音频的用户模拟推定输入线程降权。
- 输入桌面原只以 READOBJECTS|WRITEOBJECTS|CREATEWINDOW 打开，成功 SetThreadDesktop 不代表句柄具有完整输入访问权。新增
  Desktop::input_for_injection 以 MAXIMUM_ALLOWED 请求调用方已获授权的桌面权限，不改 ACL、不调用
  SwitchDesktop；采集仍保留原权限。此项是待实机确认的修正，不提前认定根因。新日志区分
  CreateSyntheticPointerDevice、InjectSyntheticPointerInput 和 SetThreadDpiAwarenessContext 的拒绝位置。
- 已部署首版诊断/句柄修正，启动日志确认 WinSta0 可见且 UOI_IO=1；排除错误窗口站和主线程非活动桌面。只读令牌检查日志
  android/build/inspect-input-context.log。Windows 测试和严格 Clippy/Release 构建通过（input-context-*
  ）；未自动注入或移动鼠标、未切换桌面。等待用户在平板重连分别验证触摸/鼠标/键盘，不能宣称恢复。

## 侧栏断连、采集抽象与线程池（2026-12-15，当前）

- Android 侧栏打开后 releaseCapture → captureStop → ReleaseAll；旧主机两次在绑定 Default 桌面后因 os error 5
  结束会话。首次部署后用户自行连接产生的新日志确认 inject-input 的合成触摸权限拒绝，随后还有 SendInput 拒绝导致结束；因此不只是
  ReleaseAll 或网络超时。未自动操作侧栏，不能宣称已完成侧栏全流程复测。现将合成触摸创建、注入及 DPI 上下文的权限拒绝，以及
  SendInput 拒绝/无错误码失败转为能力不可用，清理触点/销毁合成设备并继续尝试释放键鼠；其他 I/O
  错误仍传播。输入工作任务增加操作日志及限频能力警告，新增 ReleaseAll 能力失败后仍处理后续隐私请求的回归。
- 新增 hamster-capture：VideoCapture、AudioCapture、PrivacyControl，承接原 wheel 的 Windows DXGI/GDI、WASAPI、隐私、桌面资源与
  Linux Portal/PipeWire 实现；wheel 只保留组合、编码器选择和产品生命周期，输入/USB 仍在 hamster-device。Linux 隐私明确
  Unsupported，没有新增单窗口选择能力。视频 prepare 幂等，音频保留容量三、20 ms 分块和丢旧块语义，取消/错误/Drop 行为有回归。
- 库项目优先 MIT OR Apache-2.0；新 capture 已附两份许可证，现有通用库也为双许可证。wheel 应用保留其原
  LGPL-3.0-only；第三方原生依赖许可证仍需分别遵守。
- 通用阻塞任务统一使用 workspace 的 blocking 1，包括输入授权、设备枚举、Portal 转换和 wheel 的编码/mDNS/设备任务及测试辅助任务。禁止新增
  compio/tokio spawn_blocking、block_in_place、Rayon 或自建通用阻塞线程池。OS
  资源需要固定线程的采集、消息循环、输入钩子等专用线程保持各自生命周期，不作为可共享任务池。wheel::runtime 将 compio
  内置阻塞池上限设为零；该运行时仅用于 UDP/定时器，禁止 compio 文件/DNS/Asyncify 操作，需阻塞的工作交 blocking。Windows
  回环已验证禁用后 UDP bind/connect/send/recv、定时器、工作任务及 panic 回传。capture 本身不依赖 compio 执行器；core 仍传递依赖
  compio-buf 缓冲契约。
- docs 除协议外的 Markdown 已合并至本文下方的“项目结构与职责”“数据路径、调度与资源边界”，原文件移除，子 crate 引用已更新；项目根
  README 保持不变。
- Windows Release：capture 5 单元通过/9 硬件 ignored，device 21 通过/1 ignored，wheel 23 库单元、4 二进制单元、7 CLI 通过；指定
  Windows/USB features all-targets 严格 Clippy --no-deps、capture 无平台 Clippy、格式、diff 检查与 wheel Release 构建通过。日志
  android/build/capture-split-*。Linux wayland 交叉检查因缺少目标 FFmpeg/sysroot 未完成，不能沿用拆分前的通过记录；未运行
  ignored 硬件/关屏/锁屏或自动侧栏交互。协议版本及 Android 源码未改，本轮不重装 APK。
- 最终构建已更新 D:\Hamster 并重启：SCM PID 37780、SYSTEM daemon PID 14276、UDP 0.0.0.0:24800 已就绪，exe 哈希与构建一致；重复
  install 不改 SCM PID，唯一受管防火墙规则及配置哈希不变。旧 exe 备份
  hamster-wheel.exe.backup-20261215-160822。首次部署后的真实连接只验证触摸拒绝不再立即结束，最终补齐 SendInput
  路径后的新连接/侧栏复测尚未进行；当前修复保证输入权限失败不终止媒体，不宣称恢复了 Windows 拒绝的输入能力。

## 项目结构与职责

以当前源码为准；协议布局见 [PROTOCOL.zh-CN.md](docs/PROTOCOL.zh-CN.md)
，队列、复制及调度见 [数据路径](#数据路径调度与资源边界)。历史验证记录位于本文后续交接记录，其中旧进程、设备地址、测试数量和阶段结论不代表当前运行状态。

### 工作区分层

| 目录                                       | 职责                                                  | 依赖边界                                                                         |
|--------------------------------------------|-------------------------------------------------------|----------------------------------------------------------------------------------|
| [rat-core](crates/rat-core/)               | 协议类型、配置与编解码/安全/I/O/宿主契约              | 不依赖其他项目 crate；默认 no_std，无 alloc                                      |
| [rat-session](crates/rat-session/)         | 鉴权协商、会话生命周期、传输与发现                    | 生产代码只依赖 rat-core 契约，不选择运行时/编解码实现                            |
| [rat-backend](crates/rat-backend/)         | 加密、编解码及运行时适配器                            | 只依赖 rat-core，不依赖 rat-session                                              |
| [hamster-input](crates/hamster-input/)     | 主控端输入采集、物理 USB、Android 授权桥              | 使用 rat-core 类型，不负责网络和远端注入                                         |
| [hamster-device](crates/hamster-device/)   | 受控端输入注入、虚拟 USB/IP 接入                      | 使用 rat-core 类型，不负责网络协商                                               |
| [hamster-capture](crates/hamster-capture/) | 桌面视频、系统音频、隐私控制及平台资源                | 使用 core 类型，Windows GPU 句柄来自 backend；不依赖 session/device 或指定执行器 |
| [hamster-wheel](crates/hamster-wheel/)     | 桌面主机、配置、服务和产品生命周期                    | 组合 session/backend/capture/device；当前每次服务一个主控                        |
| [android/native](android/native/)          | JNI、网络线程、媒体桥接、输入与 USB 调度              | 组合 session/backend/input；正常依赖不引入 Tokio                                 |
| [android/app](android/app/)                | Compose UI、存储、权限、MediaCodec/AudioTrack/Surface | 通过 JNI 使用会话；平台输入 Kotlin 桥来自 hamster-input/android                  |

rat-session 的 rat-backend 依赖仅用于测试和示例。test-* features 配置这些开发后端，不能据此把运行时选择上移到会话库。compio、tokio、mdns-sd、evdev
和 Windows API 依赖按使用 crate 声明，通用依赖由工作区管理。

### 会话内部边界

- session.rs 及 session/：Builder、认证、权限与会话 API；host.rs 负责宿主准备，callback.rs 独占同端口接收并分发同步回调，token.rs
  管理凭据。
- transport.rs：连接、收发状态及维护驱动；transport/config.rs 保留本地兼容配置，stats.rs 定义统计，wire.rs
  集中数据报和有界序列化，tests.rs 保留传输回归。
- scheduling.rs：与方向无关的轨道期限、原始帧 FIFO 与补发轮转；recovery.rs：重组、按轨排序、缺片与关键帧恢复。
- flight.rs：包级 ACK 和在途预算；congestion.rs：CDG；fec.rs：RS 工作区；timing.rs：时钟观测；fragment_map.rs：重组位图。
- codec.rs：会话的静态编解码组合；backend.rs：宿主运行时生命周期；discovery/：mDNS 公告与浏览。

结构拆分保留 transport::StreamConfig、transport::Stats 和 crate 内部导入路径。wire 为私有模块；随后 USB 独立通道在
Reliable/Ack 中加入通道字段，版本仍为开发期 1，两端需同步更新。收发状态仍由 transport
统一持有；继续拆分发送/接收前应先明确状态所有权，避免制造跨模块可变状态和两套维护循环。

### 产品配置与平台边界

主控端通过 TransportConfig 选择本次上下行策略，宿主通过 TransportCapabilities 验证。wheel TOML 仅 daemon/token，拒绝旧
stream/backend 小节；SDK 的本地兼容配置与能力限制接口仍保留。应用默认值只用于新实例或显式恢复草稿，不反向改写远端配置。

Windows 桌面绑定和采集资源由 hamster-capture 管理；服务身份与会话生命周期属于 wheel；SCM 服务代理在活动控制台会话启动
SYSTEM daemon，采集和输入线程独立重绑桌面。普通前台启动不自动提权。Linux Portal 授权和 PipeWire 采集由 hamster-capture
实现，wheel 在监听前调用 prepare。输入协议、平台注入、物理 USB 和虚拟 USB 各有不同职责，不能因协议可用而推定驱动或硬件可用。

### 本次检查与仍需关注的边界

已处理传输单文件混合配置/线格式/统计/测试的问题；已将协议文档的历史追加说明合并，整理并合并数据路径说明，修正 Android 和子
crate 指南中的旧描述。八个 crate 的依赖职责仍符合上述方向。

仍存在以下跨模块限制，不能把局部优化当成已解决：

- USB 已与控制/输入分离可靠序号、ACK、窗口和排序，共用 flight/CDG/pacer 及总积压额度；USB
  各设备仍共用一个有序通道。共享网络预算耗尽仍会共同等待，任一通道可靠超时仍终止会话。
- 共用 flight/pacer 不等于端点隔离、公平性或大关键帧延迟已解决；RS 固定协商，尚无自适应冗余。
- Windows 桌面切换目前丢弃触发切换的单项输入，尚无整批输入队列的桌面代次标记；安全桌面、关屏和音频端点恢复需实机验证。
- JNI token、RS 工作区和内联容器减少特定复制/分配；采集读回、编码上传、部分 JNI 和 compio 接收复制仍存在。

### 无桌面验证

从工作区根目录运行：

~~~sh
cargo fmt --all -- --check
cargo test -p rat-session --features test-pcm,test-async-net,test-tokio,test-compio
cargo clippy -p rat-session --all-targets --features test-pcm,test-async-net,test-tokio,test-compio --no-deps -- -D warnings
cargo check -p rat-core --no-default-features
cargo check -p rat-core --no-default-features --features alloc
~~~

不要自动运行 ignored 硬件测试、桌面场景、锁屏、关屏或服务启停。跨平台静态检查不证明实机支持；本次结果见交接文首。

## 数据路径、调度与资源边界

本文描述当前实现；线上字段与合法性约束见 [协议](docs/PROTOCOL.zh-CN.md)，模块归属见 [项目结构](#项目结构与职责)。

### 编码与发送

hamster-capture 的视频采集线程由 wheel 调度，通过容量一的原始帧队列交给编码任务，过载时替换尚未编码的旧帧；已编码参考帧保持顺序。编码器返回
MediaPackets（单包内联，多包堆回退），载荷为 Bytes。

transport::EncodedMedia 只编码短媒体头，分片时读取原 Bytes；CachedMedia 使用内联 32 字节头和共享载荷，缓存不再整帧复制。发送
UDP 包仍须将头和载荷填入连续缓冲并加密，单片补发也需复制，不能称零拷贝。发送缓冲最多缓存三个。

每个方向独立使用 scheduling 的每轨 FIFO：视频最多两帧，两条音频轨各三帧，共享 32 MiB
原始发送载荷上限。满时返回错误，不静默丢弃已编码依赖帧。每轮视频一片、音频最多八片；原始媒体与补发交替获得机会，每轨补发最多
64 片。发送缓存视频 32 帧、两条音频轨各 16 帧，共享 32 MiB，期限与接收策略一致。

可靠消息窗口按控制/输入/USB 分类轮转，每批最多四条，并与媒体交替；控制/输入共用 Control 通道，USB 使用独立 Usb 通道，各自维护序号、32
条发送窗口、ACK、重试 RTT 和接收排序。原 64 条总发送积压及 64 项总接收重排/事件上限保留，USB 各最多占 28 项，不能占满非 USB
准入槽位。两通道在 ready 待交付时先取控制/输入；媒体发送回调的未处理屏障也只约束其所属通道。USB 各设备及端点之间仍共用同一
USB 顺序，跨通道不保证顺序。Android 输入每轮最多四条，启用 USB 时最多三条；USB 每轮最多 16
条，并为控制保留四个可靠积压槽。临时输入批次内联四槽，不增加队列容量。

### 网络预算与恢复

原始媒体、RS、补发和可靠数据共用字节 flight、CDG 与 pacer。消息 Ack(channel,id) 结束相应通道的可靠重试；MediaAck
确认认证包并释放网络预算。背压拒收不确认，重复区间不重复记账；可靠重试使用新包序号和独立网络预算。握手尚未启用发送限速时不登记
flight。媒体与可靠统计分开，总在途为两者之和。pending_controls() 保持报告两个可靠通道的总未确认数量，现有 Android/wheel
生产者背压预算继续有效；不是只统计 Control 通道。USB 长期失联导致可靠交付超时仍结束整个会话，共享窗口耗尽时输入也可能等待网络预算，不能称端点或故障隔离。

关闭 CDG 后仍按固定速率 pacing，允许最多四个 MTU 的迟醒追赶；CDG 追赶保留 100 微秒。ACK、恢复反馈和时钟采样可抢先，但计入
pacing 债务。CDG 依靠包级 ACK 采样交付/RTT/丢失，100 ms Feedback 仅供累计观测。

CDG 使用协商参数、RTT 轮次、延迟梯度和丢包退让；默认初始 RTT 20 ms、窗口 10 包、延迟梯度 2 ms、最短延迟退让间隔 500 ms、概率系数
18。每 max(8 SRTT,1秒) 汇总稀疏丢包：至少 8 MSS 确认、损失比例不超过 3%、周期最低 RTT 未超过基线加 max
(2×probe_queue_budget_ms,10ms) 时，不反复减半。缺少证据或排队明显时仍退让；flight 超时和反馈黑洞不豁免。flight 无 ACK 预算释放阈值
max(4 RTT,200 ms)，CDG 黑洞判断 max(4 SRTT,500 ms)，这两个门槛含义不同。

接收视频最多 64 帧、两条音频轨各 32 帧重组额度，共享 32 MiB 预留上限。视频按方向协商期限，音频组装、NACK 可行性和发送缓存统一取
min(协商期限,40 ms)。按轨排序独立进行，完整关键帧等待至少 20 ms 乱序宽限后可跳过损坏参考链。NACK 仅修复已知空洞，不能恢复完全未见且没有元数据的整帧。

异步发送取消通过 RAII 释放 busy/撤回未完成 flight，已入队媒体载荷仍共享保留，后续维护继续发送。可能使用新序号重试同片，不承诺网络只发送一次。持续驱动
poll/tick 是可靠重试、过期清理和反馈工作的前提。

### 分配与复制

| 路径                | 当前复用                                                     | 仍有的分配/复制                                         |
|---------------------|--------------------------------------------------------------|---------------------------------------------------------|
| 重组位图            | FragmentMap 的 256 片内联位图；RS 缺片为 u32                 | 超出 256 片用堆位图；完整帧缓冲仍分配并初始化           |
| ACK                 | 四区间 SmallVec 内联，解码先用最多 32 项 ArrayVec            | 超过四区间可堆分配，超过 32 项拒绝                      |
| RS                  | 每调用线程最多八种维度实例，40×1000 字节工作区；短组重置补零 | 发送缓存的校验结果须拥有独立缓冲                        |
| 编码批次            | MediaPackets 单包内联                                        | 多包和 flush 可堆回退；解码仍为 Vec                     |
| compio UDP          | 保留一个挂起接收 Future 和 64 KiB 缓冲，跨取消接续           | 有效载荷复制至调用者缓冲；适配器为执行器本地 Rc/RefCell |
| async-net/tokio UDP | 使用调用者自有初始化缓冲                                     | 不通过 compio 的中转缓冲                                |

不为减少单次分配而放大全部 Datagram 变体；载荷预算、队列容量与取消语义须独立保持。

### Android 媒体桥接

网络线程交付媒体，解码/显示在媒体线程。PyroWave CPU/GPU 通过 native_frames 注册共享 MediaPacket，以不透明的单次消费 token
进入 Kotlin 三项有界队列；每会话最多八个未消费注册项。消费、拒收、丢弃、关闭、finally 和回调错误均释放；入队/清空串行处理关闭竞态。

全局 token 表仅在注册/取走时短暂加锁，解码和 GPU 提交在锁外。Pyro 解码器全局表只查找 Arc，每实例锁控制解码/表面提交，销毁在全局锁外。旧
byte[] 独立入口保留；MediaCodec、音频及 CPU 像素回传仍有复制。GPU Surface 通路避免整帧 GPU 读回和 JNI
IntArray，但主机采集与编码上传仍可能经过 CPU。

### 平台隐私与测量

Windows hamster-capture 隐私实现先应用采集排除黑屏遮罩及静音事务，再通过自有窗口请求 SC_MONITORPOWER；PrivacyApplied
仅确认遮罩，不验证显示器物理电源。输入唤醒后保留遮罩，不循环强制关屏。首次成功隐私请求若开启黑屏，退出时先请求
LockWorkStation，最多等待两秒确认，再亮屏、恢复音量、移除遮罩。失败仍清理资源，强杀无法保证恢复。服务模式、安全桌面和端点恢复的实机边界见 [wheel](crates/hamster-wheel/README.md)。

本地回调间隔、GPU submission、Canvas post 和估算帧龄均不是物理屏幕延迟。时钟估计带误差，启动等待和末尾停顿可能不在回调间隔统计内。SBO、token
和 RS 工作区复用已减少指定路径的分配/复制，尚无受控完整桌面前后对照证明帧率、延迟或整体无回归。局部回环和丢包模拟通过也不等于真实网络观看流畅、USB
吞吐或公平性已验证。

## 服务重复安装与防火墙（2026-12-15，当前）

- Windows service install 创建或原位更新唯一 HamsterWheel.Managed.StreamUdp 规则：绑定当前 exe、配置 daemon.bind 的非零
  UDP 端口，来源
  LocalSubnet；不会改动其他规则。已存在且同路径服务可运行中重复安装并修复规则，路径变化须先停服再安装，无需卸载；配置端口改变后仍须重启监听。规则失败明确报告注册已存在、可重试修复，卸载仅删除受管规则，支持服务已删后的清理重试。保留配置、凭据、日志；不复制程序，不自动启动。
- Linux systemd 用户服务也支持重复安装：同内容保留运行状态，路径变化须停止后原子更新 unit，daemon-reload/enable 可重试；未在
  Linux 实机验证。
- wheel Windows Release 24 单元/4 二进制/7 CLI 通过，9 硬件 ignored；含防火墙脚本替身生命周期、重复安装/路径变更、systemd
  首次安装和路径引用回归。all-targets 严格 Clippy --no-deps、Release 构建、格式和 diff 检查通过。日志
  android/build/service-install-*。
- 已按用户授权更新 D:\Hamster 服务并备份旧 exe，实际安装两次后仍只有一条局域网 UDP24800 规则，重复安装期间 SCM PID
  未改变；配置哈希保持不变。修复前平板探测无回复，修复后随机未知凭据 HELLO 连续三次获得匹配 RSJ1 拒绝响应，证明 UDP
  双向可达，未做认证串流或占屏测试。部署日志 android/build/deploy-service-installer.log；服务已恢复 Running。

## USB 独立可靠通道、共用预算（2026-12-15，当前）

- Reliable/Ack 新增 ReliableChannel（Control=0、Usb=1）；控制/输入与 USB 分别维护可靠序号、32 条发送窗口、接收排序、消息 ACK
  和重试 RTT。USB 所有生命周期/请求/数据/完成仍在同一 USB 通道内部保序，各设备/端点未进一步隔离。媒体发送回调的未处理屏障也改为按通道生效，不再重新引入跨通道阻塞。
- 共用原有总 64 条发送积压、64 项接收重排/事件及内存预算；USB 发送/接收积压各最多 28 项，为非 USB
  留准入空间。共用包序号、flight/CDG/pacer，消息 ACK 按通道匹配但不释放包级 flight，MediaAck 仍统一释放网络预算。pending_controls
  () 保留全部可靠消息总数语义，Android/wheel 生产者原预算继续生效。共享预算耗尽仍共同等待，USB 长期失败达到可靠超时仍终止整个会话。
- 版本保持开发期 1，线格式与旧构建不兼容，两端须同步更新；协议、结构、数据路径和产品说明已同步，根 README 不改。通道分类只读取两个
  Postcard 枚举标识，避免扫描队列时复制 USB 载荷；完整消息与权限检查仍在会话交付前执行。
- 无桌面回归：session 101 单元通过（1 ignored）、12 三运行时协商、5 SDK、2 doctest；新增真实认证 UDP 的 USB 缺口不阻塞输入、控制缺口不阻塞
  USB、同号 ACK 隔离、独立窗口/重试 RTT、背压保留槽、共享 callback 发送状态与通道屏障/路由回归。native 36 单元、wheel 17 单元/4
  二进制/7 CLI 通过，硬件仍 ignored。session/native/wheel 指定 Windows/USB/三运行时 features 的 all-targets 严格 Clippy
  --no-deps、格式及 diff 检查通过；Windows windows,usbip-win2 动态 FFmpeg Release 和 Android assembleDebug/lintDebug
  构建成功。日志 android/build/usb-channel-*。未执行占屏、USB 实物负载或丢包观看测试，未部署/重启当前主机、服务或平板，未改用户配置/凭据。

## 项目结构与文档整理（2026-12-15，当前）

- 传输模块拆出 transport/config.rs、stats.rs、wire.rs、tests.rs，公开路径及线格式保持不变。结构与仍存宏观限制见
  本文“项目结构与职责”；恢复 本文“数据路径、调度与资源边界”，集中描述队列、flight/pacer、复制、取消与验证边界。
- 协议文档合并历史追加规则，补全 Datagram 0–8 主表、双向策略字段/范围、ACK/NACK
  和按轨期限；平台与实现细节移至数据路径文档。子项目文档修正密钥来源、FEC、编解码批次、compio 复制/线程限制、输入能力、驱动命令、Android
  SDK 与草稿保存语义。根 README 不修改。
- 本轮 Windows 无桌面验证：session 95 单元通过（1 ignored）、12 三运行时协商、5 SDK、2 doctest 通过；session all-targets 严格
  Clippy --no-deps、wheel Windows/Android JNI 的本机 all-targets check、core 默认无特性及 alloc-only check、格式和 diff
  检查通过，文档相对链接目标均存在。未构建或安装 APK、未执行 Android/Linux 目标检查或硬件实测，未启停主机/服务、未改用户配置。
- 下方按时间记录的旧实现、旧命令、测试数量和运行状态仅适用于当时；出现冲突时以文首最新记录、当前源码与用户最新指令为准。缺失的历史
  tools 脚本不是当前验证入口，不据旧路径推定文件仍存在。

## wheel 移除 stream 配置（2026-12-15，当前）

- 用户要求串流策略只由主控端选择。wheel Config 删除 stream 字段/validate 调用，daemon 不再将本地 stream 注入
  HostBuilder；使用内置默认能力验证主控 Selection。生成配置删除 stream.transport_capabilities，wheel TOML 仅 daemon/token，旧
  stream（含空节、参数和能力上限）由 deny_unknown_fields 拒绝，新增拒绝回归覆盖。SDK 的宿主能力限制与流配置 API
  保留，协议线格式不变，README/协议文档已同步。本机 wheel.toml 原本无 stream，未改用户文件或凭据。
- Windows wheel Release 测试17单元/4二进制单元/7 CLI通过（9硬件 ignored），严格all-targets Clippy
  --no-deps、格式检查与Release构建通过；日志android/build/wheel-remove-stream-{test,clippy,fmt,build}.log。未重启运行中主机或服务，无实机串流测试。

## Windows 安全桌面与关屏修正（2026-12-15，当前）

- 保留无参数前台监听/采集行为，不自动提权；启动检查 LocalSystem 和进程 Session，SYSTEM 在 Session 0
  直接串流返回明确错误，普通权限提示安全桌面需服务。service install 仍验证并注册当前 exe/配置绝对路径，不复制、不覆盖服务，账户仍
  LocalSystem。SCM broker 改为复制自身 SYSTEM 主令牌、启用 SeTcb、设置并核对活动控制台 SessionId，以 CREATE_NO_WINDOW 在
  winsta0/default 启动同一 exe 的 daemon；不使用其他进程令牌、不抢焦点。仍为后台服务代理+完整 daemon，不新增采集助手/IPC。
- 新增 windows/desktop.rs 共用身份检查与输入桌面句柄封装，名称固定缓冲避免逐事件堆分配。采集线程逐帧检查输入桌面，切换时销毁
  DXGI/GDI 后 SetThreadDesktop 重绑，退出前恢复原桌面并释放句柄；暂态 I/O
  错误发送全黑帧并重试、聚合警告，不重复旧桌面画面；GPU/配置等永久错误仍传播。输入线程切换前释放按键/触摸资源，再重绑并丢弃触发切换的单项事件，触摸不可用时保留键鼠；尚无跨桌面整批队列代次标记。未实现
  SAS/Ctrl+Alt+Delete，也不支持 RDP 多会话。
- SYSTEM 音频线程与独立 Default 桌面隐私线程按需模拟当前会话用户以访问用户端点，身份作用域不跨线程。SYSTEM
  音频端点不可用时发静音维持协商、2 秒后重试；一次性 ready 接收端在恢复时已关闭不当成错误。隐私仍留在 Default
  桌面，启动隐私断连锁屏策略保留。
- 修正未实际关屏的请求路径：从系统桌面 HWND 改为自有窗口的 DefWindowProc 处理
  SC_MONITORPOWER，并注册纯黑背景类，保留透明命中/不激活/采集排除。发出请求不等于验证物理关屏，被输入唤醒时保留遮罩、不循环强制关屏。历史“系统桌面窗口/200
  ms 有界等待”不再代表当前实现（同线程窗口过程不受 SendMessageTimeout 超时保障）。
- Windows wheel Release 非交互测试17单元/4二进制单元/7 CLI通过，9硬件项 ignored；all-targets严格Clippy
  --no-deps、格式检查及Release构建通过，日志android/build/secure-desktop-{test,clippy,fmt,build}.log。未安装/启停服务、未锁屏/UAC/关屏，未改用户配置。SYSTEM
  启动、实际安全桌面采集/键鼠解锁/切换/端点恢复与显示器休眠仍需实机验证，不把静态检查当作已实测支持。wheel
  README已更新，协议字段及Android不变。

## 启动黑屏隐私会话断连锁屏（2026-12-14，当前）

- Windows wheel 以首次成功应用的 PrivacyState.black_screen 记录会话退出策略；首次开启黑屏时，正常退出、断连、错误清理均在
  Output 析构中请求 LockWorkStation，并通过 WTS 会话状态最多等待 2
  秒确认锁定，再亮屏/恢复静音/销毁遮罩。后续隐私切换不改初始策略，仅静音不锁屏；未应用隐私请求不锁屏。锁屏失败/确认超时记录错误但仍完成清理，不保证强杀锁屏。Android
  启动请求顺序及协议字段不变，协议文档已同步。
- Windows Release 非交互测试、严格 Clippy --no-deps、格式检查与 Release 构建通过，日志
  android/build/privacy-lock-{test,clippy,fmt,build}.log。硬件测试保持 ignored，并标注将关屏和锁屏；未实际锁屏、未重启当前主机，真实断连锁屏和锁定后恢复待手测。

## Windows 隐私优先关屏（2026-12-14，当前）

- wheel 在黑屏遮罩及静音事务成功后，通过系统桌面窗口发送 SC_MONITORPOWER 休眠请求（200 ms
  有界等待）；关屏失败不撤销遮罩，不广播至第三方窗口、不循环强制关屏。显示器被输入唤醒时仍显示现有采集排除遮罩。取消隐私及
  Output 清理时请求亮屏，尝试关屏超时也保留恢复责任；不新增客户端选项或协议字段，PrivacyApplied 仅确认遮罩，不验证硬件电源。
- Windows wheel Release 非交互测试、all-targets 严格 Clippy --no-deps 与 Release 构建通过，日志
  android/build/privacy-monitor-{test,clippy,build}.log。硬件测试保持 ignored，未实际关屏、未重启运行中的主机；关屏期间
  DXGI/GDI 采集连续性、远程输入唤醒与实际恢复待用户手测。协议文档已同步语义，强杀恢复仍无保证。

## 实例编辑页面（2026-12-14，当前）

-
实例与默认串流配置共用ConfigurationActions：右下角恢复按钮常显，有修改时保存勾在其上方出现。两个共用扩展悬浮按钮均为图标加文字，下方“默认”、上方“保存”。高级配置内旧的“恢复默认”按钮已删除，统一使用页面悬浮恢复入口；assembleDebug/lintDebug通过并安装Success，日志remove-duplicate-reset{,-install}.log，未打开界面。实例恢复当前全局ConnectionSettings但保留编辑中的endpoint及名称/密钥；全局恢复ConnectionSettings内置预设并保留endpoint。恢复只更新草稿，不即时保存，仍受未保存退出确认保护；两按钮留白、键盘避让及无障碍说明均保留。assembleDebug/lintDebug和diff检查通过，APK安装Success；日志configuration-restore-actions{,-install}.log；按钮文字版再次通过assembleDebug/lintDebug与diff检查并安装Success，日志configuration-action-labels{,-install}.log。未自动打开界面。

-
默认串流配置同样使用进入时快照与本地草稿，不再随控件变化即时调用model.settings。仅有修改时显示右下角勾选FAB，校验成功后保存并返回设置；恢复原值隐藏。顶部返回、系统/预测返回及底部导航切换统一拦截未保存修改，确认放弃才执行原导航，继续编辑保留草稿。默认配置版本assembleDebug/lintDebug和diff检查通过，APK安装Success，日志defaults-dirty-save{,-install}.log；未自动打开界面。

-
编辑实例保存改为右下角勾选FAB，基于本次进入时的名称/完整ConnectionSettings/密钥快照检测修改，无改动不显示，恢复原值后隐藏。保存复用原校验与错误反馈，成功后退出；表单底部留出FAB空间并避让键盘。返回箭头及系统/预测返回在有修改时弹放弃确认，继续编辑保留草稿；确认放弃才退出。assembleDebug/lintDebug及diff检查通过，APK安装Success，日志editor-dirty-save{,-install}.log；未自动打开界面测试。

- 实例卡片三点菜单改为直接显示编辑、删除图标（48dp
  IconButton触控区域及无障碍说明）；点击卡片仍连接。删除图标只打开原确认弹窗，明确确认后才调用deleteInstance，取消/返回不删除。assembleDebug/lintDebug及diff检查通过，APK安装Success；日志instance-action-icons{,-install}.log，未自动打开界面。

- 编辑已有实例改为独立全屏页面，带顶部返回导航，隐藏主导航栏。按用户后续要求，基础串流配置直接在编辑页默认展开，高级配置默认折叠，不再单独进入串流子页。保存成功返回实例列表；复用原字段、校验与保存逻辑，创建实例仍为原底部弹层。
-
用户明确“不自然”指编辑页进退：编辑页改为300ms连续水平推入/退出，列表1/4宽视差，无透明度/延迟；编辑页始终处于列表上层，禁用尺寸补间。本版assembleDebug/lintDebug和安装Success，日志editor-navigation-motion{,-install}.log；未自动打开界面。编辑页预测返回提交后不再回弹到原位（取消手势仍恢复），其他页面保留原行为。固定主题surface背景；高级设置220ms从标题下方向下展开、向上收起，不叠加透明度，箭头同步旋转。标题和展开区置于同一Column，避免外层表单间距在动画首尾跳变，默认仍折叠。
- 返回箭头与预测返回均从编辑页返回实例列表，编辑页支持滚动、键盘避让和平板内容宽度限制。未改用户保存的实例或密钥。

- 验证：assembleDebug/lintDebug、git diff --check通过，新APK已安装到192.168.2.57:
  37003（Success）。未自动打开界面，未进行占屏交互测试。日志android/build/instance-editor-page{,-install}.log；基础配置直接展开后的assembleDebug/lintDebug及安装再次通过，日志instance-inline-stream{,-install}.log；动画版本assembleDebug/lintDebug与安装亦通过，日志instance-editor-animation{,-install}.log，未自动打开界面验证视觉效果。后续自然度修订版本assembleDebug/lintDebug与安装再次通过（Success），日志instance-animation-refine-final{,-install}.log。

## RS 工作区复用与 Pyro 原生帧（2026-12-14，当前）

- 用户要求实现数据路径分析中的前两项；不进行占屏场景测试。RS为每调用线程最多8种维度实例和40x1000字节分片工作区，短组/长组复用且重置补零；发送只为缓存校验结果拥有独立缓冲，恢复使用
  (buffer,present)接口，不再逐次分配已有片Vec/克隆校验片。接收准入、期限、协商和线格式不变。
- Pyro CPU/GPU表面通路由JNI byte[]
  往返改为原生共享MediaPacket/Bytes的单次消费token。Kotlin仍为原3项队列；全局表仅短锁注册/取走，每会话最多8个未消费项。丢帧、拒收、关闭、finally与回调错误均释放；入队/清空串行，避免关闭竞态。解码和GPU提交在注册表锁外；旧byte[]
  独立调用入口保留并共用处理逻辑。MediaCodec/音频、CPU像素回传Java仍有复制。
- 文档本文“数据路径、调度与资源边界”已同步。性能收益尚无整条桌面串流对照，不能将分配与复制减少当作实测延迟/帧率结论。

- 最终验证：session 95 单元、12 三运行时协商、5 SDK、2 doctest，native 36 单元通过（原硬件项仍
  ignored），含RS工作缓冲地址复用/缓存上限/尾片清零、native token配额/单次消费/共享载荷及真实CPU编码帧解码。相关crate指定Windows/USB/三运行时features
  all-targets严格Clippy通过；Windows Release、Android assembleDebug/lintDebug通过，APK安装到192.168.2.57:
  37003成功。无界面NativeSmoke PASS，新增CPU/GPU token JNI入口非法token拒绝及幂等释放检查。日志android/build/path-reuse-*
  。未做真实GPU表面完整串流或桌面性能前后对照；未启动主机或更改用户配置。

## 批次 SBO 补齐（2026-12-14，当前，覆盖下方仅前三项状态）

- 用户要求补齐先前候选，ACK/Android输入/编码输出批次现已实现。此前三项（RS缺片位图、共享重组位图、内联32字节缓存头）保留。
- ACK维护表/快照/收包统一SmallVec<[AckRange;4]>，常见四区间内联，更多才堆分配、硬上限32。接收先ArrayVec<_,32>
  有界解码，33项直接拒绝；不将512字节固定数组放入Datagram撑大所有媒体变体。新增0/1/32项原Vec Postcard字节兼容及33项拒绝回归。
- Android临时输入批次ArrayVec<_,4>，USB启用仍最多3条，否则4条；锁内取出、锁外发送，原顺序/合并/可靠预算/先注册通知语义保留。
- rat-core::codec::MediaPackets为SmallVec<[MediaPacket;1]>，VideoEncoder::encode/flush和AudioEncoder::
  encode及所有组合/会话/FFmpeg/PyroWave/Opus/PCM/wheel通道已接入；单包内联，多包和flush仍可堆回退并保序。外部Rust编码扩展需迁移返回类型，Vec可collect；码流仍Bytes、解码结果仍Vec。协议v1线格式不变。smallvec/arrayvec统一workspace依赖，rat-core只在alloc启用smallvec。
-
保持用户不占屏约束：未启动固定桌面场景或串流画面，使用后台合成帧编码/完整会话回环、构建及无界面JNI冒烟；未验证完整桌面工作流性能收益，不把分配消除解释成帧率或延迟改善。文档本文“数据路径、调度与资源边界”和PROTOCOL.zh-CN.md已更新。

- 最终验证：session 94 单元、12 协商、5 SDK、2 doctest，native 35 单元及 core 批次/协议测试通过；backend/wheel 测试通过（硬件项按原设置
  ignored）。相关 crate 的指定 Windows/USB/三运行时 features all-targets 严格 Clippy 通过，rat-core 无默认 feature 与
  alloc-only 检查通过。Windows Release、Android assembleDebug/lintDebug 构建通过，APK 已安装，非 UI NativeSmoke PASS；git
  diff --check 通过。日志 android/build/sbo-batches-*。没有完整桌面性能前后对照结果。

## 小缓冲优化与用户屏幕约束（2026-12-14，当前）

-
用户明确要求测试不要抢占电脑屏幕。禁止自动打开覆盖/置顶桌面场景、切换前台或进行影响当前桌面的操作；改用不占屏的验证。两个stream对照脚本已加显式--allow-desktop-scene守卫，未来只有用户明确授权占屏才可使用，不能因允许ADB测试推定允许占屏。
- 当前实现前三项SBO：legacy/protected共用FragmentMap（256片内联、超出堆位图），RS缺片u32位图，CachedMedia头[u8;32]
  +长度，载荷仍Bytes共享；未改ACK/输入批次或codec公共接口，未加依赖。接收准入仍按原count字节保守计费；协议、队列容量及期限不变。
- session93单元、12协商、5 SDK、2 doctest及session/native/wheel严格Clippy通过，新增bit31/短组/257片恢复回归。Android
  assembleDebug/lintDebug和Windows Release构建通过，产物sbo-after.apk、sbo-after-wheel.exe。
- 占屏整链路对照被用户中止，仅off组第0轮baseline完成（709回调、最大662ms、12次>
  100ms，0过期/音频欠载/丢块），没有可用前后对照，不宣称SBO性能改善或无回归。已停止自建node/场景/主机并清理临时凭据；后续只做不占屏验证。日志sbo-*
  ，方法与限制tools/STREAM-SBO-AB.md。

## 数据路径审计、USB共享窗口与组件对照（2026-12-14，当前）

- async-channel/async-io/event-listener/futures-lite 统一到
  workspace.dependencies；原调用点继承，保持std/race有效特性。完成实际工作流对照后，依用户要求移除 tachyonix/async-event
  实验依赖、特性和适配层，保持 async-channel/event-listener。
- 移除候选前最终session91单元/12协商/5 SDK/2 doctest、native36、wheel17单元/4主程序/7
  CLI通过，默认/候选严格Clippy通过，Android构建/Lint/安装及NativeSmoke通过。候选移除后native35项、wheel17单元/4主程序/7
  CLI及严格Clippy通过，Windows Release重建；Android assembleDebug/lintDebug通过，清理版APK已安装，实体NativeSmoke
  PASS。日志deps-removal-*。
-
修复缓存由整帧复制改短序列化头+Bytes共享，单片补发再复制；RS发送片长度检查不再先生成一遍分片。Pyro全局表锁只查找Arc，每实例锁负责解码/GPU，销毁在表锁外；JNI及GPU回读/上传仍有大拷贝。审计见本文“数据路径、调度与资源边界”。
- USB/输入/可靠控制现与媒体/RS/修复共享字节flight/CDG/pacer；MediaAck确认已接受可靠包，Ack(id)
  只结束消息重试，两者独立。背压拒收不确认，握手未限速时不登记flight。新增可靠子集在途/确认/丢失Stats，统一两处Stats汇总；callback媒体发送同时推进可靠发送避免互相等待。协议v1线布局不变但语义扩展，两端同步，文档已更新。全局可靠有序交付仍有队头阻塞。
-
Android输入按pending_inputs保留3/4条，USB最多28积压/每轮16，为控制保留4槽；wheel同样保留4槽。不代表端点隔离、文件吞吐或真实USB混合负载已验证。持续USB+视频测试只验证最终交付/顺序，组装期限2秒，不能用来证明150ms实时性。
-
固定四秒动态桌面、HEVC20Mbps/1080p60/CDG开/FEC关/300ms组装、每轮20秒、约60Hz零位移真实JNI输入。两个单变量分别A/B/B/A，所有8轮0过期/0音频欠载或软件丢块。视频容量1队列async-channel渲染1020/1111，tachyonix1052/1132，主机平均核占比0.754/0.757，候选一次262ms长间隔；不支持默认替换。event-listener渲染974/1092，async-event1059/1098，Android平均CPU16.984/17.125秒；原实现首轮392ms、反向60ms，收益不稳定。真实无线/调度波动仍在，不宣称物理延迟、等画质、因果或整体无回归。
-
历史对照仅替换视频容量1队列；音频1、原始帧force_send1、PCM3、设备/USB64维持原实现，不能外推这些容量。当时async-event用generation保留先注册后排空及取消语义，现已随实验清理。历史对照脚本/夹具/表格tools/STREAM-COMPONENTS-AB.md、tools/stream-components-ab.cjs，原始日志android/build/components-*
；独立channel-bench源码已移除，不作替换依据。

## 公共数据路径与调度重构（2026-12-14，当前）

- 新增 rat-session scheduling.rs：上下行各自共享同一套调度策略；普通和 callback 会话共用有界每轨 FIFO、补发选择与
  send_queued_media。视频每轮1片、音频最多8片；每轨补发最多64片，与原始媒体隔次调度。原始队列视频2帧/音频各3帧，总载荷32MiB；同轨保持编码顺序，满时错误，不静默丢依赖帧。
- submit_packet 收敛认证发送后的
  flight登记/错误撤回、pacing债务、缓冲回收与统计；RS校验计入CDG供给字节，避免应用受限误判。CDG关闭时原始片/校验/补发/可靠数据仍共享固定速率；固定速率允许最多4
  MTU迟醒追赶，CDG保留100us。修复Windows粗计时器让四片PCM跨58ms、超过40ms组装期限的回归，麦克风Opus/PCM均通过。
- 音频组装、NACK可行性及发送缓存统一min(协商期限,40ms)
  ，视频仍协商期限；缓存视频32帧/音频各16帧，共享32MiB且不因帧数挤掉其他轨。发送取消保留Bytes共享任务，RAII释放busy/撤回未完成flight，后续tick续传；可能发生新序号同片重试，不承诺网络仅一次。普通与callback接收等待结合公共发送期限，避免队列续传被旧20ms轮询拖慢。
- 可靠窗口内按控制/输入/USB分类轮转，与媒体交替获得发送机会，发送批次最多4条且受公共pacer。全局可靠ID/有序交付仍保留，因此USB丢失仍可阻塞后续输入交付；可靠USB尚未接入媒体ACK
  flight/CDG交付反馈，不能称所有流量统一拥塞窗口。Android应用输入/USB生产预算保留原3/4条上限。ACK/恢复/时钟允许抢先但计pacing债务。协议仍v1，线格式未改；详情本文“数据路径、调度与资源边界”及协议末节。
- 最终session86单元、12三运行时协商、5 SDK、2 doctest通过；native35通过，硬件1 ignored；wheel17单元/4主程序/7
  CLI通过、9硬件ignored。session/native/wheel指定features严格Clippy通过；Android
  assembleDebug/lintDebug通过，安装192.168.2.57:37003，NativeSmoke PASS；Windows windows,usbip-win2,wayland
  Release已构建并实测。实机播放后补修callback补发完成期间队列过期清理误删下一项的竞态，新增回归，最终两端重新构建/安装及NativeSmoke通过；上述播放为该收尾前记录，不冒充收尾后性能测量。日志path-refactor-{session-final,tests,clippy,android,wheel,wheel-tests,smoke}.log。
- 实机HEVC20Mbps各20秒：LAN首轮865回调/0过期、最大294.897ms、7次>
  100ms、音频2欠载/0丢；LAN重复963回调/0过期、最大222.388ms、8次>100ms、音频0欠载/0丢。PyroWave300Mbps20秒754
  GPU提交/0过期、最大62.479ms、0次>100ms、音频0欠载/0丢。非固定桌面/无线短测，不能证明无回归或等画质；跨端误差首轮402ms，不拿均值证明物理延迟。
- 模拟每方向40ms±5ms/1%丢包/30Mbps/seed17、HEVC20Mbps/RS8+2/300ms组装：20秒526回调/15过期、最长983.914ms、33次>
  100ms/超额5013.461ms、音频33欠载/0丢。仍明显不流畅，不把passed=
  true解释为质量合格。下一步重点仍是大关键帧预算、参考链恢复、可靠独立通道/USB统一flight和受控网络对照；本轮未宣称FEC/CDG已解决丢包观看。
-
本地120×64KB认证UDP微基准：legacy109.584/82.025ms，新排序FEC关94.624/92.056ms，RS139.448/127.651ms，0过期/拒收；不是完整调度/编码/显示基准，不能称无回归。临时随机配置/密钥及24810主机/24820代理已清理，平板返回MainActivity，用户wheel.toml与实例未改。实机与perf日志path-refactor-{lan,lan-repeat,lan-pyro,impaired,local-perf}.log。

## 丢包继续优化（2026-12-14，当前，撤回上一节观看收益结论）

- 用户澄清此前没有一次丢包观看良好，可能看成无丢包组；不得把前轮回调数+17.5%解释为流畅改善。继续实现低排队稀疏丢包观测：max
  (8 SRTT,1秒)聚合确认/判丢字节，至少8 MSS确认、丢字节≤3%、周期最低RTT≤baseline+max(2×probe_queue_budget_ms,10ms)
  时不反复减半；排队/较高丢包/证据不足仍原乘数退让，flight超时及反馈黑洞不豁免。保留延迟控制，不是BBR，也未验证公平性/真实带宽骤降。
- 修复NACK把尚未发送的尾片误当丢失：仅请求数据高水位前空洞，见同轨后继帧才请求前帧尾部；空请求不耗重试额度。音频等待=min
  (协商期限,40ms)，避免视频300ms期限造成音频突发积压。新增本地回调/GPU提交最大间隔、>
  100ms次数及超出100ms累积时间，不是物理屏幕冻结，未计首帧之前或末尾之后等待。
- session80单元、12三运行时协商、5 SDK、2 doctest通过，session/native严格Clippy通过；同步Android
  assembleDebug/lintDebug通过并安装，Windows wheel Release已构建。测试期间工作区CLI另有并发变更，最终启动使用--config，未改该工作。
- 同HEVC20Mbps、20秒、代理每方向40ms/5ms抖动/1%丢包/30Mbps/seed17、组装300ms：中间版RS535回调、最长773ms、35次>
  100ms、音频欠载27但软件丢109；最终音频修正版RS380回调、17过期、最长558.585ms、48次>
  100ms/超额6048.769ms、音频欠载55/软件丢1。场景无线及桌面非固定，不能称视频稳定改善，仍明显不流畅。中间版FEC关126回调/最长3155ms；RS与关闭差异不能代替同画质固定场景测试。日志loss-{aware,observe,final,audio}-*。
- 最终局域网20秒HEVC：1036提交/936回调、0过期、音频0欠载/0丢块，最大回调间隔122.507ms、7次>
  100ms/超额62.448ms。capture→callback均值62.354ms，误差3.896ms，非物理屏幕延迟；没有同一固定画面的改前A/B，不能宣称无回归。下一步需继续大关键帧预算/参考链恢复、带宽阶跃与受控动态画面；不能把passed=
  true门槛当播放合格。

## FEC 交替复测（2026-12-14，覆盖上一轮单次负面结论）

-
按用户观看反馈重测，同HEVC/20Mbps/20秒、重组300ms，代理每方向40ms延迟、5ms抖动、1%丢包、30Mbps、seed17，顺序关/RS8+2/RS8+2/关；四轮有效会话全部passed=
true。渲染回调分别238/275/310/260，视频提交261/302/348/287，过期计数14/36/17/9，音频欠载224/210/213/223，音频软件丢块7/19/10/4。RS平均回调292.5，关闭249，约+17.5%；音频欠载略少但软件丢块更多。支持RS在该丢包场景有播放收益，撤回依据上一轮单次短测认定无收益的判断；不宣称等画质或冻结已解决。
-
expired_frames混合轨道并包含跳过的序号，不等同视频停顿次数；未测连续显示间隔/最长冻结、同一固定动态画面、等质量或Tailscale。跨端最大值含启动及较大时钟误差，不作为物理延迟证据。seed相同不保证不同发包节奏下丢相同的媒体片。
- 最初因并发更新wheel CLI为run子命令，旧--config调用未启动主机，产生的连接失败不纳入对照；修正run
  --config后四份日志已覆盖为有效结果。日志android/build/fec-ab-{off-1,rs-1,rs-2,off-2}.log及对应proxy，汇总fec-ab-summary.json。未改传输算法/用户配置，临时测试主机、代理和随机密钥已清理，平板恢复MainActivity。

## wheel 子命令与服务管理（2026-12-14，当前）

- 按用户最新要求，CLI 无参数默认前台运行（当前目录 wheel.toml），支持顶层 --config/-c，不提供 run 子命令；config
  generate/check、driver install/status usbip、service install/uninstall/start/stop/status 保持显式子命令，旧顶层模式参数移除。Linux
  服务启动命令同步去掉 run。按用户明确要求删除旧启动脚本，并移除发布流程中的复制及 chmod 步骤。
- Linux 仅 systemd 用户服务，graphical-session.target 启停，直接启动绝对路径可执行文件；不使用系统服务、sudo、linger 或
  OpenRC。Windows 为 LocalSystem 原生 SCM 管理进程，在活动控制台用户 token 下启动桌面代理；未登录等待、会话切换回收、代理退出后重试，命名事件优雅退出、Job
  Object 在管理进程异常退出时回收代理。不支持 RDP 多会话、安全桌面串流；SCM RUNNING
  不代表已串流。安装不立即启动，不覆盖已有服务；卸载前须停止，不删除配置/日志。详见 wheel README。
- 缺失配置报实际绝对路径及 config generate / --config 提示；读取权限不足、目录、非 UTF-8 分别给出说明，不自动创建凭据。驱动
  status 仅检查前提条件，不开监听或导入设备。
- 验证：独立临时测试工程用配置/采集替身检查真实 CLI/服务/配置读取模块，7 项测试及 all-targets 严格 Clippy --no-deps
  通过；Windows API 类型已检查，Linux unit 生成/转义测试在 Windows 运行。rustfmt 与 diff --check 通过。这不是完整 wheel
  编译/CLI 集成测试，也未做真实 SCM/systemd 安装、登录切换、停止清理或 Linux 实机验证。
- 继续遵守 wheel 暂不构建：未生成/部署 wheel 主机程序，未安装/启动服务、修改运行主机、用户 TOML、凭据或平板。源码依赖仅扩展已存在
  windows-sys 的服务等 API features；工作区原有 Cargo.lock 改动保留。后续需获准构建 wheel 后执行完整测试及两平台服务实机验证。

## 期限恢复与可靠窗口（2026-12-14，当前，覆盖下方停等/无 NACK 记录）

- 本轮用户授权构建最新版 wheel、安装 Android 并实机测试，旧“wheel 暂不构建”限制失效。视频/系统音频/麦克风重组额度分别
  64/32/32，共享 32 MiB 预留上限；期限仍按协商设置。完整关键帧等待至少 20 ms 乱序宽限后可越过残缺参考链；关键帧请求限频 max
  (100 ms,2×探测 RTT)。
- 追加 v1 Datagram8 MediaNack(track,frame,missing,remaining_ms)，每帧最多两轮、每请求最多64片，先等乱序/RS，剩余期限不足
  RTT+5 ms 不请求。整帧全丢暂无片数元数据，不请求。发送缓存最多64帧/32
  MiB/协商期限，补发队列128，按请求剩余期限与缓存期限双重淘汰；每tick最多四片，共享flight/CDG/pacer、新认证序号，真实丢包仍退让。retransmissions现在混合控制重试和媒体补发，不能当补发成功数。
- 可靠控制改32条窗口，接收有界乱序缓存并按序交付，独立ACK，保留应用背压与USB/输入顺序。初始RTO80ms，Karn采样、SRTT/RTTVAR自适应40ms..2s、指数重试退避，首次发送5秒截止。CDG黑洞超时改max
  (4 SRTT,500ms)，真实丢包减半及固定协商RS保持；未实现自适应FEC，未完成带宽阶跃/公平性优化。
- 最终session76单元、12三运行时协商、5 SDK、2 doctest通过；native35通过/硬件1 ignored，session/native严格Clippy通过。Android
  assembleDebug/lintDebug通过，已安装192.168.2.57:37003；NativeSmoke PASS。wheel Windows windows,usbip-win2,wayland
  Release成功构建并用于以下测试。构建后工作区另有服务模块并发变化，后续wheel检查以最新日志为准，不覆盖该工作。
- 实机15秒HEVC局域网20Mbps：660提交/596渲染回调、0过期、音频0欠载/0丢块；PyroWave默认码率：520
  GPU提交、0过期、音频0欠载/0丢块。跨端时钟误差HEVC171.382ms、Pyro9.688ms；不能用跨端均值宣称真实屏幕延迟或无回归。尚无修改前相同固定画面的桌面A/B。
-
代理每方向40ms延迟、5ms抖动、1%丢包、30Mbps、seed17，接收期限300ms：HEVC关闭FEC为228提交/203回调、8过期、音频145欠载/9丢块；RS8+2为123/113、20过期、136欠载/11丢块，均仅达到播放通过门槛，不能写成流畅。CDG随机丢包反复减窗，关闭FEC轮目标曾降至约1.3Mbps；RS没有改善该短测，不能推荐开启或宣称高RTT吞吐问题解决。非受控无线/桌面顺序短测，非等画质A/B。
-
本地120×64KB认证UDP微基准：legacy76.581/70.014ms，新排序FEC关80.341/78.657ms，RS8+2为111.351/108.786ms，0过期/拒收；新增缓存有额外开销，不宣称无性能回归。日志android/build/transport-next-{session-final,final-tests,clippy-final,android,wheel,lan-hevc,lan-pyro,impaired-hevc,impaired-rs,local-perf,smoke}.log。协议文档已同步。代理支持显式--bind局域网IP，默认仍回环。
- 本轮随机临时配置/密钥、24810测试主机及24820代理已清理，平板恢复MainActivity；用户wheel.toml、已保存实例/密钥均未改。未实测Tailscale/DERP、长期稳定性、物理显示延迟或可靠USB吞吐。

## 统一传输协商、RS 与实例配置（2026-12-14，当前，覆盖下方 XOR/v2 记录）

- 按用户要求 VERSION 恢复为 1，Release 前继续调整开发期线格式；不实现旧构建迁移兼容，双方需同步更新。rat-core::transport 提供
  TransportConfig（downlink/uplink）、DirectionConfig、CongestionAlgorithm（Off/Cdg）、FecConfig（Off/Rs）、CdgParameters、TransportCapabilities。SessionBuilder::
  transport_config 选择本次会话策略，HostBuilder::transport_capabilities 限制支持算法及 RS 上限，negotiated().transport
  暴露最终结果。
- Capabilities 公布算法/RS 上限，Selection 携带两方向策略，主机严格验证，Ready 确认原请求；普通和 callback
  路径均在媒体发送前应用。不支持参数拒绝，不静默回退；不写远端 TOML。默认下行 CDG 开、上行 CDG 关、双向 FEC 关、重组 150
  ms；重组配置作用于对应接收端，CDG 参数作用于对应发送端。旧 stream_config/enable_cdg 暂保留为底层兼容接口，协商策略优先。
- XOR 替换为 reed-solomon-erasure 6 / GF(256) 系统 RS 独立 fec.rs。每组 4..32 数据片、1..8 校验片，1000
  字节，尾组用实际数据片数、尾片补零。每组计算一次全部校验并缓存；ProtectedMedia 增加 parity_shards，校验 index=
  组序号×校验数+组内序号。认证后先核对协商 FEC 再恢复；单分片允许省略校验。校验计入 flight/CDG/pacing、恢复不伪造
  ACK。排序/期限/关键帧恢复保持独立；无 NACK/选择性重传或自适应冗余。
- Android 实例“串流设置→高级配置”按下行（视频/系统音频）与上行（麦克风）切换，配置 CDG、RS
  数据/校验数、组装期限；默认配置采用同结构，只复制到新实例。实例持久化/请求增加 transport，旧全局或 stream 配置迁移：保留接收期限及上行
  CDG 参数，旧 XOR 不自动开启 RS。主机 wheel 移除连接后强制启用 CDG，编码预算扣除 RS；TOML
  示例改为可缺省 [stream.transport_capabilities]。
- 启用默认 CDG 暴露 compio 短超时取消 recv 吞媒体包；已将持久接收放在 CompioUdpSocket 后端，保留挂起 recv_from
  和缓冲，交付时复制，不改普通 Transport 的 Send 属性。定向取消后恰好交付一次测试与三运行时 callback 测试通过；每个 compio
  socket 使用 64 KiB 接收缓冲，不增加线程。
- 最终 Release：session 72 单元通过/1 手动 perf ignored，三运行时协商 12、SDK 5、doctest 2；native 35 单元通过/硬件 1
  ignored。RS 覆盖任意双数据/校验缺失、超过冗余失败、认证线格式乱序/尾组恢复；协商覆盖双向应用与能力拒绝。core no_std
  check、session/native/backend all-targets 指定 features 严格 Clippy --no-deps 通过；Android assembleDebug/lintDebug
  通过，日志
  transport-rs-{final-tests,clippy-final,android-final}.log、transport-compio-receive.log、transport-core-nostd.log。
- 本地认证 UDP 微基准 120×64 KB、逐包发送接收、无 pacing/编码/显示：legacy 71.265/71.509 ms，新排序/FEC关闭 75.786/75.334
  ms，RS 8+2 107.801/104.767 ms，均 0 过期/拒收。RS 有额外开销，不能称无性能回归或等同屏幕延迟；日志
  transport-rs-local-perf.log。未做完整本地桌面→平板 A/B 或 Tailscale 实测。
- APK android/app/build/outputs/apk/debug/app-debug.apk 已生成，未安装。继续遵守 wheel 暂不构建：仅修改主机源码/示例，未构建/部署主机；运行
  wheel、用户 TOML、凭据、已保存实例与设备状态未通过工具修改。要验证下行配置需后续同步主机；旧开发期 v1 也不能直接与本次 APK
  配对。

## Android 每实例串流配置（2026-12-14，当前）

- 创建实例只填写名称、地址和密钥（保留局域网发现）；创建时复制默认串流配置。编辑实例通过“串流设置”子页面调整基础配置，并展开高级配置（CDG、FEC、重组期限），返回后保存实例才提交。
- 原独立全局高级页面合并进“默认串流配置”的高级展开区域。ConnectionSettings 持有 advanced，实例序列化及连接请求均使用各自配置；默认设置只影响后续新建实例。
- 旧实例缺少 stream 时复制原全局高级配置并保存快照，保持原连接行为；后续修改默认值不会影响已有实例。Android
  assembleDebug/lintDebug 通过，日志 android/build/instance-stream-settings-build.log；未安装、未做实机 UI 测试，wheel 未构建。
- RS、统一传输算法配置/会话协商及协议恢复为 1 仍待落实；目前底层仍是上一轮 XOR/VERSION=2，不把本次 UI 调整解释为已实现这些协议要求。

## 本地传输配置、媒体恢复与回环模拟（2026-12-14，当前）

- rat-session SessionBuilder/HostBuilder 新增 stream_config(StreamConfig)，普通与 callback 路径均接入。重组超时默认 150
  ms（1..10000）；CDG 参数可配置且默认退让乘数必须小于 1。Android 设置新增“高级串流设置”，本机全实例共享、重连生效，默认不上行启用
  CDG；不远程修改 wheel。wheel 新增可缺省 [stream]/[stream.cdg]，示例已更新，不改用户 wheel.toml。
- 协议升级 VERSION=2；能力/选择阶段拒绝旧版本，两端须同步更新。新 ProtectedMedia 使用每轨独立发送序号和显式
  track/total/group/index/parity。默认 8 数据分片 + 1 XOR 校验，每组最多恢复一个缺包（不是
  Reed–Solomon，两包丢失不能恢复）；group=0 可关闭，4..32 可配置。校验分片先认证、计入媒体 flight/CDG/pacer，FEC 恢复不伪造
  ACK、不隐藏原始丢包；wheel 视频预算扣除 FEC 开销。
- 每轨独立顺序交付，缺帧/残帧按本地期限放弃；旧帧不能复活或逆序覆盖。视频不可恢复损失后停止交付预测帧，遇关键帧恢复；RequestKeyframe
  合并、最多每 500 ms 请求一次并受可靠队列预算限制。PyroWave 每帧 keyframe 可自然恢复。最多 8 个媒体重组，数据/位图/校验预留受
  32 MiB 上限。新增 FEC、迟到分片、视频不连续统计。
- CDG 增加有界带宽探测：非应用受限、非慢启动、低梯度/低排队且距退让至少 max(4 RTT,500 ms) 时尝试；每次最多增窗 10%，且不超过
  rate×5 ms 默认预算；默认探测间隔 1000 ms。下一轮若交付速率无 >2% 收益或排队增长则回退，真实丢包取消探测再减窗。仍是 CDG
  启发式，不是 BBR，不保证真实队列精度或高 RTT 最优恢复；尚无端到端带宽阶跃/公平性结果。
- Release：session 68 单元通过（另 1 手动性能 ignored）、三运行时协商 12、SDK 5、doctest 2 通过；native 34 单元通过，硬件 1
  ignored。session/native all-targets 严格 Clippy --no-deps 通过；Android assembleDebug/lintDebug 通过。日志
  android/build/recovery-{tests,session-all,clippy,android-final}.log。
- 本地认证 UDP 微基准：120×64 KB、同进程逐包发送/接收、无 pacing/编码/显示；旧路径两轮 77.411/78.435 ms，新顺序路径关闭 FEC
  82.044/80.685 ms，8+1 FEC 96.944/101.540 ms，均 0 过期/拒收。存在额外开销，不能写成“无性能回归”，也不能将它换算真实屏幕延迟。日志
  recovery-local-perf-final.log。完整桌面→平板本地显示 A/B 尚未进行。
- 固定种子分片模拟（50 ms 传播与 0..14 ms 抖动）：无主动丢包 40/40，随机场景丢 10 分片仍 40/40，三连丢突发 36/40、4
  过期，内存释放归零；recover 计数也可能包含校验先到时提前恢复迟到分片，不能解释为全是实际网络丢失恢复。日志
  recovery-simulation.log。
- tools/network-sim.mjs 是仅绑定 127.0.0.1 的有界双向 UDP 代理，可配上下行延迟/抖动/丢包/带宽/队列/突发丢包与种子。tools/network-sim-test.mjs
  双向 echo 与延迟验证通过（54.35 ms）；用法 tools/NETWORK-SIM.md。代理未做完整带视频会话的网络阶跃实验，不能替代 Wi-Fi
  MAC/DERP/TCP/显示测试。
- 用户此前明确 wheel 暂不构建，继续遵守：本轮未构建/部署 wheel，未安装或连接平板、未改凭据/保存实例/运行主机。同步 APK 为
  android/app/build/outputs/apk/debug/app-debug.apk，不能与当前旧 v1 主机直接配对；端到端硬件回归需后续同步主机。尚未实现媒体
  NACK/选择性重传或多缺包 FEC。

## 每设备 USB 异步队列（2026-12-14，当前）

- android/native SessionUsb 的 UsbRelay 由单一 FIFO 改为每设备 FIFO，轮转设备公平推进；某设备 WouldBlock
  保留其队首并尝试其他设备，所有设备都无进展后才等待完成事件。每轮最多 32 次尝试，不增加线程或独立网络发包器。同设备
  Request/Data 顺序与配置屏障保持不变，尚未实现端点级队列隔离或取消请求越过同设备屏障。
- 单设备最多 8192 消息/2 MiB OUT 数据，全局最多 16384 消息/4 MiB、32 个非空设备队列。共享 nusb 的 32 pending 全局限制仍存在；可靠网络层仍
  stop-and-wait，USB 统一拥塞窗口仍未实现，不应宣称彻底消除跨设备阻塞或提升文件吞吐。
- native Release 34 单元通过（新增设备1永久背压时设备2 Request/Data 可推进，取消 poll 后恢复无丢失/重复，计数归零）；native
  严格 Clippy 通过。assembleDebug/lintDebug 通过，APK 已安装 HA21F8AS。
- 新 APK 实机双设备会话已建立，授权 DeviceId1/2，Windows SanDisk USB 大容量设备及 HID-compliant game controller 均
  OK，磁盘可枚举。仍有磁盘 Stall，未做受控文件复制/手柄同时输入、吞吐或最长停顿对照，Xbox1010模式/LED/震动仍待验证。日志
  usb-device-queues-{test,clippy,build}.log，运行日志继续 usb-enumeration-host.err.log。本轮图标删除已随新版 APK 部署。

## USB 磁盘恢复与手柄待查（2026-12-13，当前）

- 后续实测定位手柄授权后 14 ms 被 release：内核驱动接管触发 InputManager 重分类，refresh 的 isExtraPeripheral 筛选撤销
  selection/lease。现保留 selected 且 owned 且物理 manager.deviceList 仍存在的设备，不绕过 OS
  权限或物理断开；用户取消选择仍生效。assembleDebug/lintDebug 通过并部署。
- 新网络重连后设备为 GameSir VID3537/PID1082（之前 PID1010 XboxComposite，模式不同，不能当同模式 A/B）。Windows HID-compliant
  game controller 及接口均 OK；winmm joyGetPosEx 只读采样实际读到 buttons=0/1/2 和 z/r 轴变化，确认当前模式按键/摇杆到达。仍有少量
  TimedOut/Error，震动、长期稳定、1010 Xbox 模式未验证。
- 已获用户同意将平板保存实例地址更新为 172.17.249.16:24800，凭据未变；ADB 172.17.249.99:
  33475。此前“等待地址确认”已失效。当前平板保持串流，供用户按键验证。

- U 盘实机 SET_CONFIGURATION 返回 Android usbfs EBUSY。nusb 0.2.9 public detach_kernel_driver 在 Android
  无操作；AndroidUsbCapture 新增授权 FD 上的 USBDEVFS_DISCONNECT/CONNECT DriverLease，释放 native 接口后恢复本地驱动。移除早期无效
  Java claim/release 尝试；最终移除 Java 尝试后的 APK 尚待复测。
- 同端点请求使用本地异步互斥，避免 nusb 独占 endpoint handle 冲突，不新增独立网络调度；配置操作等待已有请求，不再直接返回虚假
  Error。IN 接收缓冲按 packet size 向上对齐，支持磁盘 13 字节 CSW 等短包，实际超出远端请求长度返回 Error，不静默截断。
- 移除 Java 尝试前实机确认 SanDisk 123060879360 字节磁盘 Online/Healthy，E: exFAT Healthy，根目录只读枚举成功（未写用户文件）。手柄仍仅
  XboxComposite，未证实功能控制器、按键或震动可用。不能宣称 USB 全部修复。主机诊断日志 usb-enumeration-host.err.log，Android
  HamsterUsb 有限前 40 个 GameSir 请求日志。
- hamster-input 6 单元通过，input/native Windows 严格 Clippy 通过；短包修复 APK assembleDebug/lintDebug 通过并部署。移除重复
  Java claim/release 后 assembleDebug/lintDebug 再次通过，实机待网络恢复后重测。Android 专有 ioctl
  路径已构建、实机磁盘验证，但待增加静态检查覆盖。USB 共享拥塞窗口仍未实现。
- 网络已变化：ADB 自动发现 HA21F8AS 为 172.17.249.99:33475，电脑 WLAN 172.17.249.16；保存实例仍为 192.168.2.110:
  24800。已向用户询问是否更新实例地址，未获答复前不修改。地址为当时快照。

## USB 背压断连修复（2026-12-13，当前）

- 实机主动连接复现 Android HamsterSession: drain USB events before submitting more work；主机仅见 peer closed
  session。SessionUsb 改用有界 FIFO（最多 16384 消息、4 MiB OUT 数据），完成事件优先，WouldBlock 保留未接受的队首并等待事件后重试；轮询取消不丢请求，OUT
  顺序不变。保持原会话发包方式，未新增独立线程/独立网络调度，未实现 USB 总流量共享拥塞窗口。
- 复测进一步发现 unknown USB OUT request：权限拒绝的 OUT 请求提前完成，后续已在途数据变成未知请求。NusbCapture 对此先消费完整有界
  OUT 数据，再完成 PermissionDenied；不执行被拒绝的物理操作，不放宽权限。其他错误仍传播。
- native 33、input 5 单元通过（含背压重试/轮询取消/OUT 拒绝多分片回归），两 crate 本机 release all-targets 严格 Clippy
  --no-deps 通过，assembleDebug/lintDebug 通过，最终 APK 已安装。22:43:38 连接至至少 22:44:36 无断连/新增 HamsterSession
  错误；usbip port 显示 3537:1010 手柄和 0781:5591 SanDisk 均 in use。之前 22:40 首轮后出现重连及 OUT
  错误，保留日志，不算最终修复后的通过记录。按键、震动、长期稳定和断连清理仍待验证。

## USB 接入后退出排查（2026-12-13，重启后）

- 确认 Windows usbip2_ude / usbip2_filter 均 Running，USBip 客户端存在。旧 audio-interleave-deployed.err.log 在 13:46:09Z
  连接后约 0.3 秒明确报 unsupported or invalid USB/IP submit request，不是所有退出均为超时。
- 上游 usbip-win2 drivers/ude/proto.cpp 将非等时 number_of_packets 写为 -1；原解析器只接受 0。现兼容 0 与 -1，仍拒绝真实
  ISO 包和其他负值；非法 submit 日志补 command/direction/endpoint/length/packet_count
  字段。没有抓到本次真实请求头，兼容性缺陷已确认，但不能宣称所有实机退出均已修复。
- hamster-device Release 测试 19 通过、1 硬件 ignored（含 -1 控制/中断连续请求及完成返回 TCP 回归），all-targets 严格 Clippy
  --no-deps 通过；windows,usbip-win2,wayland Release 构建完成，已重启主机使用新程序，日志
  android/build/usb-noniso-deployed.err.log。用户配置与密钥未改。真实 USB 导入、按键/震动、持续传输和多次重连仍待复测。

## 重启前交接（2026-12-13，历史恢复入口）

- 用户正在完成 wheel 的 USB 驱动安装，需要重启电脑；本轮在此暂停实机排查，不自动重装驱动或重启。HEVC
  短测的空错误可能与驱动安装状态有关，这是用户提出的待验证假设，尚无因果证据；继续保留 passed=false / failure
  为空的失败结果，不能写成已修复。
- 最新完成音频在视频分片间优先发送、共享 CDG/pacer/在途窗口，以及独立 Android 音频播放线程、输入主动唤醒与 USB/IP
  有界批量泵送。测试和实机指标见下节；PyroWave 音频供给改善，但长期稳定性与可听质量尚未验证。可靠控制仍 stop-and-wait / 80
  ms 重试，USB 总流量统一拥塞预算和 wheel 麦克风播放仍待实现。
- 最新 Release 为 target/release/hamster-wheel.exe（windows,usbip-win2,wayland feature 组合，Windows 实现），同步 APK
  已安装；wheel.toml、用户密钥和实例配置未改，临时测试凭据已清理。部署日志
  android/build/audio-interleave-deployed.err.log；最后看到 PID 16144，但最后端口查询没有 24800 UDP
  端点，不能假定仍在监听。所有进程、端口和网络地址在重启后重新查询。
- 重启后先确认 usbip-win2 驱动加载及 USBip 客户端可用，检查 wheel 启动能力日志和 24800 UDP 监听；此前未检测到 C:
  /Windows/System32/drivers/usbip2_ude.sys，仅代表安装前快照。重新查询 HA21F8AS 的 ADB 地址与电脑 IP，再复测 HEVC
  空错误、HEVC/PyroWave 连续播放和多次断开重连；保留 audio-interleave-repeat-* 原始失败日志作对照。
- 驱动完成安装不等于虚拟 USB 端到端已验证：还需真实设备导入、手柄按键/震动、持续传输及断连释放。若空错误仍出现，继续定位主机日志、Android
  会话退出与测试错误上报，不能直接归因 USB。

## 音频分片间优先发送（2026-12-13，覆盖此前整帧不可抢占状态）

- 新增 SessionIo::
  send_media_scheduled；视频分片前最多插入一帧有界音频（最多7680编码字节，支持多分片），音视频独立媒体ID、同端口、同flight窗口/CDG/pacer。音频不绕过拥塞预算，保留视频依赖顺序与Input/USB交付。旧send/send_media_with_controls行为兼容，线格式未改。SDK验证方向权限，限制优先包不能为视频。
- wheel分片间从单项音频队列取包，按音频采集session_start时钟丢弃超过60ms的待插入包；不得用视频transport
  origin比较音频时间戳。最坏窗口等待仍由共享拥塞预算决定，并非独立无限制带宽。
- session 59单元（含3840字节音频在2500字节视频结束前完成、两轨正确重组）、12协商/5 SDK/2 doctest通过；wheel14单元/4
  CLI通过，9硬件ignored；session/wheel指定features严格Clippy通过。最终wheel时间基准修正后重跑主机测试/构建。原features构建缓存目录删除拒绝访问，未清理用户目录，使用windows,usbip-win2,wayland组合成功构建同Windows实现。
- 实机PyroWave各15秒：首轮音频2864640字节、0欠载/0软件丢块，视频717提交/591 GPU提交、0过期；重复音频2822400字节、11欠载/0丢块，视频693
  GPU提交/0过期。此前320–436次欠载的短测不可当受控A/B百分比，但连续供给明显恢复，尚不能承诺长期零欠载。重复HEVC音频2588688字节、0欠载/0丢块，762渲染回调/0过期，但测试整体passed=
  false且failure为空；保留失败，不宣称整轮通过。日志audio-interleave-real-*和audio-interleave-repeat-*
  。跨端时钟误差部分过大，不用均值证明显示延迟改善；未验证可听质量。

## 整体检查与第二轮调度优化（2026-12-13，优先于下方首轮）

- 最后修复 Windows 空闲 loopback 超时晚醒只补一帧的时钟欠供：按实际 elapsed/20ms 补齐，单次最多16帧。wheel
  测试/严格Clippy/Release构建通过；同平板PyroWave复测680提交/0视频过期，音频1528320字节、2软件丢块、AudioTrack欠载320（前次436，场景/无线链路不固定，不能作为可靠提升比例）。仍有显著欠载，整帧视频发送不可抢占和音频供给调度仍是后续重点。跨端时钟误差257.527ms，延迟均值不作结论。


- 最终音频统计补测：HEVC
  625回调/0过期、音频写入1731840字节/0软件丢块，但AudioTrack欠载534；同主机紧接PyroWave握手超时，单独新主机复测通过。加入最多40ms启动预填充后PyroWave
  601提交/0过期，音频1363200字节/0丢块、欠载436；预填充未解决持续欠载，音频采集/发送供给节奏仍需继续优化，不能宣称连续播放稳定。最终APK构建/Lint通过并安装，日志overall-pyro-prefill-*
  ；临时凭据已清理。运行中发现外部 --install-usb-driver 进程，不终止、不重复安装。


- Android 新增 AudioPlayer：AudioTrack 由独立 THREAD_PRIORITY_AUDIO HandlerThread 创建、非阻塞写入及释放，视频解码/Surface
  重建不阻塞音频。每次最多写四块，待写时 2 ms 重试；只丢弃尚未部分写入且本地等待超过 60 ms 的整块，保留采样对齐。三块软件队列；音频
  DEBUG 聚合统计 written_bytes/dropped_chunks/queued_chunks/underruns，不逐包日志。此处帧龄仅接收后本地等待，不是跨端采集延迟。
- wheel 音频/视频编码生产队列拆为各一项，发送仍共享 CDG 且整帧媒体不可抢占；未宣称解决所有音频网络等待。Android
  输入先排队但最多占三个可靠预算槽，为 USB 保留一项，避免持续输入饿死 USB。可靠传输仍 stop-and-wait/80 ms 重试，USB
  总流量拥塞预算仍待实现。
- USB/IP 每客户端每轮最多执行十六次有进展的泵送，无进展/背压立即退出，保留请求顺序和每设备管理屏障；八请求单轮突发回归通过。Windows
  未检测到 C:/Windows/System32/drivers/usbip2_ude.sys，未自动安装驱动，真实虚拟 USB 仍不可据此宣称可用。
- 整体 Release 测试涵盖七个 crate，session 58 单元/12 协商/5 SDK/2 doctest、native 32、device 18（另1硬件 ignored）、input
  4、wheel 14/4 CLI（9硬件 ignored）、backend 6 单元及 CPU/Opus 等集成通过；指定 Windows/USB/三运行时 feature 的 workspace
  all-targets 严格 Clippy --no-deps 通过，不代表 Linux/全部 feature 组合。Android 构建/Lint、实体 NativeSmoke 通过。
- 首次独立音频线程实机各15秒：HEVC 773提交/730回调，0过期，采集到回调52.83 ms（时钟误差估计2.761 ms）；PyroWave 720
  GPU提交，0过期，时钟误差256.549 ms，跨端均值不作结论。本地接收到输出分别19.33/7.11 ms，终点不同不能直接比较；场景未固定，不宣称提升百分比。日志
  overall-stream-*，临时凭据清理、平板恢复主界面。此轮未验证真实键鼠落点、手柄震动或可听音频质量。

## 输入、USB、音频首轮调度优化（2026-12-13）

- Android 输入/麦克风入队通过 Event 主动唤醒会话；先注册监听再排空队列，避免丢失唤醒。输入先于 USB
  使用可靠发送预算，仍保留按键/触点生命周期顺序及相邻移动合并。可靠控制仍逐条等待 ACK、固定 80 ms 重试，未改协议窗口。
- SessionIo::send_media_with_controls 在媒体分片间交付已验证的 Input/Usb；wheel
  使用此接口，避免等整帧发送完成才分发设备事件。其他可靠控制构成顺序屏障，不能越过；同步回调必须快速返回。普通 send
  保持原行为，线格式未变。
- wheel 设备工作线程采用 park_timeout(2 ms)，入队和断连 unpark；无工作时仍周期 pump USB。使用 OnceLock 发布线程句柄，不能在
  compio 线程同步等待 blocking 工作任务启动。USB/IP 事件化及多请求批量泵送尚未实现。
- 主机音频采集/Android native 麦克风软件队列从 8 帧降至 3 帧（当前 20 ms/帧，容量约 60 ms）；Android 播放软件队列从 16 帧降至
  3 帧，AudioTrack 请求缓冲从至少 100 ms 降为至少 40 ms（仍服从平台 minimum），申请
  PERFORMANCE_MODE_LOW_LATENCY。容量不等于实测延迟；尚未拆分音视频线程/发送队列、实现帧龄淘汰与播放积压统计，未缩短 20 ms
  分帧。
- 验证：session 最终 58 单元通过，前一轮 12 协商/5 SDK/2 doctest 通过；native 32 单元、wheel 14 单元/4 CLI 通过（9 硬件测试
  ignored）。Android assembleDebug/lintDebug 通过、同步 APK 已安装，实体平板 NativeSmoke PASS。本轮 native/session/wheel 严格
  Clippy 通过；Release（windows,usbip-win2）已部署，24800 监听确认，用户配置未改；启动探测仍报告 USB forwarding
  unavailable，驱动/客户端实际可用性待排查，未据此宣称 USB 实机可用。尚无输入落点/USB 按键震动/音频连续播放的本轮延迟对照，不宣称性能提升百分比。

## 当前 CDG 稳定性调整（2026-12-13，覆盖下方历史参数）

- 2026-12-14 针对“平滑但码率退让过频”仅降低延迟退让触发激进度：正梯度门槛从 1 ms 提至 2 ms，最小退让间隔从 200 ms 延至 500
  ms，概率系数从 42 降至 18；每次延迟退让的原有约 0.707 窗口乘数不变，真实丢包/反馈黑洞仍保留减半。CDG 14 项定向单测通过；HA21F8AS
  新包名实机安装。旧/新 Release wheel 配对短测：HEVC 各 15 秒均 0 次延迟退让、0 过期帧；PyroWave 两次交替顺序中旧版各累计
  4/7 次延迟退让，新版均 0 次。丢包退让旧/新版分别为 1/2、2/5；反向复测丢失数据报为 39/129，过期帧旧/新版为
  0/2，显示链路明显变化。测试非受控无线网络/固定画面，支持延迟触发计数下降的初步观察，不足以证明画质、整体卡顿或吞吐改善。日志
  android/build/cdg-trigger-{before,after,repeat}-*；使用随机临时密钥及 24810，临时配置已删、平板已回应用主界面、用户
  wheel.toml 未改。
- RTT 改按 100 ms 时间常数平滑，非启动轮次至少两个样本；应用受限统一结合窗口阻塞、pacing 等待占比和供给速率，Stats
  不再仅取窗口阻塞的反值。仍属传输侧近似，尚未直接区分采集慢与编码慢。
- 延迟退让后观察至少 max(4 RTT,200 ms)，比较轮次最小 RTT；持续增长不视为无效退让。五次平坦观察才允许最多 500 ms 的有限
  shadow 恢复，每轮额外补偿最多 1 MSS，shadow 目标不随恢复同步增大；真实丢包重置观察和 shadow，仍减半。该方案是 UDP
  适配的启发式设计，未宣称原版 TCP CDG 完全等价。
- 防重放从 128 扩为 8192 包固定环形位图（每会话 1 KiB），只在认证和合法解码后提交状态，保留重放拒绝；改善高码率乱序容忍。不是媒体重传，超过丢包时间门槛的晚包仍可能被判丢。wheel
  媒体最低目标从约 2.2 Mbps 降到 256 kbps，仍受最小包窗口、RTT 和编码质量约束。USB 总流量约束、完整带宽阶跃/反向拥塞/公平性实验尚未完成。
- session 56 单元（含 ACK 频率独立 RTT、持续增长队列不跳过退让、有限 shadow 恢复、位图乱序/绕回）、12 协商、5 SDK、2 doctest
  通过；Android assembleDebug/lintDebug 通过并安装同步接收窗口 APK。首轮实机各 15 秒：AV1 801 提交/782 回调、采集→回调均值
  72.79 ms，误差估计 3.423 ms；PyroWave 696 GPU 提交、均值 73.45 ms，误差估计 8.732 ms，均 0 过期。同步 APK 后复测 AV1
  787/774、0 过期，启动误差达 163.363 ms，均值不作性能结论；PyroWave 677 提交、76.53 ms、误差 4.648 ms、0 过期。日志
  cdg-observe-* / cdg-observe-final-*。均非物理显示延迟，测试并非固定画面和受控网络。
- 最后补充有界 shadow 目标修正后重新跑单元与严格检查并部署；上述实机在该一行收尾前完成，不把它作为收尾修改后的性能测量。用户配置未改，临时测试凭据/24810
  主机清理，平板恢复 MainActivity；运行 PID 仅以实际查询为准。本轮未给 USB 总流量添加统一窗口，也未完成完整网络模拟器验证。

## 当前 GPU 选取：同卡优先而非强制（2026-12-13）

- 用户最新要求取代历史的强制同卡限制。rat-backend 的 FfmpegVideo::hardware_gpu / FfmpegEncoder::on_gpu 和
  PyroWaveBuilder::hardware_gpu 现在优先指定采集 GPU，初始化失败后逐张尝试其他物理 GPU，再走 FFmpeg/wgpu 通用硬件发现；Auto
  最后允许软件，HardwareOnly 允许跨卡但禁止软件，Software 跳过硬件。仅初始化回退，运行中错误不静默切换。无单一采集 GPU
  时使用自动编码选择，不再强制 CPU。采集卡仍在启动时确定，同卡不代表零拷贝。
- 已实测同卡 HEVC QSV 和 PyroWave DX12 仍选 Intel UHD；指定 Intel、仅提供 NVENC 候选的 HardwareOnly 跨卡回归通过。缺失优先
  GPU 的 PyroWave 策略测试通过，backend 6 单元通过。
- Release 已部署，平板 AV1 20 Mbps/15 秒 passed=true：Intel 采集，日志明确选择 NVIDIA RTX 5060 Laptop 的 av1_nvenc，764
  提交、738 渲染回调、0 过期；PyroWave 585 GPU 提交、0 过期。启动期时钟误差估计分别达 398.494/269.665 ms，不用该轮均值作性能对比。日志
  gpu-preferred-{host.err,av1-tablet,pyro-tablet}.log。
- 构建期间发现工作区新增 wheel/build.rs 使用新版 sha2 摘要的 LowerHex 不兼容，已仅改为逐字节十六进制格式化，保留原 USBip
  下载/校验逻辑。用户配置未改，临时随机凭据/24810 主机已清理，主机 PID 33816 仅快照，平板回 MainActivity。历史“Intel AV1
  不支持导致不能回退 NVIDIA”“硬件编码不得跨卡”均不再代表当前策略。

## 当前 CDG 参数调优（2026-12-13，优先于下方阶段记录）

- 保留 pacing 调度误差最多追赶 100 微秒，防逐包唤醒误差持续累积；发送窗口增加 rate×5 ms 的 ACK 批量等待补偿，但不提高
  pacing 速率。wheel 待发送编码批次由 2 项降至 1 项，已编码参考顺序不变；真实丢包退让直接减半当前窗口，避免 shadow window
  抵消减窗。未放宽延迟噪声/退让门槛、HyStart 和丢包时间门槛。
- 已撤回 1 ms 批量 pacing 实验：该轮 HEVC 80.54 ms/6 过期、PyroWave 107.35 ms/5 过期，日志 cdg-tune-pacing-*，不能作为当前参数。
- 同机各 15 秒基线：HEVC 705 回调、采集→回调 61.28 ms；PyroWave 510 提交、采集→GPU 提交 103.84 ms，均 0 过期。保留方案首轮
  HEVC 713/55.95 ms，PyroWave 613/77.48 ms；重复 HEVC 678/62.84 ms，PyroWave 611/78.84 ms，均 0 过期。PyroWave 提交帧数约提高
  20%，该轮平均帧龄约降低 24–25%；HEVC 延迟改善未稳定复现。测试画面/无线链路并非严格固定，PyroWave
  实际码率不同，不把这些数字解释为等画质或复杂网络保证。误差估计 HEVC 3.553–5.737 ms、PyroWave 8.521–10.275 ms，均非物理显示延迟。日志
  cdg-tune-{baseline,balanced,repeat}-*。
- AV1 20 Mbps 补测在初始化阶段被拒绝：当前采集卡 Intel 不支持 AV1 QSV，NVENC 因同卡策略不可回退。未绕过同卡限制，不能宣称本轮
  AV1 性能验证通过。
- 验证：session 52 单元、12 协商、5 SDK、2 doctest、严格 Clippy；Windows wheel 14 单元、4 CLI 和严格 Clippy 通过，9 项硬件交互测试
  ignored。Release 已部署恢复主机（PID 38584，仅快照）；本轮未改 Android 源码或协议线格式，继续使用前轮同步 ACK APK。临时凭据/24810
  主机已清理、平板恢复 MainActivity、用户 wheel.toml 未改。下一步仍需可重复动态画面、带宽阶跃/反向拥塞/公平性实验，不能称调参已覆盖所有网络。

## 当前 CDG：前四项缺口已补（2026-12-13）

- 新增认证 MediaAck 批量区间确认（最多 32 区间、最短 5 ms 一次），真实在途字节窗口和最多 8192 项发送记录；满窗时保持接收/tick
  驱动并等待，媒体不重传。ACK 线性扫描，Stats 记录在途、已确认、丢失及实际 ACK 包/字节开销；最后媒体后 200 ms 内每 25 ms
  重发快照，避免末尾 ACK 丢失锁窗。
- CDG 改由媒体 ACK 的交付与 RTT 驱动，以发送时间边界推进轮次，最短 max(RTT,25 ms)，应用受限不扩窗。新增慢启动和 HyStart
  延迟分支（启动轮次至少 8 个样本）；批量 ACK 会污染 ACK train，未启用该分支。乱序须同时满足序号与包龄门槛才判丢，超时清理有界；恢复覆盖退让前的已发送批次，旧包后续丢失不重复降窗、旧
  ACK 不扩窗。
- 时钟探测两端均降为最多每 250 ms 一次（合计最多约 16 个请求/响应包每秒），只负责时钟同步，CDG RTT 使用媒体 ACK，100 ms 累计
  Feedback 只保留观测用途。协议开发期版本仍 1，两端必须同步更新，布局见 docs/PROTOCOL.zh-CN.md。
- 验证：rat-session 50 单元、12 三运行时协商、5 SDK、2 doctest 通过；session 和 Windows wheel 严格 Clippy 通过；Android native
  31 单元通过；assembleDebug/lintDebug 通过，最终 APK 已安装、NativeSmokeInstrumentation PASS。Lint 的 AndroidX Activity 公共
  dispatchKeyEvent 覆盖点使用定点 RestrictedApi 注解，保留键盘转发。
- 新协议实机各 10 秒 passed=true：HEVC 471 次 render_callback_arrival，采集→回调均值 62.22 ms、最大 188.43 ms、2 过期帧，时钟误差估计
  3.008 ms；PyroWave 303 次 GPU submission，均值 110.80 ms、最大 283.12 ms、2 过期帧，误差估计 3.319
  ms。终点不同不可直接横比，也未比第一阶段短测更快；不能宣称补齐窗口机制后性能已优化。日志
  cdg-window-{host.err,hevc-tablet,pyro-tablet}.log。日志确认 HyStart 退出与 ACK/在途窗口推进，PyroWave
  后段有丢失/退让，需要后续带宽阶跃、乱序、反向拥塞与公平性实验和启动调参。
- 原 wheel.toml 未改，临时凭据和 24810 测试主机已清理，原主机恢复；本轮进程 PID 31620 仅为快照。平板回到
  MainActivity。下方第一阶段“虚拟窗口/无 HyStart/25 ms 探测”及性能记录仅为历史，以上当前实现优先。

## 2026-12-13：CDG 第一阶段历史记录

- rat-session 新增独立实现的 CDG UDP 适配（congestion.rs）：八轮 min/max RTT 梯度、概率退让、加性虚拟窗口增长、shadow
  window、无效退让检测和反馈无媒体进展降速。SDK 显式 enable_cdg；wheel 默认启用并联动编码预算，用户码率仍为上限。UDP 虚拟窗口用于
  pacing，尚无 TCP ACK clock/HyStart/恢复，不宣称完全等价 TCP CDG。首轮 Wi-Fi 单样本轮次退让过度，已改至少 100 ms 多样本轮次、1
  ms 平均梯度噪声门槛及 200 ms 最小退让间隔；这些是 UDP 适配参数，需要受控实验。
- 新增认证 TimingProbe/TimingReply 四时间戳交换，扣除对端处理等待获得 RTT，短期最低 RTT 估算 peer clock
  offset。最多八个请求，无采样重传；CDG 端最多 25 ms 一次，普通端 250 ms，累计反馈仍 100 ms。典型一 CDG 端/一普通端最多约 88
  个采样数据报/s，每包 UDP payload 小于 100 字节；TimingStats 统计实际包/字节。所有发送计入 pacing 债务，但可靠控制和采样不等待媒体
  pacing，大量 USB 可靠流量不保证受该媒体预算限制。
- VideoEncoder 新增可选 set_bitrate，组合编码器转发；PyroWave 调整逐帧字节预算，FFmpeg QSV/NVENC 更新 context 码率。wheel
  最多每 250 ms 且变化至少 5% 重配置；按实际编码字节限制下一次编码，只保留最新未编码采集帧，已编码包仍按依赖顺序背压。Intel
  HEVC、NVIDIA HEVC/AV1 实际 8→1 Mbps 动态测试通过，稳定 30 帧编码字节分别
  1099585→87949、857898→117291、950260→117571；未重建编码器。Intel AV1 不支持编码的既有边界不变。
- wheel 视频时间戳改用 transport clock，采样点为 capture 调用前，含采集调用耗时，不代表桌面像素生成时刻。JNI
  复用视频回调传采集帧龄/误差，无逐帧网络反馈。Android 最多 128 项帧关联、每秒聚合更新；界面区分渲染回调/Canvas post/GPU
  submission，时钟误差为半 RTT 加 200 ppm 漂移 allowance 的估算，路径不对称与时钟漂移尚未硬件校准，不是确定精度承诺。
- 第一轮 HEVC 15 秒虽 passed=true，但仅 207 次回调、7 过期帧、均值 92.35 ms，CDG 过度降速，保留 cdg-test-* 作为失败性能记录。抗抖动修正后独立
  15 秒 passed=true、632 回调、0 过期帧，capture→render_callback_arrival 均值 57.29 ms、最大 205.19 ms，时钟误差估计最大
  4.588 ms；厂商全部返回无效渲染时间，使用回调抵达，不称真实屏幕延迟。日志 cdg-repeat-*。最终加入编码重配置限频后分别 10
  秒：HEVC passed=true、455 回调、0 过期，采集→回调均值 53.26 ms；PyroWave passed=true、428 次 GPU 提交、0 过期，采集→GPU 提交均值
  88.53 ms。HEVC 启动期时钟误差估计最大 56.652 ms，PyroWave 最大 3.336 ms；不能将前者均值当成高精度物理显示延迟或直接比较两种终点。日志
  cdg-final-{host.err,hevc-tablet,pyro_wave-tablet}.log。
- 已验证：最终 rat-session 44 单元；之前接入阶段三运行时 12 协商、5 SDK、2 doctest；wheel 14 单元+4 CLI；backend Pyro CPU 3
  项；session/native、wheel、backend(ffmpeg,emberwave,windows-gpu,tracing) 严格 Clippy --no-deps；Android
  assembleDebug/lintDebug 通过并安装 HA21F8AS，NativeSmokeInstrumentation PASS。未测复杂网络、与 TCP 竞争公平性、时钟长期漂移或长期稳定帧率。
- 协议开发期版本仍 1，两端同步更新。临时随机凭据与 24810 主机已清理，原 wheel.toml 未改；最终 Release 原主机 PID 45508，日志
  android/build/cdg-deployed-wheel.err.log，平板已回 MainActivity；该 PID/IP 为当次快照。采样/协议细节见
  docs/PROTOCOL.zh-CN.md 的 CDG 与时钟采样。

## 状态阅读顺序

先看文首最新摘要及 本文“项目结构与职责”，再看各模块约束；下方“当前进度与待续”和“待验证与待实现”保留为对应日期的历史快照。历史中的“本轮”“整理时”、进程号、IP
和运行状态仅代表当时快照；不得据此覆盖当前代码或把待验证写成未实现。每次交接直接更新当前摘要，历史记录保留时间与适用范围。

| 功能       | 当前实现                                                                         | 验证边界                                                                                                                         |
|------------|----------------------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------------------------------|
| 视频串流   | HEVC/AV1/PyroWave 已接入                                                         | 平板 AV1/HEVC 实际解码与渲染已验证；PyroWave Android GPU 直绘短时提交约 42–47 次/s（300 Mbps），屏幕延迟及长期稳定 60 fps 未验证 |
| 解析式输入 | Android 采集、Windows 注入及 Linux uinput 已实现                                 | Windows synthetic device 创建/释放已测；真实键盘落点、多指及 Linux 桌面兼容仍待验证                                              |
| 虚拟 USB   | hamster-device USB/IP 桥接已接入 wheel；Windows usbip-win2，Linux vhci-hcd sysfs | 单元与 TCP 回环已测；真实虚拟驱动连接、手柄按键/震动及持续传输仍待验证                                                           |
| 系统音频   | Windows WASAPI loopback、Linux 原生 PipeWire，编码发送已接入                     | Windows 真实采集/Opus/释放已测，另有静音时非零测试音验证；Linux 采集和平板连续播放仍待验证                                       |
| 麦克风     | Android AudioRecord 上行与 Opus/PCM 已接入                                       | 独立 rat 主机已解码三帧真实上行 Opus；wheel 麦克风播放尚未实现                                                                   |
| 隐私       | Windows 黑屏覆盖与端点静音已实现                                                 | 覆盖下采集、静音时 loopback 信号及 mute 恢复已测；Linux 隐私与强杀恢复 watchdog 尚未实现                                         |
| 传输反馈   | CDG UDP pacing、RTT/时钟采样、编码预算及 Android 采集延迟估算已接入              | 单元/协商与 HEVC 短测通过；复杂网络、公平性、真实屏幕显示延迟未验证                                                              |

## 2026-12-13：Linux USB/IP 直接 sysfs 接入

- hamster-device Linux 路径移除 usbip CLI 检测/子进程，直接用 vhci_hcd.0 的 status/status.N、attach、detach；Windows
  usbip-win2 路径保留。无需安装 Linux usbip 命令，仍需预加载 vhci-hcd 及授予 sysfs 读写权限。
- 本地 IMPORT 按非阻塞状态机推进，10 秒截止；loopback connect 最长 100 ms。按 USB 2/3 hub 和空闲状态选全局端口，EBUSY
  重试其他候选；保存端口及内核设备/socket 标识，清理时核对后尝试 detach 并关闭 socket。
- 按用户要求只做静态检查：hamster-device Windows 与 x86_64-unknown-linux-gnu all-targets 严格 Clippy --no-deps
  通过；未运行测试、未访问真实 Linux sysfs、未验证实际内核版本/多控制器/端口竞争/断连恢复。未改变 rat 协议。

## 2026-12-13：Android 扩展按键弹窗

- 串流侧栏新增“扩展按键”，弹窗按常用、导航、倒 T 形方向键、F1–F12、系统键分组，内容可滚动。无键盘权限时禁用。
- 组合键开关默认关闭，所有按键（含
  Ctrl/Alt/Shift/Win）点击即独立发送。开启后全部按键进入录入/取消选择模式，点发送才按修饰键优先顺序按下并逆序释放；发送或切换模式清空选择，可手动清空。关闭弹窗不会留下保持状态。复用既有
  Key 事件和 IME 发送队列，无协议修改。
- assembleDebug/lintDebug 通过（本次禁用 Kotlin 增量编译）；未验证真实主机按键落点和厂商布局。

## 2026-12-13：采集与硬件编码绑定同一显卡

- Windows 在 daemon 启动时识别活动桌面所属显卡，以 LUID 固定至进程退出；DXGI 重建只使用该卡。桌面跨显卡时使用 CPU
  编码；固定后的桌面移至其他显卡或变成跨卡桌面会终止采集，需重启重新选择。GDI 回退仍检查设备归属，不会因此静默跨卡。
- rat-backend 新增可选 windows-gpu feature 与 WindowsGpu。FfmpegVideo::hardware_gpu 将硬件编码绑定至该卡的显式 D3D11
  设备，QSV 从该设备派生；PyroWaveBuilder::hardware_gpu 按相同 LUID 选择 DX12 adapter。Auto 只允许该 GPU 或
  CPU，HardwareOnly 不尝试其他 GPU，Software 不要求显卡绑定；软件编码仍取决于 FFmpeg 是否编入相应实现。SDK
  未指定设备时保持原有自动选择，FFmpeg 解码选择不受编码绑定选项影响。
- 用户要求 Intel/NVIDIA 的 HEVC/AV1 均编入。tools/vcpkg-ports 固定 FFmpeg 8.0.1 与 oneVPL 2.17.0 overlay，使 Windows QSV
  不再使用无法编入 AV1 的旧 libmfx；保留 NVENC。FFmpeg 的 Release/Debug 已完整构建并安装成功；不将 encoder 名称存在等同硬件支持。
- 已通过 Windows 主机 all-targets check、14 单元与 4 CLI，以及 wheel / rat-backend(ffmpeg,emberwave,windows-gpu,tracing)
  all-targets 严格 Clippy --no-deps。真实 Intel UHD 的 hevc_qsv 逐帧即时出包、12 帧软件解码色值/时间戳及同 LUID PyroWave
  DX12 编帧通过；QSV 的 90 kHz 时钟允许不超过 6 微秒取整误差。另一项测试先证明 NVENC 可用，再确认 Intel 绑定拒绝该 NVIDIA
  后端。
- 四编码器枚举通过；显式绑定 RTX 5060 的 HEVC/AV1 编解码通过。AV1 回环指定 NVDEC：该 FFmpeg 构建的默认 native AV1 解码先选
  DXVA2，在本机失败，不能据此宣称 SDK 默认 AV1 解码回环已通过；不影响 Android MediaCodec。当前安装没有 HEVC/AV1 软件编码库，也未开启
  AMF；AMD 绑定分支尚未实测，未知品牌受当前 FFmpeg 后端候选/厂商筛选限制。PyroWave 按 LUID 匹配 DX12 wgpu
  adapter，不限制厂商品牌，仍需设备/驱动满足要求。
- 平板 HA21F8AS 的独立随机凭据/24810 短测：1080p60 请求下 HEVC 20 Mbps 与 PyroWave 300 Mbps 均 passed=
  true、expired_frames=0；日志确认 HEVC 使用 Intel hevc_qsv、DXGI 采集，PyroWave 使用同 LUID Intel 设备。各 8 秒测试包含启动，且后台仍在编译
  FFmpeg，不作为性能改善或稳定帧率证据。Intel AV1 的真实请求被拒绝，QSV runtime 返回 Current codec type is
  unsupported；NVENC 候选因不同 GPU 被拒绝，未静默跨卡。该核显目前可用 HEVC/PyroWave，不能因 NVIDIA 支持 AV1 而绕过同卡约束。
- 本轮日志为
  android/build/same-gpu-{intel-hardware,nvidia-hardware,no-cross-fallback,four-encoders,wheel-test,wheel-clippy,backend-clippy,onevpl-final}.log，以及
  same-gpu-live-{hevc,pyro_wave,av1}-{host.err,tablet}.log。临时测试进程和凭据配置已清理，平板回到 MainActivity；原
  wheel.toml 未改，24800 已恢复新 Release 主机，日志 same-gpu-wheel.err.log。硬件与地址均为当次快照。
- 最终安装目录复核：backend 组合 feature 的 6 单元与四编码器枚举通过；运行目录的
  avcodec/avformat/avutil/swscale/swresample/libvpl DLL 已与安装目录逐个 SHA-256 核对一致。最终 DLL 的 PyroWave 10 秒
  passed=true、expired_frames=0。HEVC 首轮 10 秒显示 458 帧后 returned passed=false，failure 为空，未取得可定位异常栈；独立
  15 秒复核 passed=true、rendered=567、expired_frames=0，不能删除前轮失败或声称长期稳定。日志
  same-gpu-final-live-{hevc,pyro_wave}-*、same-gpu-final-hevc-repeat-*。本次不据这些短测宣称延迟改善或跑满 60 fps；默认
  native AV1 解码设备问题、偶发空错误及长期稳定性保留待查。
- 本次先落实设备选择约束，尚未实现主机采集纹理直接送编码器。GPU 读回、CPU RGB 转换和编码上传仍存在，不能宣称免 CPU
  中转；之前跨显卡性能数据属于旧路径，不自动代表新路径。

## 2026-12-13：PyroWave Android GPU 直绘与 UDP 缓冲

- Android 新增 native/src/pyro_surface.rs，在与 Android Surface 兼容的 Vulkan adapter 上构造 SDK EmberWave
  解码器，record_to_texture 后同队列提交缩放绘制与 present；不再读回整帧像素、构造 JNI IntArray 或经 Bitmap/Canvas 显示。处理
  SDR sRGB 附件的重复 gamma、纹理方向、原生窗口引用顺序、尺寸变化与 outdated/suboptimal；优先 Mailbox，否则
  FIFO，请求一帧显示队列。超时/遮挡跳过独立帧，真实运行故障报错结束。Auto 仅初始化失败时回退 CPU/Bitmap，HardwareOnly
  不回退，Software 不建 GPU；概览探测仍是独立解码器初始化，不证明 Surface 路径可用。
- native/src/media_socket.rs 为应用媒体 socket 请求 4 MiB SO_RCVBUF；系统可限制实际值，失败不阻止连接。当前平板
  rmem_default=229376、rmem_max=8388608，早期高码率测试有大量不完整帧，系统有 RcvbufErrors 累计记录。容量增加不增加主动播放等待，原有
  150 ms 重组期限及协议保持不变；主机采集 CPU 读回/编码上传仍存在，尚非全链路零拷贝。
- 最终 APK 的短时对照使用 1080p60 实时桌面，独立随机凭据/24810 端口，每轮 15 秒：300 Mbps 直绘提交显示 633 / 710 帧（42.20 /
  47.33 次/s），本地排队 0.396 / 0.414 ms；同样扩大 UDP 缓冲后的旧 GPU 读回/Bitmap 路径 219 帧（14.60 次/s），排队 11.228
  ms。150 Mbps 直绘 806 帧（53.73 次/s），排队 0.450 ms。四轮 passed=true，过期帧依次 0/0/0/1，系统 UDP RcvbufErrors 与
  InErrors 增量均 0。实际桌面动态内容非逐帧相同录制源，不能将短时结果当稳定帧率、画质对照或承诺。
- 直绘收包→GPU 提交约 6.55 / 6.49 ms（300 Mbps）、5.28 ms（150 Mbps）；旧路径收包→CPU 解码输出约 54.00 ms。GPU 提交不是 GPU
  完成/显示回调，二者不可直接作为解码延迟提升倍数，更不能与 HEVC/AV1 的解码输出时间直接排名。debug performanceReport 的
  rendered 在 PyroWave 中是显示提交计数，output_measurement=gpu_submission 明确观测边界，屏幕/端到端延迟仍未测。
- 300 Mbps 主机稳定统计窗口编码约 9–10 ms，发送约 18–21 ms；150 Mbps 发送约 16.8 ms。当前仍有分片、加密、socket/定时器和共享音视频发送占用，未跑满
  60 fps；本轮未移除 pacing、自动调码率或改变用户保存预设，推荐值仍为 300 Mbps。150 Mbps 只作为本轮实验值，降低码率可能影响画质。
-
日志：android/build/pyro-final-{1-surface-300000,2-legacy-300000,3-surface-150000,4-surface-300000}-{host.err,tablet,snmp-before,snmp-after}.log，汇总
pyro-final-summary.json。较早 pyro-surface-* 为无扩容的排查日志，含并行构建负载与采集抖动，不作为严格优化幅度依据；实际画面截图确认了
GPU Surface 输出。
- 验证：native 31 单元（含 512 个 1000 字节数据报先排队后读取的突发保全回归）通过；本机与 aarch64-linux-android 的 native
  all-targets 严格 Clippy --no-deps 通过；最终 assembleDebug/lintDebug 与 NativeSmokeInstrumentation 通过，APK 已安装
  HA21F8AS。Android 目标检查使用 --release；一次 debug-profile Clippy 被 opusic-sys 的未版本化 NDK target 配置阻止，改用与
  APK 一致的 release 配置后通过。未验证全体 Android GPU、HDR、长期稳定性或物理屏幕延迟。

- 收尾复核：最终 APK 在 150 Mbps 下完成同一 Surface 解绑/重绑导致的 native renderer 销毁/重建，20 秒 submitted=
  1067、passed=true、surface_rebind=true，重建后新增至少 30 次提交，expired_frames=0，日志
  android/build/pyro-rebind-{host.err,tablet}.log。该检查不等于真实 SurfaceDestroyed/Activity 重建的全部厂商生命周期覆盖。临时
  24810 主机及随机凭据配置均已清理，原 24800 主机保留，平板回到 MainActivity。

## 2026-12-13：AV1 / HEVC 同码率对比（最新短时实测）

- AV1 推荐码率已按用户要求改为 20000 kbps，与 HEVC 一致；debug 性能 harness 复用推荐值，冒烟断言同步更新。assembleDebug/lintDebug
  与平板 NativeSmokeInstrumentation 通过，新 APK 已安装。已有实例保存的码率不自动迁移，编辑页重新选择 AV1 才填新推荐值。
- 同一桌面、平板、1080p60、20 Mbps，按 AV1→HEVC→HEVC→AV1 顺序各测 20 秒，使用随机测试凭据及 24810 端口，未改用户实例。四轮实际解码/渲染
  passed=true、expired_frames=0；平板分别使用 c2.mtk.av1.decoder 与 c2.mtk.hevc.decoder。这是实时桌面短时对比，未使用逐帧相同的录制源或比较画质。
- 整段渲染回调平均：AV1 41.85 / 47.55 fps，HEVC 53.15 / 54.55 fps，包含启动及运行抖动。剔除首个主机统计窗口后，AV1 编码均值
  12.28 / 11.27 ms、发送 16.38 / 16.50 ms；HEVC 编码 12.11 / 11.88 ms、发送 11.31 / 11.16 ms。按后续发送窗口时间戳统计主机吞吐：AV1
  41.55 / 48.66 fps，HEVC 57.34 / 57.81 fps。第一轮 AV1 有最长 456 ms 采集尖峰；第二轮采集最大 26.64 ms，仍未跑满 60 fps。
- 平板接收→解码输出均值：AV1 22.80 / 22.21 ms，HEVC 21.09 / 20.87 ms；本地排队均约 3
  ms。该流水线延迟不等同单帧解码处理时间；渲染回调时间戳仍无效，不能换算端到端/屏幕延迟。提高 AV1 至 20 Mbps
  未消除发送占用和排队，编码本身未显示明显更慢；后续应单独实验 pacing 余量及音视频调度，不能据此直接宣称根因完全查清。
- 原始日志 android/build/comparison-20mbps-{1-av1,2-hevc,3-hevc,4-av1}-{host.err,tablet}.log，汇总
  comparison-20mbps-summary.json。临时主机已停止、测试凭据配置已删除，原 24800 主机保留，平板回到
  MainActivity。本轮未改传输实现，也未测长期稳定性或高动态画质。

## 2026-12-13：DXGI 与第二轮延迟优化（当前，实机）

- Windows 优先使用 DXGI Desktop Duplication，D3D11 双线性缩放后只读回协商尺寸，再转换 RGB24；专用线程释放全部 COM/GDI
  资源。静态桌面复用最新纹理，逐帧验证实际纹理格式和几何；输出模式描述不能代替实际资源描述。本机同一复制会话出现 FP16/BGRA
  切换，现缓存两种源纹理和着色器，避免黑帧或每帧重编译。单个未旋转输出覆盖整个虚拟桌面才启用，多屏拼接/旋转/不支持时回退
  GDI；访问丢失后立即回退，间隔两秒重试。光标在 GPU 缩放后的 DIB 按位置、热点和尺寸绘制。
- FP16 按目标显示器的 SDR 白亮度归一化，再转 sRGB；超过 SDR 白和色域的值裁剪，未实现 HDR 串流。SDR 白亮度取会话资源创建时快照。GPU
  缩放仍有 CPU 读回、RGB24→NV12 和编码器上传，未实现 NVENC 纹理直送/零拷贝；本机桌面在 Intel 显卡、NVENC 在 NVIDIA
  显卡，后续需处理跨适配器资源。
- 采集与编码并行，容量一的原始帧队列只保留最新未编码帧，编码后继续背压并保持依赖顺序。NVENC 使用 CBR、关闭 lookahead、单帧
  VBV 并限制最大码率，避免 VBR 关键帧突发堵住后续媒体；复杂场景可能牺牲瞬时画质。rat-session 固定 pacing 的尾片改为按实际编码字节计时，修正小
  Opus 包也等待整片 CHUNK 的额外占用；未改协商码率、自动拥塞策略、协议或 JNI，也未将传输反馈接 UI。
- 有效实测：同一 2560×1600 桌面→1920×1080/60 fps 配置，AV1 15 Mbps 的稳定采集窗口约 10–17 ms，HEVC 20 Mbps 约 8–9 ms；前一轮
  GDI 为 56–62 ms。AV1 20 秒 submitted=908/rendered=892（约 45 帧/s），队列均值 3.29 ms、收包→解码输出 23.46 ms、最大 105.23
  ms；HEVC 15 秒 submitted=866/rendered=825（约 55 帧/s），队列 3.01 ms、收包→解码输出 21.04 ms、最大 40.49 ms。两轮
  expired_frames=0，但不等于无丢包或长期稳定；启动/格式资源创建存在尖峰。渲染回调时钟仍不可靠，端到端/实际屏幕延迟未测。
- 有效平板结果为 android/build/performance-dxgi-final-tablet.log、performance-dxgi-final-hevc-tablet.log，主机为
  performance-dxgi-final-host.err.log。早期 performance-dxgi-gpu/overlap
  日志对应模式格式误判产生的黑帧，只验证回调，性能数据作废；performance-dxgi-valid/vbv
  是后续修正阶段对照，仍有发送积压/过期帧，不能当最终结果。使用独立随机凭据、24810 端口和已安装的 debug 性能
  harness，未改用户实例/密钥/映射/预设；本轮未修改 Android/JNI 源码。

- 本轮验证：wheel 14 单元 + 4 CLI；5 项真实桌面检查分别显式通过，涵盖 DPI/尺寸切换、线程退出、强制 DXGI/资源重建、BGRA→FP16→BGRA
  合成色块的通道/方向/gamma、真实白色色块与黑屏排除/端点 mute 恢复。FFmpeg auto_hevc_av1_sequence、NVENC
  高熵画面与强制关键帧突发检查通过；rat-session 34 单元、12 项三运行时协商、5 SDK、2 doctest 通过。wheel Windows、rat-backend
  (ffmpeg,tracing)、rat-session(三运行时测试 features,tracing) 的 all-targets 严格 Clippy --no-deps 通过；release
  构建通过。本轮未重跑 Android 构建，沿用已安装 harness；Linux 桌面、真实多屏/旋转/访问丢失和长期稳定性未验证。
- 收尾：临时 24810 主机已停止，随机测试凭据已删除；最终 release 主机用原 wheel.toml 恢复监听，日志
  android/build/wheel-dxgi.err.log。平板回到 MainActivity。电脑 WLAN 192.168.2.110、ADB 192.168.2.57:37907 为本轮快照，后续使用前重新查询。

## 2026-12-13：延迟定位与首轮优化（实机）

以下为首轮快照；当前实现和实测以文首第二轮为准。

- 本轮 ADB 为 192.168.2.57:37907，ro.serialno=HA21F8AS；电脑 WLAN 为 192.168.2.110。最终 APK 已安装；正常 release 主机使用原
  wheel.toml 启动，日志 android/build/wheel-performance.err.log，临时测试凭据已删除。地址和进程状态仅为本轮快照，后续使用前重新查询。测试使用独立随机凭据和
  24810 端口，不改用户实例、密钥、映射或串流预设。
- 主要瓶颈已测得在 Windows GDI 采集。相同 1920×1080/60 fps 配置下，release 原路径采集均值约 82–92 ms/帧，首个窗口约 115
  ms；NVENC 编码约 9–12 ms，媒体发送队列未积压。原 debug 运行方式也较慢，但改用 release 本身未消除采集瓶颈。
- Windows 改为专用采集线程，复用 top-down DIB、DC、RGB 帧和 swscale 上下文；GdiFlush 后直接转换 DIB 内存，删除逐帧 GetDIBits
  和中间 BGRA 拷贝。桌面几何或输出尺寸变化时重建对应资源；资源在所属线程释放，逐帧恢复 DPI。优化后采集约 56–62 ms/帧；仍有
  GDI 读回约 33–40 ms、缩放约 17–20 ms，当前生产速率约 14–15 帧/s，尚未达到配置的 60 fps。后续优先评估 DXGI/WGC 和 GPU
  颜色转换，不能宣称零拷贝或已解决全部延迟。
- Android 媒体线程使用 display 优先级，收包合并唤醒并保留输出轮询；每轮按顺序提交可用输入，只将最新的已解码帧送显示。在
  API/codec 明确支持时请求低延迟模式；压缩视频队列由 8 缩为 3，溢出后等关键帧恢复，保留溢出时收到的关键帧。wheel 媒体队列由
  8 批缩为 2 批，通过背压限制积压，不丢弃依赖中的编码帧。
- 调试版 HamsterPerf 记录本地排队及收包到解码输出耗时；队列等待从约 7 ms 降到 2–3 ms，AV1/HEVC 收包到解码输出约 23 ms。本机
  c2.mtk 解码器的渲染回调将 PTS 当作系统时间返回，因此渲染耗时标为 null，不把它当屏幕显示或端到端延迟。主机 debug 日志每 2
  秒报告采集/编码耗时，trace 可细分 Windows 采集阶段；没有扩展协议或把传输反馈接入 UI/JNI。
- 独立 debug MediaPerformanceInstrumentation 使用真实 SurfaceView、临时凭据并关闭输入/USB/麦克风/隐私请求；AV1 20 秒及后续
  10 秒、HEVC 15 秒实际解码/渲染 passed=true。AV1 一轮 20 秒有 2 个过期媒体帧，后续 10 秒与 HEVC 15 秒均为 0；不据此宣称无丢包、稳定
  60 fps 或长期验证完成。日志 android/build/performance-*-tablet.log 和 performance-*-host.err.log 均为忽略的构建产物。
- 验证：wheel 14 单元 + 4 CLI 通过；2 项真实桌面 ignored 测试显式通过，覆盖 DPI 恢复、输出尺寸切换时复用 DIB、采集线程退出；Windows
  all-targets 严格 Clippy --no-deps 通过。assembleDebug/lintDebug、平板原有 NativeSmokeInstrumentation passed=
  true，含媒体准备、解码策略、AudioRecord、存储与 Keystore。未改 JNI/协议，不重跑无关 Rust 套件；未验证本轮 Linux
  运行、真实输入落点或长期音视频。
- target/release 原有四个旧 FFmpeg DLL 导致新主机报告 encoder not built into FFmpeg；已备份至
  android/build/performance-old-ffmpeg，再同步当前 MSVC 开发库匹配的 DLL。不要将该问题误判为 AV1 尚未恢复。性能测试与正常使用优先
  release；动态链接命令为 cargo run -p hamster-wheel --release --no-default-features --features windows，保持开发库与运行时一致。

## 2026-12-13：密钥提示与连接恢复（实机）

- 未知 token_id 原先被静默丢弃，现由两种 Listener 返回 53 字节 `RSJ1`，精确回显 mode/client_nonce/token_id；控制端返回
  `Error::CredentialRejected`，Android 一次 Toast 提示“共享密钥不正确，请检查实例密钥”。网络超时不误报密钥错误。响应未认证，不创建会话、不放大报文；同一显式
  token_id 配不同 PSK 仍需等待认证超时。布局见 docs/PROTOCOL.zh-CN.md。
- 正确密钥后约两秒断开的根因是输入采集：异步指针捕获未就绪被当成致命错误；MOUSE/MOUSE_RELATIVE
  切换又被当成拔插，形成释放/重建循环。InputBridge 归一化鼠标来源并保留未变化的逻辑设备；native
  逐设备重试焦点/指针捕获，真实队列/平台故障仍结束并释放输入。采集切换清理触点，忽略没有对应 Down 的 Move/Up/Cancel。
- 本轮 native 30 项、session 33 项通过；密钥拒绝的三运行时协商 12 项通过；native 本机及 Android 目标严格
  Clippy、assembleDebug/lintDebug 通过。平板 instrumentation passed=true，含错误密钥即时中文返回、Ready 媒体准备及
  AudioRecord 检查。最后 APK 已安装。
- 已看见真实主机 AV1 1080p60 画面，持续收包；多次工具栏输入暂停/恢复及两次主动断开重连成功，GameSir 鼠标接口和 tn_touchpad
  从 pending 恢复到 pointer capture ready。未据此宣称多指、真实键盘落点或长期性能全部验证。
- 测试期间两端更换网段：最新 ADB `172.17.249.99:41477`，电脑 WLAN `172.17.249.16`。仅将 Tuxium-Laptop 实例地址更新为
  `172.17.249.16:24800`，保留用户密钥和预设。该轮主机日志为 `android/build/wheel-input-retry.err.log`。前次文档整理快照中未发现
  hamster-wheel、cargo、vcpkg 或 adb 进程；该轮 AV1 已恢复、HEVC 未重测。后续性能实测与当前启动记录见文首，状态和 IP 使用前重新查询。

## 2026-12-13：连接闪退修复

- 上次 APK 的 InputBridge dex 缺少新增 backMappingEnabled setter，NativeSession.capture 触发 NoSuchMethodError。清理 app
  构建产物后重新 assembleDebug/lintDebug 通过；新增 instrumentation 实际读写该开关以覆盖运行时链接。后续变更外部 Kotlin
  来源时注意旧 class/dex 缓存，不能仅以编译成功代替 APK 验证。
- 新 APK 已覆盖安装，NativeSmokeInstrumentation 通过；使用现有 Tuxium-Laptop 实例真实连接，PyroWave GPU 显示提交超过 1400
  帧，无本次闪退。此次保留现有应用数据，未验证长期稳定性。

## 2026-12-13：物理返回分发修复

- MainActivity.dispatchKeyEvent 在系统返回处理前依次交给局部映射捕获和串流 InputBridge；保留物理完整键盘、采集焦点与 Back
  显式映射检查。平板检查时无障碍服务未启用，前台分发仍可处理正常交付给 Activity 的物理键。
- clean assembleDebug/lintDebug（禁用构建缓存）通过。PhysicalBackInstrumentation 在 HA21F8AS 使用 tn_keyboard 的真实设备 ID
  构造 Back 事件，配合 Activity 和 native 采集验证按下/抬起被消费、删除映射后放行、虚拟返回放行；不等于真实手按键的系统分发或主机落点验证。APK
  已覆盖安装。

## 2026-12-13：物理 Back 默认映射

- Back 保留独立来源，默认显式映射至 Escape，可在键盘映射页修改或删除；删除后执行本地返回，全部恢复默认会重新加入。未增加旧配置升级迁移逻辑。
- 最终 assembleDebug/lintDebug 和平板 NativeSmokeInstrumentation 通过，包含新默认值、Back 来源区分及删除后持久化检查。已按用户授权清除
  HA21F8AS 上的应用数据并安装 APK；真实物理键盘无障碍拦截仍待交互验证。

## 2026-12-13：wheel 内嵌 USBip 显式安装命令

- Windows windows-feature 构建通过 curl 获取 usbip-win2 最新正式 Release 的目标架构安装器，按官方资产大小及 SHA-256
  校验后嵌入。OUT_DIR/usbip-build.json 保存来源；Cargo 缓存复用，干净构建或改变 HAMSTER_USBIP_REFRESH 强制刷新。当前嵌入
  v.0.9.8.1 x64，摘要 38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a。
- 仅 --install-usb-driver 触发安装，与 config/check/generate-config 互斥，不读取配置；解包临时目录，ShellExecute runas
  请求管理员权限，等待退出并复查驱动/客户端。禁用自动重启，3010 提示重启 Windows。正常 daemon 启动若请求 USB 而依赖缺失，仅日志警告及保持无
  USB 能力，不自动安装或提权。
- wheel Windows 动态 FFmpeg 配置 14 单元及 4 CLI 通过，all-targets 严格 Clippy --no-deps 通过，debug 二进制 --help
  已核对。未执行管理员安装、重启或真实 USB 透传；release 运行实例未替换。许可证见
  crates/hamster-wheel/USBIP-LICENSE.txt，分发需携带构建对应版本许可证。

## 2026-12-13：项目许可与 Cargo 元数据

- 第一方版权 UrsusFeline；rat 三库、input/device、Android JNI 为 MIT OR Apache-2.0，wheel 整个包及 android/app 为
  LGPL-3.0-only。根 LICENSE.md 定义范围，全文直接置于各 crate 与 android/app 目录，不设集中 licenses 目录，第三方原署名保留。
- 7 个 manifest 补齐作者（保留已有邮箱）、真实仓库/主页、描述、README、关键词/分类；name=hamster 保留在
  workspace.metadata。Cargo metadata 与许可文件检查通过，未改变运行逻辑、不重跑构建。
- docs/LICENSING.zh-CN.md 记录 326 Cargo 依赖、Android 缓存及原生分发边界；tools/licenses/collect.ps1 可重建清单。25
  个遗漏原文的包从精确上游提交补取；ffmpeg-sys-next/mod_use/r-efi/synchrony 原始全文仍未取得，发布前补齐。最终 APK/原生/安装器完整
  SBOM 未完成，不宣称全部分发审计通过。

## 2026-12-13：依赖与 wheel 构建检查

- cargo update（含 verbose）锁定 0 项：直接 Rust 依赖已为最新稳定版；target-lexicon 0.13.5 被 cfg-expr 0.20.11 精确固定，不能单独升级至
  0.13.6。原生 FFmpeg 8.0.1 落后，未随 Cargo 更新。
- wheel 动态/默认静态 timings 构建均被 USBip GitHub latest 元数据 HTTP 403 阻断，未完成最终链接；默认 ffmpeg-sys-next
  build script 约 12.71 秒。verbose 另记录 RUSTC/LIBCLANG_PATH 变化及源码变更引起缓存失效。未改变构建时最新版安装器策略，细节见
  docs/DEPENDENCY_REVIEW.zh-CN.md。

## 2026-12-13：usbip-win2 归属与 feature

- 下载构建脚本、内嵌安装器、显式安装接口和 BSD 声明移至 hamster-device。构建下载使用 ureq 3.6 / native TLS / SOCKS
  代理支持，不再依赖 curl；保留官方 SHA-256/大小校验及构建时最新正式版本策略，元数据 30 秒、安装器 300 秒，连接/读写有超时。
- hamster-device 的 usbip-win2 默认关闭，控制 Windows 系统 USB/IP 后端和内嵌安装器；wheel 默认启用同名转发
  feature。--no-default-features --features windows 关闭 USB/IP，windows,usbip-win2 启用。Linux vhci-hcd 不受影响。wheel 保留
  --install-usb-driver 入口并委托 usbip::install_driver；启动不自动安装。
- 关闭 feature 的 device 17 单元通过（1 交互测试 ignored）及严格 Clippy 通过；wheel 动态 Windows 测试和 4 CLI 通过。真实
  ureq 下载仍受当前 GitHub HTTP 403 阻断，未完成开启 feature 的完整下载构建；使用此前校验过的安装器，在独立临时 manifest
  下检查实际 device 源码的开启 feature Windows 路径，严格 Clippy 通过。未执行驱动安装、UAC 或真实 USB 测试。

## 2026-12-13：USBip 安装成功误报修复

- 实机 setupapi.dev.log 21:24:49 安装成功，PnP USBip 控制器 OK，usbip2_ude 服务 Running；驱动位于 DriverStore，旧固定
  System32/drivers 文件检测误判为未安装。现通过 SCM 查询服务 Running 并检测客户端，实机只读探针成功返回可用。
- 显式安装增加持久化 TEMP/hamster-usbip-install-*.log 并输出路径；3010 按安装完成需重启处理，避免重启前检测误报。未再次执行安装/UAC。
- device 18 单元通过（1 交互 ignored），workspace all-targets 严格 Clippy 通过。本轮不验证真实 USB attach、按键或震动。

## 当前进度与待续（2026-12-13）

- Android 当前使用 Lenovo TB375FC 平板，ADB 序列号 `HA21F8AS`；不再默认使用旧手机 PJZ110。IP 会变化，测试前重新查询。
- Android Input 解析输入改为全部默认接收，不再按设备开关。外设页仅显示额外 USB
  设备并使用右侧授权/选择开关；设置新增无障碍物理键盘捕获，串流期间按显式键盘映射处理物理返回键（默认 Back →
  Escape，可修改或删除）；输入下的键盘映射子菜单按类别逐项编辑，支持源键/目标键捕获、选择及恢复默认，映射全局持久化。USB 已接入
  hamster-input Android 授权 FD/nusb 与 native 双工转发，麦克风使用 AudioRecord 上行；详见本文件“Android 开发交接”。
- Windows hamster-device 已实现 synthetic pointer 触屏（最多 16 点）与触控板解释；wheel 通过 DeviceBackend::capabilities
  声明实际能力。虚拟 USB 已通过 hamster-device 的 USB/IP 桥接接入 wheel，预装驱动/客户端检测成功才声明能力；触控板不是
  Precision Touchpad 驱动。
- Android 控制队列采用未确认控制预算和相邻纯移动合并；按键、按钮、触点生命周期及 ReleaseAll 保留顺序。Session/SessionIo::
  pending_controls 不改变协议或扩大队列。接口说明见 crates/rat-session/src/lib.rs 与 Android 子项目源码注释。
- HEVC 推荐 20 Mbps、AV1 20 Mbps、PyroWave 300 Mbps；点击编码填推荐，允许独立调整，不迁移已有配置。连接默认横屏全屏，返回展开/收起工具侧栏，明确断开才结束。
- 平板已验证 AV1 1080p60 画面和 PyroWave 收视频；真实输入落点、多指和持续高码率仍待验证。系统音频已接入 Windows WASAPI
  loopback / Linux 原生 PipeWire、Opus/PCM 编码与会话发送；Windows 有实机采集记录，Linux 采集和平板连续播放仍待验证。
- Ready/麦克风/USB 版本已通过 native 27 项、session 26 项、native/session 严格 Clippy 和 Android 构建/Lint，安装 HA21F8AS 后
  instrumentation passed=true。独立 rat 测试主机已验证 GameSir G7 SE 的真实 USB 描述符和接口声明/释放，以及麦克风 Opus
  上行；未验证实际手柄按键、震动或受控端虚拟 USB 驱动连接。原装键盘无障碍返回键仍待交互验证。
- 2026-12-13 rat 反馈在 Rust `Stats` 暴露成功发送的媒体分片/编码字节、接收的唯一媒体分片/编码字节、对端媒体缓冲积压，以及对端累计帧/字节/分片、已认证数据报数和最高接收序号。反馈带
  Transport 启动后的单调毫秒采样时间，按固定 100 ms
  周期发送，即使计数未变化也发送；至少有两个快照后可估算接收媒体速率。发送侧根据反馈最高序号回查本地发送时间，提供包含对端周期等待的反馈往返上界；依据相邻反馈序号跨度与已收数据报增量估算窗口缺失数。缺失估计受乱序和反馈窗口边界影响，不是最终丢包计数；接收速率是编码字节速率，不等同网络可用带宽。当前信息适合第一版受控实验和离线分析，尚未在丢包、乱序、突发及长反馈延迟条件下验证，不能据此宣称自动拥塞控制已具备安全性。此阶段只采集观测信息，不接
  UI/JNI 展示、不调节码率或 pacing。媒体积压涵盖未完成重组和已完成待消费媒体。反馈数据报线格式改变，开发期两端须同步更新。rat-session
  全测试（33 单元、12 协商、5 SDK、2 doctest）、针对 feature 的严格 Clippy、transport.rs rustfmt 检查及改动文件 diff 检查通过。

### 待验证与待实现

1. 实机验证：真实键鼠落点、多指生命周期/释放、持续高码率及长期重连稳定性；继续优化 GPU 读回、编码上传与发送积压。AV1/HEVC
   已有本轮短时真实解码/渲染结果，不等于持续 60 fps。
2. USB 已实现，待安装并验证真实 usbip-win2 或 vhci-hcd 驱动连接，再验证手柄按键、震动、持续传输与断连释放。仅支持首个配置、default
   alternate 和 control/bulk/interrupt；不支持等时传输。详见 crates/hamster-device/README.md。
3. 系统音频已实现，待验证平板连续播放、Linux PipeWire 实际采集与默认设备切换；Windows 采集/Opus/释放及隐私静音下的测试音已有验证。
4. 尚未实现：wheel 麦克风播放、Linux 黑屏/静音、隐私强杀恢复 watchdog、内置服务管理器集成、完整 IME 文本输入、PyroWave
   主机采集纹理直送。
5. CDG 与 RTT/时钟反馈、编码预算和 Android 采集延迟估算已接入；下一步验证丢包、乱序、带宽阶跃、反向拥塞、公平性及长期漂移。旧观测阶段“不调码率/pacing”限制已被用户本轮实现要求取代。

### FFmpeg 当前状态与复查入口

AV1 已恢复；本轮 AV1/HEVC 均通过平板真实解码与渲染测试，详见文首性能记录。不要再将旧的“vcpkg 正在编译、HEVC/AV1
均不可用”作为当前阻塞；短时播放不等于达到配置帧率或长期验证完成。

需要复查时，先核对匹配的 MSVC FFmpeg 开发库与运行时 DLL，再按下文“Windows FFmpeg 环境”执行 backend 的
auto_hevc_av1_sequence ignored 测试及 wheel 构建/实机验证。旧安装日志与排查背景保留在“FFmpeg 编码器缺失历史与当前状态”。

## 当前目录与职责

- `crates/rat-core`：默认 no_std/无 alloc 的基本类型和安全抽象；alloc 开启自有消息、编解码/宿主抽象，std 开启 UDP/Timer 契约。
- `crates/rat-session`：连接、握手、会话、传输、发现，只依赖 core 抽象。
- `crates/rat-backend`：编解码、安全和异步运行时具体实现，只依赖 core。
- `docs`：项目根目录的协议、API、IO 和后端说明文档。
- `crates/hamster-input`：包名 `hamster-input`。跨平台解析式输入采集和物理 USB 后端契约，直接依赖 rat-core/std；已有 Android
  JNI/Kotlin、Linux evdev、Windows Raw Input 和 nusb 物理 USB 实现；Android 已验证指定设备的 USB 描述符/接口操作，其他硬件范围见验证记录。
- `crates/hamster-device`：受控端解析式输入应用与 USB/IP 虚拟 USB 桥接，直接依赖 rat-core/std；实际平台注入位于此 crate。
- `crates/hamster-wheel`：包名及默认二进制名 `hamster-wheel`，库名 `hamster_wheel`。受控端守护进程、音视频采集、会话分发与输入工作线程，输入应用及虚拟
  USB 桥接委托 hamster-device。
- `android`：Android 控制端；`android/native` 为 JNI 和原生会话适配。已接入 hamster-input 的 Android 解析式输入采集与外设配置页；平板已验证
  AV1 画面和 PyroWave 收视频，实际输入落点、多指和持续性能尚未验证。

旧目录 `crates/rat-stream`、`crates/wheel` 已迁移；不要恢复旧路径。wheel 配置与产品名称仍可能使用 wheel，不应全局替换。

## 输入重设计边界

事件路径为键盘、鼠标、触控板、触屏；手柄和其他 USB 使用独立双工透传。Android 是平台示例：键盘使用 Android
API/按需无障碍，鼠标使用指针捕获，触控板/触屏使用 Android Input；USB 通过 Android 授权与接口独占。其他平台使用系统输入 API 和
nusb 等适合的物理 USB 后端。

平台采集、授权、设备归属与独占放在 hamster-input；公共协议类型与网络抽象位于 rat-core，会话/传输位于
rat-session，不得建立反向依赖。nusb 只能访问物理 USB，受控端虚拟 USB 接入需要独立后端。不得把接口定义或编译成功描述为硬件功能已完成。Linux
读取使用 async-io 就绪通知，同步目录扫描/打开使用 blocking::unblock；USB 按事件和最近截止时间等待。

## 协作与验证

- 保留已有未提交修改与重命名，不整仓 stage、reset 或清理。
- 源码注释、诊断使用英文，中文文档保持简洁。修改公共协议/API 时检查采集 crate、wheel 和 Android 下游。
- 正式发布前协议版本仍为 1；本次输入线格式不兼容旧构建，两端需要同步更新。
- 最新密钥/输入修复验证见文首（native 30 项、session 33 项、协商 12 项）；反馈、平台和历史阶段各有独立验证记录，测试数量不可跨阶段拼成同一轮结果。不据此宣称当前整仓严格
  Clippy 或全部硬件已验证。
- 文档修改无需重跑构建；代码修改按影响范围验证。历史交接中的测试结果不自动覆盖后续修改。

常用命令（工作区根目录）：

```sh
cargo test -p rat-core -p rat-session -p rat-backend -p hamster-input --no-default-features
cargo test -p rat-session --features test-pcm,test-async-net,test-tokio,test-compio --test negotiation
cargo test -p hamster-wheel -p hamster-android-native
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
```

FFmpeg 构建/运行环境见本文件“Windows FFmpeg 环境”；不能混用不同版本的开发库与运行时 DLL。

握手现为 HELLO/REPLY → 主控 Authenticate → 受控 Capabilities → 主控 Selection → 双方 Ready；不再发送 Selected。协议阶段及线上布局见
docs/PROTOCOL.zh-CN.md。版本仍为开发期 1，双方需要同步更新。

rat 新增 HostBuilder/PreparedHost.bind_callback 和持续驱动的 CallbackListener，同端口并发会话、同步完整事件回调、共享
socket 直发。旧单会话 bind/accept 仍保留，下游尚未迁移。API 说明见 crates/rat-session/src/lib.rs 的 Rust 文档注释。

## 历史实施与验证记录

以下为各阶段快照；当前状态和子目录最新记录优先，历史通过不自动覆盖后续改动。保留 SDK 分层、监听器和性能工作的交接依据。

## 2026-12-11：rat 分层完成

- rat-core 默认 no_std/无 alloc；alloc 增加自有消息与媒体/宿主抽象，std 增加 UDP/Timer 和 I/O 错误。Security/PacketCipher
  默认可用，seal 使用预留 TAG_LEN 后缀的切片。裸机 riscv32imac-unknown-none-elf 的默认/alloc 两种严格 Clippy 均通过。
- rat-session 只依赖 core 的抽象，包含 HostRuntime/SessionCodecs；HostBuilder 鉴权改为泛型 Security，PreparedHost<V,A,S>
  。rat-backend 仅依赖 core，包含具体编解码/加密/运行时；本地 socket 包装公开 .0 与 From。rat-stream 兼容 crate
  已删除；集成测试和示例位于 rat-session，文档位于根 docs。
- hamster-input、hamster-device 改为直接依赖 core/std。wheel/Android 直接依赖三个 crate；线上格式与握手不变。
- 验证：workspace all-targets check 通过；rat 三层 all-targets 严格 Clippy（pcm/async-net/tokio/compio/tracing）通过；rat
  16项会话/传输单元、3项后端单元、3项IO、4项输入、10项协商/并发、5项SDK及2项doctest通过。独立无默认feature的core/backend测试通过。
- 下游验证：hamster-input 4项、hamster-device 3项；Android native 10项；wheel 9项单元+4项CLI通过，1项交互桌面测试ignored。迁移后的PyroWave
  CPU 3项、FFmpeg基础1项通过；4项FFmpeg环境/硬件测试仍ignored，不宣称验证硬件。
- 协议/API文档仍集中于 docs；新源码边界见三个新 crate 的 README/AGENTS。历史验证不自动覆盖后续修改。

## 2026-12-11：删除兼容入口

rat-stream 及 crates/rat 已删除，wheel/Android 直接依赖 rat-core、rat-session、rat-backend。协议和其他接入文档统一位于根
docs；集成测试/loopback 示例位于 rat-session。test-* features 只配置开发依赖，不引入生产后端依赖。协议 KDF info
仍保留旧线上标识。文档链接检查、rat 三层严格 Clippy、基础/并发测试和 workspace all-targets check 通过。

## 多 Token 监听器

HostBuilder.tokens(Vec<Token<S>>) 在构造时固定凭据列表，每项 id:[u8;16]、安全后端和权限上限；空列表、重复 id、超过 1024
项拒绝。主控使用 Credential::new(id, security)。两种 Listener 均将 Token 权限与宿主策略和平台能力求交，拒绝越权
Selection；会话 token_id() 仅在认证完成后对应用公开。HELLO 53 字节、REPLY 85 字节，回显 id 并纳入 HKDF info；开发期 v1
两端须同步升级。保留单默认 authentication/security 调用。配置和 UI 仍由应用层决定。

本次多 Token 验证通过：rat 18 项会话/传输单元、4 项后端单元、3 项 IO、4 项输入、12 项协商/并发、5 项 SDK、2 项 doctest；rat 三层严格
Clippy；core 默认/alloc 裸机严格 Clippy；workspace all-targets check；Android native 10 项，wheel 9 项单元与 4 项 CLI。1
项交互桌面测试仍 ignored。

## 2026-12-11：受控端输入拆分与 uinput

- 用户明确要求：输入应用实现从 wheel 拆入 hamster-device，与 hamster-input 对称；Linux 输入直接使用 uinput，不使用
  ydotool。本轮只处理输入，不修改采集；Wayland 采集仍使用 grim。
- DeviceRuntime 校验输入/USB，传递源时间戳；ReleaseAll 和 finish 负责释放，finish 即使输入释放失败也尝试释放
  USB。时间戳目前不用于调度或设置内核事件时间，按接收顺序立即应用。
- Linux 使用 evdev 的 uinput
  VirtualDevice：键盘、相对鼠标、绝对指针、按源设备隔离的触屏/触控板；包含多点生命周期、压力、触控板按钮及已解释的移动/滚动。触点转换整帧预校验，写失败保留清理状态；断连/析构尝试释放。补充小键盘/功能键映射、重复按键和
  BTN_TOUCH 帧首顺序。
- Windows SendInput 实现归属 hamster-device；支持键鼠、小键盘、五个鼠标按钮和双轴滚轮，直接 apply 也处理
  ReleaseAll。此为历史快照；Windows 触屏与触控板解释及 wheel 能力注册已于 2026-12-12 接入，见当前状态。
- 该阶段 USB 虚拟接入仍返回 Unsupported，现已接入 USB/IP 桥接；uinput 是虚拟输入设备，不是任意 USB 双工透传。nusb 物理 USB
  不可替代受控端虚拟 USB 后端。
- 本轮验证：cargo test -p hamster-device 在 Windows 上 6 项通过；Windows 和 x86_64-unknown-linux-gnu 的 all-targets 严格
  Clippy 均通过；Linux all-targets check 通过。Linux 专属测试仅交叉编译，未执行；未验证真实
  uinput/SendInput、libinput/合成器接管或端到端串流；本轮未重跑工作区测试。
- Linux 运行账户需要 /dev/uinput 读写权限，设备创建后由 udev/libinput 异步识别。详见
  crates/hamster-device/README.md；下一步优先真机验证首次输入、触点/按键释放和合成器兼容性。

## 2026-12-11：Opus 后端与 PyroWave 可选策略

- rat-backend 新增可选 opus feature（包含 std），使用 opus 0.4 / opusic-sys 捆绑 libopus，提供
  OpusBackend、OpusEncoder、OpusDecoder；原生构建需要 CMake 和目标工具链。48 kHz 单/双声道，Audio 模式，目标码率分别 64/128
  kbit/s VBR；系统音频与麦克风各有独立状态。
- Opus 编码每次输入完整交错 S16LE 帧：2.5/5/10/20/40/60 ms，每次返回一个原始 Opus MediaPacket；不缓存半帧、不重采样。解码最多
  120 ms，不自动执行 PLC/FEC。可用 Backends(PcmS16Backend, OpusBackend) 组合；沿用现有 Opus 协议编号，不修改线上格式。接口约束见
  rat-backend 的 Rust 文档注释。
- 按用户最新要求，PyroWave 支持 PyroWaveAcceleration::{Auto, HardwareOnly, Software}，名称和优先级与 FFmpeg 一致。使用
  PyroWave::builder().acceleration(policy).build().await；new().await 默认 Auto。Auto 在设备或编解码器初始化失败时回退
  CPU；HardwareOnly 禁止回退；Software 不创建 GPU 设备。运行中错误直接返回，不自动切换。此前删除策略接口的记录已被本条取代。
- PyroWave.acceleration() 查询配置策略；工厂 is_hardware() 查询是否选中 GPU 设备，encoder/decoder.is_hardware()
  查询实际执行后端，Auto 下两者可能因编解码器初始化回退而不同。FFmpeg encoder/decoder 另有 implementation()
  ；硬件解码不能只凭实现名称判断。
- 本次已验证：Opus 5 项测试（全部编码帧长、单/双声道、双音频轨道、libopus 包/PCM 互通、120 ms 解码、非法输入恢复、PCM 组合）及
  backend 单元测试通过；PyroWave CPU feature 下 3 项集成测试通过，GPU feature 下自动回退策略单元及 2 项 CPU 集成测试通过，3
  项 GPU 硬件测试仍 ignored；backend 严格 Clippy（emberwave,opus,pcm）通过；core 默认/alloc 的 riscv32imac-unknown-none-elf
  check 和 Android native 10 项测试通过。
- 启用 Opus 的 workspace all-targets check 在接入阶段通过；随后策略变更阶段的工作区检查被 hamster-device/src/windows.rs 的
  XBUTTON1/XBUTTON2 未定义阻止，属于当时快照，本次记录未重跑构建，不推断后续修复状态。较早包含 Android 依赖的严格 Clippy 也曾被
  hamster-input 已有告警阻止；不宣称当前工作区完整严格检查通过。
- 后续 Android 的 Opus 接入、构建及真机初始化探测已有独立记录，详见 本文件“Android 开发交接”；本次 SDK
  测试不等于真实主机到手机的连续音视频、Opus 播放或 GPU 纹理路径已验证。

## rat 收发性能优化

媒体发送消除整帧序列化中间分配/拷贝，栈上头部与原 Bytes 直接进入分片加密缓冲；固定握手数组，能力编码借用列表。单会话用自有数组接收，超时不再分配替换堆缓冲，回调
Peer 不分配独立接收缓冲。发送缓存按需最多3个，常见媒体重组位图内联。Listener 容量计数替代重复统计，维护 O(N)
，扫描容器取消后保留；stats/ready/closed 共享状态合并。协议布局不变。重组数据分配/清零和运行时锁/定时器开销仍存在。

本次性能优化验证通过：rat-session 22 项单元、12 项三运行时协商/并发、5 项 SDK、2 项 doctest，含媒体逐字节线格式、三缓冲交叠复用及位图边界检查；rat
三层严格 Clippy 和 workspace all-targets check 通过。Android native 10 项、wheel 11 项单元和4项 CLI通过，交互桌面1项
ignored。未测量吞吐或延迟提升百分比。

## 2026-12-11：依赖更新

- 检查工作区全部 registry 直接依赖及 Android Maven 依赖，以稳定版为准。JNI 升至 0.22.4、windows-sys 升至 0.101.0、toml 升至
  1.2.3；Cargo.lock 更新可兼容的传递依赖，重复 cargo update 无新增更新。上游使用的旧 major 保留，不以 patch 强行替换。
- Android 使用 Gradle 9.9.4、AGP 9.5.3、Kotlin/Compose compiler 2.5.0、Compose BOM 2026.12.00、Activity 1.13.0、Lifecycle
  2.11.1、NDK 30.0.16248370。Kotlin KGP 在 buildscript 显式对齐，覆盖 AGP 默认版本；wrapper 已重新生成并设置官方分发包
  SHA-256 校验。
- JNI 迁移使用 EnvUnowned/Env、编译期 JNI 名称/签名、bool jboolean、Arc<Global<JObject>> 与闭包式线程附加。保留原有会话清理和异常返回逻辑；Windows
  HID IsRange 按新版 u8 字段处理。
- 已通过工作区 all-targets 测试、12 项跨运行时协商测试、core 默认/alloc 裸机 check、Android native 本机与 Android 目标严格
  Clippy（--no-deps）、Linux 输入模块 all-targets check。整仓严格 Clippy 仍有 hamster-input/nusb.rs 和 windows.rs
  既有告警；未验证硬件。Android 构建最终结果见 本文件“Android 开发交接”。

## 2026-12-12：Windows 触控与 wheel 能力

hamster-device Windows 新增 synthetic pointer 多点触屏（最多 16 点、压力、取消、完整帧与断连释放）。触控板已解释事件经
SendInput；原始触点转换为单指移动/多指滚动，不是 Precision Touchpad 虚拟驱动，不包含其系统三/四指手势。Linux 继续使用原始
uinput 接触。DeviceBackend::capabilities 作为 wheel 实际平台能力来源，与 Token 权限求交，替代固定键鼠注册。该阶段尚无虚拟
USB，现已接入 USB/IP 桥接，真实驱动连接待验证。
验证：device 10 单元通过（另 1 项真实 synthetic device 创建/释放已显式执行通过），wheel 11 单元 + 4 CLI；两包 Windows 严格
Clippy --no-deps、device Linux all-targets 严格 Clippy、workspace all-targets check 通过。Linux 未跑硬件。平板 HA21F8AS 启用
NVT 触屏后成功握手并接收 PyroWave 1080p60/300Mbps 配置视频；未验证实际落点、多指或长期性能。当时 wheel 已重启监听，日志
android/build/wheel-touch-final.log；随后为升级 FFmpeg 已停止，当前状态见文首。该轮 HEVC/AV1 编码器缺失；后续恢复与性能验证见文首。

# Android 开发交接

整理日期：2026-12-13（Asia/Shanghai）。适用于 android/ 子树；本节包含历史验证记录，当前摘要见文首。

## 产品与实现约束

- Kotlin / Compose Material 3，紧凑管理布局参考 LSPosed / KernelSU；不加首页标语。底栏为概览、实例、外设、设置。
- 基于 rat-core / rat-session / rat-backend 和 hamster-input；禁止在 Android 正常依赖树中引入 Tokio，使用 async-net /
  async-io / futures-lite。
- 固定 ChaCha20-Poly1305，不恢复明文。共享密钥为 32 字节十六进制 PSK，Android Keystore AES-GCM 加密保存；关闭备份，不写密钥到日志、截图或仓库。
- 连接使用 Credential 包装 Psk；当前应用与 wheel 约定 selector 为 SHA-256(key) 前 16 字节，不能恢复全零 selector。
- 开发版不迁移旧配置或增加兼容分支；SDK 接口变化时先读取当前实现和根 docs。
- 只使用实体设备，不启动模拟器。当前平板 Lenovo TB375FC，序列号 HA21F8AS；PJZ110 是历史测试设备，IP 需要重新查询。

## 当前界面与串流行为

- 全局操作错误使用一次性短 Toast，不在概览、实例、外设、键盘映射或实例编辑页保留错误卡片；ViewModel 发送错误事件，由 Activity
  在 STARTED 生命周期消费，已消费错误不因页面切换或 Activity 重建重复显示。

- 概览使用 Home 图标，展示统计、本机和解码器信息，不显示“未连接”引导卡片。后台创建并释放 PyroWave 720p 解码器查询实际
  GPU/CPU，HEVC/AV1 探测 MediaCodec 名称及软硬件类型；初始化成功不等于连续视频通过。PyroWave 与 HEVC 使用 Movie 图标，PCM 与
  Opus 使用 MusicNote。
- 实例页支持持久化、创建、编辑、删除与局域网发现，不显示“已保存的实例”小标题；无实例时只显示居中淡色 Computer
  图标，右下角保留创建按钮。外设页不显示“USB 外设”小标题和连接说明，无外设时使用同样的居中淡色 USB
  图标，保留刷新按钮。键盘映射页从捕获与恢复按钮开始，不显示顶部操作说明。设置首页的默认串流配置位于子菜单，只影响新实例。
- 设置首页保留两组全局解码优先级：PyroWave 和 HEVC/AV1（Android 使用 MediaCodec，未链接 FFmpeg）。Auto / HardwareOnly /
  Software 持久化并触发概览重新探测，会话快照策略；仅初始化时按策略回退，运行中错误不静默切换。
- 优先级菜单为卡片内 Column 条件显示，animateContentSize 使用 220 ms tween；页面、标题、右下角按钮及串流进出有过渡。Manifest
  启用预测性返回，子页与串流侧栏响应手势进度，取消时恢复。
- 分辨率支持 720p–8K 预设和 2–8192 偶数自定义尺寸，帧率 1–240，码率 64–500000 kbps。这是参数边界，不是硬件性能承诺。
- 点击编码填推荐码率：HEVC 20000、AV1 20000、PyroWave 300000 kbps；仍可单独调整，打开已有配置不重置。PyroWave 曾推荐 500
  Mbps，因用户实测丢包已改 300 Mbps，不恢复旧值。
- 连接默认横屏全屏并隐藏系统栏；返回只展开/收起右侧工具栏，明确点击断开才结束。工具栏展开释放输入采集，关闭恢复；统计/输入工具可滚动，继续全屏和断开固定底部。预测性返回遵循同样行为。
- 进入后台断开并释放输入，配置变化保留会话，Surface 重建后请求关键帧；连接超时 8 秒，可取消。

## USB 外设与输入捕获

- 外设页只展示 UsbManager 枚举的额外物理 USB 设备（如手柄），不再列举 Android Input 设备或使用拖拽分区。右侧开关控制本次接入的本地选择和
  USB 授权，等待授权/拒绝/拔出会更新状态；不持久化瞬时设备路径或自动复用授权。
- UsbPeripheralManager 位于 hamster-input 的 Kotlin 适配层，负责枚举、授权、热插拔。排除 USB hub 与标准 boot 键鼠，并用
  VID/PID 对照系统已识别的输入设备排除非 boot 键鼠/触控设备；手柄/摇杆优先保留。未识别的非 boot HID 仍作为 USB
  候选，不能仅凭接口描述符判定全部设备用途。
- USB 开关控制本地选择及 OS 授权；AndroidUsbCapture 将授权 FD 交给 nusb，native 转发 Message::
  Usb。连接代次隔离授权，开关/热插拔触发同步；有可靠控制预算，失败/取消/断开释放接口并恢复解析输入。当前按设备 VID/PID
  抑制解析输入，同 VID/PID 的其他解析设备也会暂被抑制，不是接口级精确识别。受控端并行开发；实物验证边界见最新记录。
- AndroidInputCapture 自动启动所有支持的解析式输入设备；删除旧应用层按设备 enabled/mappings 配置。captureStart 仅接收新的全局
  HID→HID 键盘映射 JSON，不包含设备开关；会话按实例预设请求键鼠/触控板/触屏权限，远端仍负责授权。旧 input-devices
  配置不再读取或迁移，完整 IME 文本输入仍未接入。
- 设置新增“无障碍捕获键盘输入”，保存应用开关，首次开启引导系统无障碍授权。KeyboardCaptureService
  仅申请按键过滤，不读取屏幕；关闭应用开关即停止处理，即使系统服务仍启用。
- 无障碍仅转发非虚拟完整物理键盘，复用 InputBridge→native 有界输入队列；只在串流采集视图可见且有窗口/输入焦点时处理。物理
  BACK 作为独立来源，默认配置显式 Back → Escape，可修改或删除；删除后执行本地返回，不做隐式转换。ESCAPE
  保留独立键位；平板系统返回手势继续控制工具栏。
- 暂停/销毁采集时同步停止键盘转发，随后释放远端保持状态；异步关闭旧桥不得移除新桥的视图监听器。系统/厂商未分发的键无法保证捕获；未宣称所有按键可拦截。
- 此轮验证结果见下文最新记录；历史默认启用/拖拽/标签测试不再代表当前行为。

## 键盘映射子菜单（2026-12-12）

- 设置 → 输入 → 键盘映射：117 项物理键按常用控制键、修饰键、方向导航、字母、数字、符号、功能键、小键盘及其他分类；主列表和目标选择均不放搜索框，主列表使用“仅显示已修改”FilterChip
  筛选，空结果显示“暂无已修改的按键”；每行显示源键、目标键和是否修改，不编辑文本映射表。
- 点击行后分类选择目标键，也可捕获目标键；“捕获源按键”先定位实体键再编辑。捕获以单键按下/松开完成，重复事件不重复确认，目录外物理键可捕获为自定义源按键，目标仍从标准目录选择或捕获。键盘
  BACK 与 Escape 归为同一源键，列表明确标注。
- KeyboardMappingStore 保存全局物理 HID→HID 映射；身份映射不落盘，可单项或全部恢复默认；下次开始采集时快照传入 native
  KeyMapper。普通输入与无障碍输入共用，保持共享目标键计数、原目标释放及非递归映射。
- 捕获使用 Dialog 自己的 Window.Callback 和 hamster-input
  的临时作用域键盘回调；仅物理完整键盘且弹窗可见/有窗口焦点时消费，退出即注销。无障碍应用开关开启时也转发到该回调；未授权情况下系统提前消费的键仍可能无法捕获。
- UI 捕获通过 NativeBridge.keyUsage → AndroidInputCapture::key_usage 复用串流相同的物理 scan code
  转换；目录与实际表的集合一致性由实机冒烟检查校验，不把 Android keyCode 当 HID。
- 最新 assembleDebug/lintDebug、native 16 项测试及 Android 目标严格 Clippy 通过；新增同键盘多源合并目标与交换按键释放回归。平板
  HA21F8AS 已安装，原始 instrumentation passed=true，覆盖目录/JNI 转换、映射持久化、非法目标拒绝及恢复默认。
- 已在前台检查子菜单、分类列表、目标选择、源键/目标键捕获弹窗并取消，未改变用户映射；尚未验证实体按键触发捕获或映射后的真实主机输入。
- 搜索框移除、已修改筛选及概览卡片调整后，assembleDebug/lintDebug 再次通过并安装至
  HA21F8AS；前台确认概览无未连接卡片、主列表与目标弹窗无搜索框、已修改筛选空态正常，未改变用户映射。本次纯 UI 调整未重跑
  native 或 instrumentation。

## 自定义键盘按键（2026-12-12）

- 捕获源按键支持标准目录以外的物理键；选择目标并保存后追加到“自定义按键”分类。重复捕获相同来源编辑原项，配置弹窗用“删除”替换“默认”，全部恢复默认也会清除自定义项；目标仍为标准按键。
- 自定义来源使用负扫描码标识；扫描码为 0 时使用 -(65536 + Android keyCode)，无扫描码且 KEYCODE_UNKNOWN 才拒绝。普通输入与无障碍输入共用
  InputBridge，未知键保留原始标识进入采集，不修改公共网络协议。
- native 将自定义来源分配为采集内局部键标识，经 KeyMapper 转为目标 HID 后发送；避免目标被二次映射，并复用多来源保持计数及释放逻辑。映射仍在下次开始采集时生效。
- native 17 项测试及 Android 目标严格 Clippy 通过；assembleDebug/lintDebug 通过。已安装 HA21F8AS，实机 instrumentation
  passed=true，覆盖自定义扫描码与无扫描码键码识别、保存/重载、删除及 JNI 初始化；源键捕获弹窗打开/取消正常，未改变用户映射。尚未实测用户实体自定义键及其远端输入。

## 原生、媒体与控制背压

- HEVC/AV1 access unit 交 Kotlin MediaCodec→SurfaceView；PyroWave 在独立媒体 HandlerThread 解码，优先最新待显示帧，不阻塞
  JNI 网络线程。
- PyroWave 的 Android GPU 会话使用 Vulkan 解码纹理→Surface，不再回读整帧像素或经 JNI IntArray/Bitmap/Canvas。Auto
  仅初始化失败时回退 CPU/Bitmap，HardwareOnly 不回退，Software 不创建 GPU；运行中错误结束会话。概览仍使用临时解码器探测，不能代替实际
  Surface 支持检查。主机采集纹理直送尚未实现。
- OpusBackend 与 PCM S16LE 组合，默认音频 Opus；session.decode_audio 输出协商采样率与声道数的 PCM，由 AudioTrack 播放。wheel
  已接入 Windows WASAPI loopback / Linux PipeWire 系统音频采集和会话发送；平板连续播放仍待验证。
- 系统 NSD 发现 _ratstream._udp.，过滤 version=1 与 chacha20_poly1305。
- 控制队列错误根因：此前一次 drain 128 条，而传输可靠队列只有 64，批量 send 后才 poll ACK。
- 当前使用 Session/SessionIo::pending_controls：按 4.saturating_sub(pending) 取输入，pending<8 才提交关键帧请求，同时继续
  poll ACK/媒体。不扩大可靠队列、不改线格式。
- input_queue.rs 仅合并相邻同源纯移动：相对量 checked_add，绝对位置取最新，纯 Move 触点按 ID 合并并保留所有 changed
  contacts。Key/Button/Down/Up/Cancel/ReleaseAll 为顺序屏障，非移动积压超限明确报错，不能丢释放。

## 工程与本机环境

- applicationId / namespace dev.hamster.android，0.1.0 / versionCode 1；minSdk 26、targetSdk 36、compileSdk 37.1。
- Gradle 9.9.4、AGP 9.5.3、KGP/Compose compiler 2.5.0、Compose BOM 2026.12.00、Activity 1.13.0、Lifecycle 2.11.1、NDK
  30.0.16248370。wrapper 校验官方分发包 SHA-256。
- 默认 arm64-v8a，可用 androidAbis 指定其他已配置 ABI；实际只验证 ARM64。preBuild 编译 Rust release JNI；保留 16KB ELF
  页面链接配置，新 GPU 产物未单独重验对齐。
- app/build.gradle.kts 必须追踪 rat 三层源码，并将 hamster-input/android 的 Kotlin 源注册进 Kotlin 编译，不能只注册 Java
  source。
- 项目入口 C:\Users\Tuxium\RustRoverProjects\LocalStream 是 junction，工具可能显示 D:\RustroverProjects\LocalStream；保留
  Java source canonicalPath 处理，避免 Kotlin 跨盘缓存错误。
- SDK 位于 C:\Users\Tuxium\AppData\Local\Android\Sdk；JDK 使用 C:\Users\Tuxium\.jdks\microsoft-openjdk-21.0.13.1，Gradle
  daemon toolchain 固定 Microsoft 21。系统 GraalVM 在 jlink 缺 jdk.internal.vm.ci，不用于 Android 构建。
- 依赖/编译器升级曾导致启动 NoClassDefFoundError：clean + --no-build-cache + kotlin.incremental=false + in-process
  完整构建后修复。仅 am start 成功不代表稳定启动，需检查进程/崩溃日志。
- 代理参数仅从当前进程读取，不把代理地址或凭据写进文档。保留已有未提交修改，不整仓清理或 stage。

## 主要文件

- MainActivity.kt / HamsterViewModel.kt：页面、表单、设置、串流侧栏与生命周期；OverviewPage.kt：概览；DevicePage.kt /
  DeviceStore.kt：外设 UI 与配置。
- InstanceStore.kt：实例及加密密钥；NativeSession.kt：JNI worker 与回调；MediaPipeline.kt：解码、显示和音频；HostDiscovery.kt：NSD。
- native/src/client.rs：协商、控制预算及加密 UDP 回归；input.rs / input_mapping.rs / input_queue.rs：采集、映射、合并；lib.rs：JNI
  注册和边界；pyro.rs：PyroWave 探测与 CPU 像素转换；pyro_surface.rs：Android Vulkan 直绘与 native window
  生命周期；media_socket.rs：应用媒体 UDP 接收缓冲。
- app/src/debug/java/dev/hamster/android/NativeSmokeInstrumentation.kt：独立存储/Keystore 冒烟，finally 清理，不改用户实例。
- APK：android/app/build/outputs/apk/debug/app-debug.apk（相对工作区根目录）。

## 最新 USB 外设页与无障碍键盘验证（2026-12-12）

- `:app:assembleDebug :app:lintDebug` 通过；native 15 项测试通过；
  `cargo clippy -p hamster-android-native --target aarch64-linux-android --all-targets --no-deps -- -D warnings`
  通过。此次改动范围的 `git diff --check` 通过。
- 冒烟代码已替换旧 Input 配置/映射检查，覆盖 USB 枚举来源、初始未选择、刷新、非串流不消费按键、无障碍服务声明和新版
  captureStart 签名；随后已在 HA21F8AS 执行 `am instrument -w -r`，原始结果 `passed=true`。
- 平板曾通过无线 ADB `192.168.2.57:39679` 在线，`ro.serialno` 确认为 `HA21F8AS`，系统枚举到外接 alphabetic
  键盘；随后无线连接消失。仅记录本轮发现，下次需重新查询地址。随后该地址恢复，已重新确认序列号并成功安装本版
  APK，instrumentation 原始结果 passed=true；启动后确认 PID 和前台 MainActivity 正常。尚未实测 USB 插拔/授权或无障碍键盘返回键映射。

## 历史验证与边界（当前结果见文首）

- Android native 最新输入背压版本 15 项通过，含 128 次真实加密 UDP 按键突发完整有序交付与 10000 次移动合并；native/session
  严格 Clippy --no-deps、workspace all-targets check、三运行时协商 12 项通过。
- 默认内置触屏/虚拟键盘版本 assembleDebug/lintDebug、平板 instrumentation passed=true，覆盖首次默认保存启用及手动停用后刷新/重开保留。
- 最新虚拟键盘标签版 assembleDebug/lintDebug 通过，已安装启动 HA21F8AS，UI 实际确认内置触屏和 Virtual 设备旁两个标签。纯显示变更未重跑
  instrumentation；日志 android/build/virtual-keyboard-tag-validation.log。
- 平板 PyroWave 1080p60/300 Mbps 配置成功握手、视频计数增加；配置帧率/码率不等于实测性能。已实测横屏、返回开关工具栏且保持连接；未系统验证所有页面动画及预测性返回取消/提交的观感。
- 平板 HEVC/AV1 c2.mtk 硬件解码器初始化通过；历史 PJZ110 验证过 PyroWave Auto GPU/Software CPU、MediaCodec
  严格策略及注入初始化失败后的软件回退。不能把旧手机结果当作平板完整验证。
- 未验证真实触摸落点、多指、长期高频输入、持续吞吐或无丢包；Linux 硬件和受控端虚拟 USB 驱动连接仍未验证；Android 物理 USB
  描述符与接口操作已有后续验证。视频 expired 统计与控制可靠队列是独立问题。

## 下一步实机验证

AV1/HEVC 已通过后续真实解码与渲染测试，PyroWave 已收视频。具体性能、待验证与待实现项统一见文首。

Android 优先验证触摸落点与多指释放、外接键鼠、系统音频连续播放，以及持续串流和输入暂停/恢复。虚拟 USB 与系统音频均已实现；USB
仍需真实受控端驱动接入验证。

## 常用命令

以下在工作区根目录执行；设备序列号先用 adb devices -l 确认。

```powershell
cargo test -p hamster-android-native
cargo clippy -p hamster-android-native --all-targets --no-deps -- -D warnings
cargo tree -p hamster-android-native --target aarch64-linux-android -e normal --prefix none
.\android\gradlew.bat -p android :app:assembleDebug :app:lintDebug --console=plain --no-daemon --max-workers=4
$adb = Join-Path ([Environment]::GetEnvironmentVariable('ANDROID_HOME', 'User')) 'platform-tools/adb.exe'
& $adb devices -l
& $adb -s HA21F8AS install --no-streaming -r -t android/app/build/outputs/apk/debug/app-debug.apk
& $adb -s HA21F8AS shell am instrument -w dev.hamster.android/.NativeSmokeInstrumentation
& $adb -s HA21F8AS shell am start -W -n dev.hamster.android/.MainActivity
```

Instrumentation 必须确认原始输出 passed=true。仅前台为本应用且设备解锁时做 UI
dump/截图，避免其他应用和密钥；android/build/tablet-ui.ps1 是本机忽略的辅助脚本，可 Get-TabletUi / Tap-TabletText。构建日志、UI
dump 不提交。

## OTG 与 PyroWave 后端显示（2026-12-12）

- 概览本机信息新增 USB OTG：使用 FEATURE_USB_HOST 与 UsbManager 的完整
  deviceList（包含被外设页过滤的键鼠/hub）显示支持情况和枚举设备数；热插拔、输入设备变化及回到应用时刷新。Android 公共 API
  无法可靠读取厂商 OTG 开关，未枚举到设备不显示为“已关闭”。
- PyroWave 概览与串流信息通过 NativeBridge.pyroBackend 读取实际解码器的 adapter_info().backend，GPU 显示 Vulkan 等具体后端，CPU
  回退显示软件后端。
- assembleDebug/lintDebug、native 17 项、backend 3 项单元、纯 CPU feature check、Android native 与 backend 的针对性严格
  Clippy 通过；已安装 HA21F8AS，instrumentation passed=true。实测 GPU · Vulkan（720p 初始化），USB Host supported=true /
  connected=0；前台确认两项显示。未进行真实 OTG 开关切换或本次 USB 插拔验证。

## 串流预设与能力回退（2026-12-12）

- 创建/编辑实例默认显示基本连接信息，高级串流预设可展开；默认串流配置和实例均保存音频编码、采样率、声道、各项输入/转发权限及受控端黑屏/本地静音。界面不按
  wheel 当前实现禁用配置。
- 每次连接在认证后的 Capabilities 阶段选择本次格式，保存的预设不被覆盖。音频 Opus/PCM S16LE 双向回退；切换至 Opus 时采样率归一至
  48 kHz。AV1 与 HEVC 相互回退，不自动选择 PyroWave；PyroWave 优先自身，其次 AV1、HEVC。视频必须同时存在于本地解码策略允许的列表和远端能力中。
- 权限仅取请求与远端能力的交集，不能自动开启。隐私权限不足时本次关闭保护并用一次 Toast 明示；权限获准且请求保护时发送
  SetPrivacy，匹配 PrivacyApplied 前不通知已连接或交付媒体，超时/失败结束连接。
- 串流侧栏显示实际音视频格式和已请求的隐私保护状态；回退以一次 Toast 提示。分辨率、帧率、码率保留预设，当前 Capabilities
  未提供其范围；硬件初始化失败不等同于缺少编码能力，不进行盲目重连。
- USB/麦克风选项表示请求权限；实际 Android USB 双工转发及 AudioRecord 采集已接入，验证边界以最新 Ready/麦克风/USB 记录为准。

- 本轮验证：Android native 22 项、rat-session 23 项单元与三运行时协商 12 项通过；session/native 本机严格 Clippy、native
  Android 目标严格 Clippy 和 workspace all-targets check 通过。最终 assembleDebug/lintDebug 通过，已安装 HA21F8AS（无线 ADB
  192.168.2.57:39679），实机 instrumentation 原始 passed=true，包含完整预设持久化/Keystore
  往返。没有执行真实受控端回退连接，也未完成高级预设弹窗前台检查；不据此宣称 USB/麦克风实际传输或隐私硬件行为已验证。

## 强制预设与展开图标（2026-12-12）

- 实例创建/编辑的“高级串流预设”标题固定，右侧 ExpandMore/ExpandLess 表示展开状态，不再切换为“收起高级串流预设”文字。
-
默认串流配置及实例高级预设增加“强制使用预设”，默认关闭，随全局偏好和实例保存。开启后认证能力协商精确校验原编码和全部请求权限（含隐私），本地缺少指定视频解码器或远端不满足要求即拒绝连接；禁止音视频回退和权限缩减。分辨率/帧率/码率仍原样提交，受控端准备失败结束连接。隐私仍必须等待实际确认。
- native Request.strict_preset 只影响本地选择策略，不修改公共协议。关闭时沿用既定回退顺序。
- 已读取 HA21F8AS 当前 connection 偏好白名单：HEVC、1280×720、60 fps、20000 kbps、Opus；其余使用代码默认 48
  kHz/双声道、键鼠/触控板/触屏开启、USB/麦克风/黑屏/本地静音关闭，强制预设默认关闭；两类解码策略均 Auto。未读取实例密钥。

- 本轮强制预设验证：native 23 项通过，含精确保留请求及编码/隐私/输入权限不满足时拒绝；Android 目标严格 Clippy
  通过。强制字段的实例持久化/重载已在 HA21F8AS instrumentation 原始 passed=true 验证。
- 后续默认值按用户要求改为 AV1、1920×1080、USB 权限开启；其余保留，包括 60 fps、20 Mbps、Opus 48 kHz
  双声道、强制预设关闭。源码初始化值与无保存值的全局偏好一致；已只更新平板 connection 偏好的
  codec/width/height/usb，保留其他设置和已有实例。
- PyroWave 概览只显示 GPU/CPU 与具体后端名称，不显示“（720p 初始化）”；后台临时探测仍为 720p，显示精简不扩大验证范围。

- 默认值/概览最终版 assembleDebug、lintDebug 通过并已安装 HA21F8AS，实机 instrumentation 原始 passed=true，PyroWave 结果为
  GPU · Vulkan（无显示后缀）；安装后白名单复核全局 AV1/1920×1080/USB=true/20000 kbps 正确。

# hamster-input 交接

更新日期：2026-12-11。适用于本目录及子目录。

## 定位与依赖

跨平台输入采集及物理 USB 访问层。已有 Android JNI/Kotlin、Linux evdev、Windows Raw Input 和 nusb 物理 USB 实现；没有 macOS
解析输入后端，不绑定 Tokio。

- `src/capture.rs`：`InputCapture`、`InputDevice`、`InputKind`、`CaptureEvent`；设备枚举、热插拔、开始/停止和异步事件获取。
- `src/usb.rs`：`UsbCapture`；物理设备枚举、请求提交、OUT 分块写入、IN 数据/完成/热插拔事件、资源释放。
- `src/lib.rs`：模块入口，重导出 rat-core 的 DeviceId/InputEvent。
- `README.md`：接入方式及尚未实现的边界。

依赖方向保持 `hamster-input -> rat-core/std`，不引入会话/加密/媒体实现。协议类型在 `../rat-core/src/input/` 与 protocol
中维护；UDP 传输在 rat-session 中维护，不在此复制协议类型或实现网络栈。远端虚拟 USB 驱动和系统输入注入由受控端集成。

## 平台适配要求

- Android：键盘 API/按需无障碍、鼠标指针捕获、触控板/触屏 Input、USB API 授权和独占；其他平台用各自系统输入 API / nusb
  等。不要仅因名称相似而将所有输入当 USB。
- 平台实现通过 trait 和泛型静态分发，公共接口不强制 Send/Sync，不绑定运行时；异步方法不得阻塞执行器。
- 回调桥接使用有界队列；溢出必须显式报错，不得静默丢失按键释放或触点结束。取消 next_event 不得丢事件。
- DeviceId 在会话内脱离后不复用；输入时间戳为后端启动以来的单调微秒。触控板保留来源；系统没有原始触点时不要伪造。
- start 失败不得留下部分采集状态；stop/release 幂等。失焦、设备移除、停止及会话断开由应用释放远端保持状态。
- USB 授权是本地平台行为；远端请求不授予 OS 权限。接口独占成功后抑制该接口的解析式输入，避免重复发送。
- USB 后端跟踪连接代次、请求 ID、接口归属、方向、连续偏移与声明/完成长度；取消和完成竞态不能产生重复完成。不支持的操作应明确失败。
- OUT 数据收齐后才提交，IN 数据先于 Complete；Detach/会话关闭取消待处理工作并释放接口。Drop 尽力清理，显式 release 报告错误。
- nusb 不能创建远端虚拟 USB 设备；当前协议不含等时传输。不要提供假成功的平台空实现。

## 验证与后续工作

早期通过 `cargo test -p rat-session -p hamster-input --no-default-features`、工作区 all-target check 与严格
Clippy；该结果早于平台实现，不能覆盖后续代码。协议/会话测试现位于 rat-core 和 rat-session，涵盖触点、权限/方向、分块和真实加密
UDP 双工。后续已在 HA21F8AS 验证 GameSir USB 描述符和接口声明/释放，详见“Android Ready、麦克风与 USB 会话完成”。

平台后端改动应验证实际状态、取消、背压和资源清理；硬件验证与 mock/编译验证分开记录。现有指定 Android USB
验证不代表所有平台、设备或真实按键/震动均已验证。

源码注释和诊断使用英文，中文文档保持简洁。修改公共协议时同步 rat 的协议/API 文档，并检查 wheel 和 Android 下游。

## 异步等待（本次更新）

- Linux evdev 已实现 AsFd，使用 async-io 注册重复 FD 等待可读；原 Device 执行非阻塞读取。没有 4ms 输入轮询；热插拔仍每秒扫描目录。
- 目录扫描、设备打开与能力查询放在 blocking::unblock。AsFd 不会把同步打开、ioctl 自动转换成异步操作。
- Windows 保留 Raw Input 消息线程；Android 同步 JNI 操作仍用 unblock，UI 回调桥接的进一步优化尚未完成。
- nusb 直接 await，事件等待只在最近请求截止时间唤醒，不做 10ms 轮询。Android 不引用桌面枚举/热插拔 API，由宿主授权 FD 并转发
  detach。
- 本次 Windows 4 项单元测试通过；Linux x86_64、Android aarch64 cargo check 通过。未运行 Linux/Android 硬件测试；不代表平台实现全部完成验证。

## 2026-12-11：JNI / Windows 依赖升级

JNI 0.22.4：构造器接收 &mut Env，原生入口接收 EnvUnowned 并限定 Env 作用域；全局桥接引用为 Arc<Global<JObject>>，后台线程使用
attach_current_thread 闭包及局部帧。字符串用 mutf8_chars，签名/名称用 jni_sig!/jni_str!，jboolean 为 bool。windows-sys
0.101.0 的 HID IsRange 为 u8。Android 和 Linux 交叉编译通过，未验证硬件；整仓严格 Clippy 仍有已有输入后端告警。

## 2026-12-12：Android USB Host 状态

UsbPeripheralManager 可通过 hostChanged 回调发布 UsbHostStatus（FEATURE_USB_HOST、完整 UsbManager.deviceList 数量）；与额外
USB 外设过滤分开，避免将键鼠/hub 过滤后的空列表误认为 OTG 不可用。公共 API 未提供跨厂商 OTG 开关查询；零设备不等于关闭。Android
构建/Lint 及 HA21F8AS instrumentation 通过，本轮未验证物理插拔或 OTG 开关切换。

# hamster-wheel 开发交接

整理日期：2026-12-13。适用于 crates/hamster-wheel/ 子树；保留现有未提交修改与目录迁移。当前包/二进制名 hamster-wheel，库名
hamster_wheel，目录 crates/hamster-wheel；不要恢复 crates/wheel、rat-stream 或 crates/rat。

## 职责与约束

- 无界面的局域网受控端守护进程；负责 CLI、TOML、视频采集、会话分发和输入工作线程。rat-core 为公共契约，rat-session
  为会话/网络，rat-backend 为编解码/安全/运行时；平台输入应用委托 hamster-device。
- 使用 compio、async-channel 和 blocking workers，不引入 Tokio。当前一次服务一个控制会话；SDK 回调多会话监听器不代表 wheel
  已迁移。
- clap 支持 --config、--check、--generate-config [PATH]；生成默认 wheel.toml，- 为
  stdout，不覆盖已有文件，生成与检查/加载互斥。源码注释、示例、诊断和日志英文。
- 配置严格解析，错误不回显内容。凭据内联 TOML，不恢复独立 key 文件；每个 token 有公开 16 字节 ID、32 字节 PSK 和权限上限，秘密使用
  zeroize，不实现 Debug；Unix 生成文件 0600。
- 日志只使用 RUST_LOG，默认 info/stderr，不在 TOML 增加日志项。不能输出真实密钥。
- [stream] 只保存名称和监听地址；媒体参数由控制端选择，不能恢复受控端媒体/加密参数。有效权限为 token
  授权、实际后端能力与控制端选择的交集，越权拒绝，不静默修改参数。
- ChaCha20-Poly1305 唯一加密方案。HELLO/REPLY→Authenticate→Capabilities→Selection→双方 Ready，后端初始化和 Ready
  前不发送输入/媒体。
- 根目录 cargo run -p hamster-wheel 已支持；生成/检查命令使用当前包名，wheel.toml 产品配置名保留。

## 平台实现与边界

- Windows GDI 采集物理虚拟桌面，支持负坐标，线程级 per-monitor-v2 DPI guard 逐帧恢复，光标按 hotspot 绘制，资源 RAII。专用线程复用
  top-down DIB/DC 和 ffmpeg-next 缩放器，GdiFlush 后直接转换 DIB 内存为 RGB24，不启动 ffmpeg 可执行文件；不使用逐帧
  GetDIBits。
- Linux 视频改为 ashpd ScreenCast Portal + pipewire 链接库，监听前授权选择单显示器，持续接收 CPU 映射
  BGRA/RGBA，最新帧队列、静态画面复用、格式变化校验。grim 子进程和生产 PPM 路径已删除。需要用户 D-Bus 会话、xdg-desktop-portal
  与匹配桌面 backend、PipeWire；不自动拼接多显示器、不支持 DMA-BUF，不保存 Portal 恢复令牌。Linux x86_64 all-targets
  交叉编译检查和严格 Clippy 已通过；仅编译，未验证最终链接或实机采集。Linux 输入继续 hamster-device/uinput，账户需
  /dev/uinput 权限。
- wheel 读取 DeviceBackend::capabilities，不再固定键鼠。WindowsBackend::new 返回 Result 并初始化 WindowsDevice；Linux
  声明已实现的 uinput 能力。
- Windows synthetic pointer 触屏最多 16 点，支持压力、完整活动帧、Up/Cancel 旧位置及断连释放。触控板已解释事件经
  SendInput，原始接触解释为单指移动/多指滚动；不是 Precision Touchpad 虚拟驱动，无系统三/四指手势。
- 键鼠映射为 USB HID usage，输入按接收顺序应用；取消时丢弃待处理输入并等待释放。USB 接入 hamster-device 的回环 USB/IP
  桥接，Linux 使用 vhci-hcd sysfs，Windows 使用 usbip-win2；预装依赖检测成功才声明能力。工作线程持续驱动桥接，有界队列反向发送
  rat USB 请求，按 pending_controls 保留传输预算；会话结束关闭导入连接。仅首个配置/default
  alternate、control/bulk/interrupt；未验证真实驱动或硬件，详见 device README。nusb 物理 USB 不能代替受控端虚拟 USB。
- 注册 HEVC/AV1/PyroWave Auto、Opus/PCM。系统音频通过 Windows WASAPI loopback / Linux 原生 PipeWire 默认播放设备 monitor
  采集，20 ms S16LE 帧，独立编码任务与视频共用媒体时钟；有界队列满时丢弃最旧音频，设备错误结束会话。Linux 使用 pipewire-audio
  feature（默认开启，wayland 自动启用），无需 parec 或 PulseAudio 兼容服务；独立普通 remote，与屏幕 Portal remote
  分开。accept_prepared 在 Ready 前初始化音频，失败拒绝协商；未验证默认设备热切换；尚无麦克风播放和服务管理器集成。Windows
  隐私初始化成功声明支持；Linux 尚未支持黑屏和静音，隐私验证边界见下文记录。运行前台，由外部服务管理器监督。
- mimalloc 只在二进制设置全局分配器，库使用者仍自行选择。

## FFmpeg 编码器缺失历史与当前状态

- 2026-12-12 的 android/build/wheel-touch-final.log 中 HEVC、AV1 候选均报 encoder not built into FFmpeg，当时 vcpkg 默认
  feature 不含 NVENC 或相应软件编码器；平板 MediaCodec 初始化不能代替主机编码验证。
- 当时使用 MSVC 命令 D:\vcpkg\vcpkg.exe install 'ffmpeg[nvcodec]:x64-windows' --recurse 重建 FFmpeg 8.0.1#2 / ffnvcodec
  13.0.19.0，并停止 wheel 释放 DLL。旧进程号与“仍在 Release 编译”仅为历史快照。
- 安装日志 android/build/ffmpeg-nvcodec-install.log；编译日志 D:
  /vcpkg/buildtrees/ffmpeg/build-x64-windows-rel-out.log、build-x64-windows-rel-err.log；配置日志
  x64-windows-rel/ffbuild/config.log。configure 中 stdbit.h 不存在是探测，不可单独判失败。
- 后续已在 RTX 5060 Laptop GPU 主机与 HA21F8AS 间验证 AV1 实际画面、收包与重连，本轮又完成 AV1/HEVC
  短时解码与渲染测试；实际性能见文首。当前库版本/链接方式仍需按实际构建环境核对。
- 前次文档整理时未发现 hamster-wheel 或 vcpkg 进程；该快照不代表当前运行状态，也不表示库缺失或需要重装。启动与构建前重新查询环境，保持开发库、链接库与运行时
  DLL 匹配。

## Windows FFmpeg 环境

- VCPKG_ROOT=D:\vcpkg；FFMPEG_DIR=D:\vcpkg\installed\x64-windows；LIBCLANG_PATH=C:\Program Files\LLVM\bin（Machine）。旧 User
  ESP libclang 覆盖项已移除，不能恢复。
- 使用 MSVC 目标和对应 import lib/DLL，不混 MinGW。ffmpeg:x64-mingw-dynamic 已卸载；ffmpeg-bin2c:x64-mingw-dynamic 曾是
  MSVC 构建依赖，不盲目递归删除。
- 旧终端/IDE 不一定继承 Machine PATH，验证前显式刷新。构建需开发库，运行需匹配 DLL，不要求 ffmpeg 可执行文件。
- 退出码 0xC0000135 表示缺 DLL。发布需将匹配的 avcodec/avutil/swscale/swresample 等递归依赖放在二进制旁或正确 PATH；历史
  target/release 的 DLL 可能过期，升级后复核，不能混版本。

```powershell
$env:FFMPEG_DIR = [Environment]::GetEnvironmentVariable('FFMPEG_DIR', 'Machine')
$env:LIBCLANG_PATH = [Environment]::GetEnvironmentVariable('LIBCLANG_PATH', 'Machine')
$env:Path = $env:FFMPEG_DIR + '\bin;' + $env:Path
cargo test -p rat-backend --features ffmpeg --test ffmpeg auto_hevc_av1_sequence -- --ignored --nocapture
cargo test -p hamster-wheel
cargo clippy -p hamster-wheel --all-targets --no-deps -- -D warnings
cargo run -p hamster-wheel
```

执行前确认目标 FFmpeg 库/运行时完整且匹配，不根据历史编译快照等待或重复安装。软件编码 feature 未装时不盲目 include-ignored
执行所有软件测试；若驱动、time_base 或 NVENC 初始化再出错，继续依据实际日志排查。

## 最近验证与限制

- 默认开启 ffmpeg-static，转发 ffmpeg-next/static；要求预装 FFmpeg 静态库及传递依赖，不启用上游 build。动态链接需
  --no-default-features 并显式启用 windows 或 wayland；不把 cargo check 通过视为静态最终链接通过。

- 2026-12-12：Linux Portal 实现通过 `cargo check -p hamster-wheel --all-targets --target x86_64-unknown-linux-gnu` 和同目标
  `cargo clippy --no-deps -- -D warnings`（默认含 ffmpeg-static）。Windows 上使用临时 Debian
  sysroot、Clang/LLVM、PipeWire/SPA 1.4.2、FFmpeg 9.1 头文件完成目标检查；配置与日志位于 `%TEMP%/wheel-linux-check`
  。未运行程序、授权弹窗或测试；不据此宣称 Linux 最终链接、运行时兼容或采集功能已验证。

- 配置已删除 backend 小节与 grim/output/command_timeout 设置，按平台选后端；旧配置需删除整个 backend 小节。生成 daemon.name
  优先有效 hostname（1–63 UTF-8 字节、无控制字符），失败回退 wheel；用户显式配置不变。Windows wheel 15 单元 + 4 CLI、严格
  Clippy 通过（Portal 后端 Linux 专属，未覆盖该代码）。

- Windows 隐私：专用 COM/UI 线程，排除采集的黑色 layered 窗口覆盖虚拟桌面、默认播放端点静音、首次修改保存原始 mute
  并在销毁恢复；成功后发送 PrivacyApplied，失败无成功确认。初始化成功才声明 privacy。实机测试确认覆盖窗下的白色画面仍被 GDI
  捕获，端点 mute 时 loopback 仍收到测试音，并确认 mute 恢复。不是安全桌面/独占显示隔离；强杀恢复 watchdog 未实现。Linux
  不声明隐私；视频和音频现已使用原生 PipeWire，但黑屏和静音策略尚未实现。

- 系统音频接入验证：wheel 12 项单元通过；Windows 真实 loopback 采集、Opus 编解码及线程释放测试显式通过（不证明采到了非零测试音）。rat-session
  22 项单元、12 项三运行时协商回归通过；wheel/session all-targets 严格 Clippy --no-deps、workspace all-targets check
  通过。该轮未验证 Linux 音频、平板连续播放或隐私开关，也未重启当时的 wheel；后续 Windows 隐私及非零测试音验证见上一条，不能跨轮混用结果。

- Windows device 10 项单元通过，另有真实 synthetic device 创建/释放 ignored 测试显式通过；wheel 11 单元 + 4 CLI、两包
  Windows 严格 Clippy --no-deps、device Linux all-targets 严格 Clippy、workspace all-targets check 通过。以上均在本次
  FFmpeg 重建之前，不自动覆盖新库。
- Windows 实际 GDI 三次采集和 DPI 恢复测试历史通过；多显示器混合 DPI、光标、输入落点仍需端到端复核。Linux 测试只交叉编译，未跑真实
  uinput/合成器。
- HA21F8AS 平板启用 NVTCapacitiveTouchScreen 后成功握手并收 PyroWave 1080p60/300 Mbps 配置的视频。未验证实际触摸落点、多指、持续性能或系统音频。
- 历史日志 android/build/wheel-connection.log、wheel-touch-connection.log、wheel-touch-final.log 是构建产物，不提交；其中启动状态、计数和
  IP 均是当时快照。
- 本文件 保留 SDK 分层、监听器、依赖更新等历史依据；不要恢复旧 API、ydotool 或固定键鼠能力。

# rat-backend

具体编解码、安全和运行时实现，只依赖 rat-core，不依赖 rat-session。按 feature 开启实现，默认 std 不选择运行时/编解码器。安全实现当前固定
ChaCha20-Poly1305；不得恢复明文。PacketCipher.seal 使用调用者预留认证标签后缀的切片。

IO 适配器为本地新类型，均提供 From<原socket>；async-net/tokio 公开 .0 并直接接收至调用者缓冲。CompioUdpSocket 使用
Deref，保留挂起接收与 64 KiB
中转缓冲以跨取消接续，随后复制有效载荷；该适配器限所属执行器线程。必须遵守自有缓冲错误返回契约，不新增应用消息队列或无依据的复制。tests/io.rs、ffmpeg.rs、emberwave.rs
分别验证实际适配器和编解码器。FFmpeg 环境沿用 根 AGENTS.md；不得把软件回退测试描述为硬件验证。

本次拆分的完整验证记录见工作区本文件的“rat 分层完成”；历史测试不自动覆盖后续代码修改。

## 2026-12-11：音频与加速策略

- opus feature 提供 OpusBackend / OpusEncoder / OpusDecoder，使用 opus 0.4 和捆绑 libopus，需 CMake 与目标 C/C++ 工具链。48
  kHz、1/2 声道，Audio 模式与 64/128 kbit/s VBR；编码输入完整 2.5/5/10/20/40/60 ms S16LE 帧，解码最多 120 ms。每包一个原始
  Opus 包，无 Ogg；不缓存半帧、不重采样、不自动 PLC/FEC。支持 Backends(PcmS16Backend, OpusBackend)。API 约束见 Rust 文档注释；测试位于
  tests/opus.rs。
- PyroWave 使用 builder().acceleration(PyroWaveAcceleration::{Auto, HardwareOnly, Software}).build().await，new().await
  默认 Auto；策略来自 rat-core/config，不改变协议。Auto 仅在初始化阶段回退，HardwareOnly 禁止 CPU 回退，Software 跳过
  GPU。软件渲染设备不视为 GPU；运行中错误直接返回。
- acceleration() 返回配置；工厂 is_hardware() 返回设备选择，encoder/decoder.is_hardware() 返回实际后端，Auto
  下创建编解码器仍可能回退。PyroWaveBuilder 从 codec 和 codec::emberwave 导出。FFmpeg encoder/decoder 保留 is_hardware()
  /implementation()。
- 本次 Opus 5 项集成测试、CPU PyroWave 3 项集成测试、GPU feature 的回退策略单元及 2 项 CPU 集成测试通过；backend 严格
  Clippy（emberwave,opus,pcm）通过。3 项 PyroWave GPU 硬件测试 ignored，不将软件回退验证描述为硬件验证。工作区与 Android
  的验证时间边界见本文件 最新后端记录。

## 2026-12-12：本机 HEVC/AV1 编码器缺失排查（历史）

当时主机 FFmpeg 未内置可用 HEVC/AV1 编码器，因此重建 MSVC ffmpeg[nvcodec]:x64-windows；旧的“仍在编译、尚未安装”不代表当前状态。后续
AV1 已恢复；本轮 AV1/HEVC 短时真实解码与渲染均已通过，实际性能见文首。历史日志与复查入口见本文件“FFmpeg
编码器缺失历史与当前状态”和“Windows FFmpeg 环境”。

需复查时执行 tests/ffmpeg.rs 的 auto_hevc_av1_sequence ignored 测试。未装软件编码 feature 时不要将软件回退测试失败等同
NVENC 失败；保持头文件、链接库和运行时 DLL 匹配。不因注册能力或构建通过声称硬件编解码完成。

## 2026-12-12：PyroWave 适配器信息

原生 emberwave feature 下，PyroWave::adapter_info() 返回工厂适配器信息，PyroWaveEncoder/Decoder::adapter_info()
返回实际编解码器的适配器引用，CPU 回退为 None；底层 EmberWaveEncoder/Decoder 同样保留 AdapterInfo。backend 可区分
Vulkan/Metal/Dx12/Gl 等，不根据操作系统推断。相关 native 17 项、backend 3 项单元、纯 CPU feature check、Android native 与
backend 的针对性严格 Clippy 通过；平板实际解码器初始化报告 Vulkan。API 约束见 rat-backend 的 Rust 文档注释。

# rat-core

适用于本目录。共享基本类型和抽象，不得依赖 rat-session/rat-backend，也不得引入实现后端。

默认 no_std、无 alloc。alloc 和 std 按 README 的表格隔离；std 包含 alloc。编解码接口目前返回 Vec，不能称为无分配接口。新增字段和枚举顺序需要维护
../../docs/PROTOCOL.zh-CN.md；拆 crate 不改变线上布局。

PacketCipher.seal 接受调用者预留 TAG_LEN 后缀的切片，不得恢复 BytesMut 参数。错误消息默认静态文本，alloc 下为 String。验证默认及
alloc 的 riscv32imac-unknown-none-elf 构建，防止工作区 feature 合并掩盖 std/alloc 依赖。输入测试在 tests/input.rs，需
alloc。

本次拆分的完整验证记录见工作区本文件的“rat 分层完成”；历史测试不自动覆盖后续代码修改。

## 2026-12-11：PyroWave 本地策略

config 新增 PyroWaveAcceleration::{Auto, HardwareOnly, Software}（默认 Auto），与 FfmpegAcceleration
的策略名称一致；只控制本地后端选择，不加入协商消息、不改变协议布局。PyroWave 的异步 builder 和实际后端信息查询由 rat-backend
实现。此变更后 core 默认/alloc 的 riscv32imac-unknown-none-elf check 均通过。

# rat-session

连接/握手、会话、传输、发现和 SessionCodecs；只使用 rat-core/std 抽象。生产依赖不得引入
rat-backend，后者仅为测试提供真实加密和运行时。HostBuilder.authentication 泛型 Security，PreparedHost<V,A,S> 不硬编码 Psk。

保持同端口并发同步回调、Listener 独占接收、短暂 RefCell 发送状态借用及不跨 await 持有借用。复用收发缓冲、接收 Future
和扫描容器。旧独占 Transport 保留 Send。不得新增应用消息队列掩盖生命周期问题。可靠控制重传队列和媒体重组仍保留。

源码使用英文；协议文档 docs/PROTOCOL.zh-CN.md 只描述线上阶段、布局与约束，API 以源码 Rust 文档为准，结构/数据路径说明位于
docs。tests/negotiation.rs 覆盖三个运行时和同步回调并发/取消恢复；测试数量以最近实际执行为准。

HostBackend 接口位于 core；HostRuntime 的会话生命周期、权限检查和清理位于本 crate 的 backend.rs。

Listener::accept_prepared 支持异步准备应用媒体资源，在 Ready 前执行，失败拒绝 Selection；原 accept 接口保留。SessionCodecs::
take_audio_encoder 将音频状态移交独立工作任务，不影响视频编码，调用后原 bundle 不再提供音频编码器。线上协议不变。wheel 用于
Ready 前准备系统音频采集。

本次拆分的完整验证记录见工作区本文件的“rat 分层完成”；历史测试不自动覆盖后续代码修改。

集成测试已从旧兼容 crate 迁至 tests/，示例在 examples/loopback.rs。test-* features 仅转发 dev-dependency 后端能力；正常依赖图不得出现
rat-backend。

Token/Credential/Tokens 位于 session/token.rs；HostBuilder.tokens 在绑定前校验列表，单默认 authentication 仍保留。Token
权限快照在握手时与能力求交，两种监听器均校验 Selection，已认证会话公开 token_id。新增 Token 不得引入每包凭据查找、锁或应用消息队列。

性能优化：媒体只编码栈上头部并从原 Bytes 直接填充数据报，须保持 Postcard 线格式测试；固定 HELLO/REPLY 用数组。单会话接收用自有数组保留
Send，回调共享接收 Future 不变；删除每 Peer 闲置接收缓冲。发送缓冲按需缓存最多3个；重组位图<=256片内联，完整重组数据仍分配并初始化。Listener
reserved 计数涵盖 Ready/Established，在关闭与移除时准确释放；维护为 O(N)，扫描容器不得因取消丢失容量。SessionStatus 合并
stats/ready/closed Rc。不得声称运行时整体无锁或全路径零分配。

本次性能优化验证通过：rat-session 22 项单元、12 项三运行时协商/并发、5 项 SDK、2 项 doctest，含媒体逐字节线格式、三缓冲交叠复用及位图边界检查；rat
三层严格 Clippy 和 workspace all-targets check 通过。Android native 10 项、wheel 11 项单元和4项 CLI通过，交互桌面1项
ignored。未测量吞吐或延迟提升百分比。

2026-12-12：Session 与 SessionIo 新增 pending_controls()，读取既有可靠发送队列未确认数量，供 Android
输入限流；不新增队列、不改变线格式或发送行为。Android native 15 项（含 128 次真实 UDP 按键突发）、三运行时协商 12 项、workspace
all-targets check 与 session/native 严格 Clippy --no-deps 通过。

2026-12-12：PreparedSession::connect_with_selection 增加认证后同步能力选择回调，位于 Selection/codec
初始化前。校验本地注册后端与远端能力、固定握手加密模式并禁止扩张最初请求权限；错误拒绝握手。原 connect
保持精确匹配，协议布局不变，应用负责回退策略。API 说明见 crates/rat-session/src/lib.rs 的 Rust 文档注释。

本轮验证：rat-session 23 项单元、三运行时协商 12 项和 Android native 22 项通过；session/native 本机严格 Clippy、native
Android 目标严格 Clippy、workspace all-targets check 通过。新增认证后回调权限缩减/拒绝扩权测试；Android
覆盖视频本地/远端能力组合、音频双向回退与 Opus 48 kHz、隐私确认前不交付媒体及隐私无权限时继续连接。

# 项目文档

PROTOCOL.zh-CN.md 只记录握手阶段、方向、报文编号、字节布局、序列化格式和线上约束；不要添加 crate 或实现说明。KDF info 中的
rat-stream 是既有线上标识，删除旧 crate 不能改变它。

API/IO/编解码接入说明使用 rat-core、rat-session、rat-backend 的实际导入路径。文档互链使用同目录相对路径；源码和示例链接相对项目根
docs 定位。修改源码/API 后同步对应文档，硬件验证与编译/软件回退验证分开记录。

## 2026-12-12：Android Ready、麦克风与 USB 会话完成

- PreparedSession::connect_prepared 在认证选择与 SDK codec 初始化后、Ready 前调用同步 prepare；失败拒绝握手。Android
  网络线程等待媒体线程实际完成 Surface/MediaCodec 或 PyroWave/AudioTrack 准备（最多 4 秒），所需 AudioRecord 同阶段初始化；原
  connect_with_selection 保持兼容委托，协议不变。
- 连接前请求 RECORD_AUDIO；AudioRecord 在 Ready 与初始隐私确认完成后开始录音，按协商格式提供 20 ms S16LE，native 经独立
  Opus/PCM 编码器发送 Microphone 音轨。音频队列上限 8 帧，满时丢最旧音频；断开停止录音并释放，权限拒绝明确中止本次连接。
- hamster-input 新增 AndroidUsbCapture：只打开用户选择且 OS 授权的设备，代次 lease 防止陈旧授权复用，授权 FD 交给共享
  NusbCapture；USB Request/OUT Data 与 Attach/Detach/IN Data/Complete 双向接入 rat 会话。选择和热插拔按通知同步，USB
  和输入共享可靠控制预算；RAII 覆盖打开、初始化、取消、断开与异常清理。平台 USB 对象只存在网络运行时线程，不放入跨线程
  Control。
- 接入设备覆盖全部接口，并按 VID/PID 暂停解析输入；同 VID/PID 的其他解析设备也可能受影响，不宣称接口级精准归属。nusb
  负责实际接口独占和驱动恢复，不提供虚拟 USB；不支持等时传输。
- 验证：native 27 + session 26 单元通过；native/session 本机和 native Android 目标严格 Clippy、assembleDebug/lintDebug
  通过并安装 HA21F8AS。实机 instrumentation 原始 passed=true：真实 Surface/PyroWave CPU/AudioTrack 准备及 AudioRecord 48
  kHz 双声道成功。
- 显式实物 tablet_io ignored 测试已执行通过：独立 rat 主机与 HA21F8AS 建立加密会话，GameSir G7 SE（3537:1082）GET_DESCRIPTOR
  返回原始描述符，接口 0 Claim/Release 成功，主机解码三帧麦克风 Opus。未测试真实手柄按键/震动、持续传输或受控端虚拟
  USB。SanDisk 存储设备未选择或提交请求；用户实例和键盘映射未修改。日志 android/build/tablet-io-host.log 与
  ready-mic-usb-validation.log。

## 2026-12-12：Linux 原生 PipeWire 系统音频

Linux 已删除 parec 启动、stdout 读取及 child kill/wait，使用 pipewire 0.10 的 sink monitor。协商 S16LE/所选采样率与单或双声道，固定20
ms帧、8帧发送队列、16帧本地上限；格式/映射/损坏缓冲区错误结束采集。Ready 前等待协商并进入 Streaming，空闲补静音，退出断开流并回收线程。仅做
Linux 目标编译与严格 Clippy，以及 Windows 编译回归，不运行采集、授权或测试；未验证真实声音、默认设备切换和最终链接。

本轮另运行 hamster-input Android --lib 严格 Clippy，受 android.rs / nusb.rs 原有 6 项 collapsible_if 告警阻止；新增
android_usb.rs 无报告。未因此改动既有 nusb 逻辑，不宣称 hamster-input 整包严格检查通过。USB 等待与网络 poll
竞争，实际传输/截止时间可直接唤醒循环；不是固定扫描 USB。

## 2026-12-13：依赖整理与发现职责

- 兼容更新 Cargo.lock：indexmap 2.15.0、mio 1.2.6、socket2 0.6.7、tokio 1.54.2、tracing-attributes 0.1.32、tracing-core
  0.1.37。已查询全部直接 registry 依赖；当轮 windows 保留0.62以匹配wasapi
  0.28公开的COM类型（后续直接依赖已迁移0.101.0，见下一节），target-lexicon 0.13.5由cfg-expr精确约束，不强制覆盖上游依赖。
- workspace集中管理bytes/postcard/serde_json/evdev/windows-sys/mdns-sd/tokio及sha2；保留各包功能边界，rat-core的serde保持独立声明以避免继承alloc。
- wheel移除mdns-sd直接依赖。rat-session::discovery::
  publish负责绑定地址公告、同地址族自动网卡、公告确认超时及Publication生命周期；wheel仅构造产品hostname并调用。现有Discovery::
  advertise保留，复用服务元数据构建。
- Android官方仓库核对：AGP9.5.3、Kotlin2.5.0、Compose
  BOM2026.12.00、Activity1.13.0、Lifecycle2.11.1、Gradle9.9.4均为查询时稳定版，无需修改Gradle配置。
- 本轮仅静态检查：workspace all-targets check、rat-session/wheel all-targets严格Clippy、wheel Linux x86_64
  all-targets交叉check、rat-core riscv32默认/alloc check与格式检查通过。未运行测试、mDNS网络公告、Linux采集或Android构建/实机验证；不代表最终静态链接通过。

## 2026-12-13：平台依赖下放与windows迁移

-
按用户要求，workspace.dependencies移除compio、tokio、mdns-sd、evdev、windows-sys，各使用crate独立声明版本和features；mdns-sd仍仅由rat-session直接依赖。
- wheel直接依赖的windows升级到0.101.0。隐私模块只从wasapi获取设备ID字符串，通过新版IMMDeviceEnumerator::
  GetDevice重新打开同一端点并Activate IAudioEndpointVolume，不跨版本传递COM类型。wasapi 0.28仍间接引入windows
  0.62.2，不patch或强行替换其内部依赖；此前“wheel需保留0.62”的限制已被本次迁移解除。
- workspace all-targets check、wheel all-targets严格Clippy及Linux x86_64 all-targets交叉check通过；仅编译/静态检查，未重跑静音、黑屏或音频实机测试。
