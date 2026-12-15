# rat-gcc

WebRTC Google Congestion Control 的 Rust 移植。使用 no_std + alloc，唯一第三方 Rust 依赖为 libm（禁用默认 features），无运行时、无线程或阻塞池；调用方传入单调微秒时间、逐包发送/到达反馈和当前在途字节，消费目标速率、编码预算、pacing/padding 速率、窗口及 probe cluster。不实现 WebRTC/ICE/DTLS/SRTP/RTP/RTCP。集合和对象使用 alloc 的 VecDeque、BTreeMap、Vec、String、Box；最终应用须提供分配器。浮点函数统一使用 libm，整数幂使用平方求幂，不依赖宿主 std。

上游：<https://webrtc.googlesource.com/src/>，获取时 main 固定为 **8c5615205550ae8701066fb6eb4953cdbd3d4fc1**。可审阅源码与上游测试位于 upstream/，REVISION 记录版本。更新须重新固定版本并复核算法和许可。当前主仓库对象格式为 SHA-256，上游为 SHA-1，Git 拒绝将其注册为 submodule；因此保留源码快照及 REVISION。若迁移到同对象格式的主仓库，可改为固定提交的 submodule；不要为此改写现有仓库历史。源码不参与 Cargo 构建，仅用于审阅及 C++ 对照测试。

| Rust 模块 | 上游来源 |
| --- | --- |
| inter_arrival | goog_cc/inter_arrival_delta |
| trendline | goog_cc/trendline_estimator（排序、斜率上限、动态门槛） |
| throughput | goog_cc/robust_throughput_estimator（默认 ACK 速率估算器） |
| bitrate | goog_cc/bitrate_estimator、acknowledged_bitrate_estimator（可选 Bayesian 分支） |
| aimd | remote_bitrate_estimator/aimd_rate_control、goog_cc/link_capacity_estimator |
| alr | goog_cc/alr_detector、pacing/interval_budget |
| loss | goog_cc/loss_based_bwe_v2（候选、Newton 优化、固有丢包、时间权重、保持与 padding 状态） |
| probe | goog_cc/probe_bitrate_estimator、probe_controller |
| controller | goog_cc/goog_cc_network_control、delay_based_bwe、send_side_bandwidth_estimation、congestion_window_pushback_controller 的发送端事件组合 |

FieldTrials 的字符串入口改为 typed Settings；WebRTC 事件日志/UMA、工厂和 debug state printer 不属于运行算法，未移植。独立注入的 NetworkStateEstimator/NetworkStatePredictor 不包含具体算法；当前接收外部上下界估算，并提供 NetworkStatePredictor 和 NetworkStateEstimator trait 回调。此实现面向有逐包反馈、显式初始速率的发送端；不提供 RTCP receive-block/无发送时间的 receive-side BWE 模式。上游所有实验配置和可选注入路径尚未完成逐项等价验证，不能将本 crate 宣称为 WebRTC 全 API 或全部配置的已验证等价替代。

Controller 入口：new、on_sent、on_feedback、on_rtt、on_network_available、on_route_change、on_network_estimate、on_allocation、on_receiver_limit、on_constraints、on_streams_config、set_predictor、set_network_estimator、process。发送与到达时钟可以有固定偏移；同一时钟的单位与原点必须一致。丢包必须明确 received=false；已确认但时间戳后到的样本使用 loss_report=false，避免重复计数。应用必须实际执行探测、padding 及 pacing、反馈真实线速字节、处理编码器预算与有界队列；只读取 target_bps 不构成完整拥塞控制。

session 的认证 padding、反馈黑洞保护、恢复优先级和动态 RS 上限是 hamster 适配策略，放在 rat-session，不冒充 WebRTC GCC 自带 ARQ/FEC。FEC 冗余默认关闭，GCC 不会越过协商上限自动开启。

验证：cargo test -p rat-gcc；cargo check -p rat-gcc --no-default-features --target riscv32imac-unknown-none-elf 验证不含操作系统/std 的裸机目标（需先安装该 Rust target）。包含上游 throughput/probe 典型向量以及时延、ALR、AIMD、LossV2 和控制器回归。tests/oracle/inter_arrival.txt 由未修改的上游 inter_arrival_delta.cc 编译生成，共 2000 行；shim 仅提供时间类型及空日志，不实现算法。tests/oracle/rebuild.ps1 可重建，需要 clang++。其他模块尚无全量 C++ 差分结果；合成测试不代表真实网络公平性、画质或物理显示延迟已验证。

许可证：BSD-3-Clause，保留 LICENSE-BSD-3-Clause、AUTHORS 与 PATENTS；Rust 翻译是上游衍生作品，不改标 MIT/Apache。工作区中其他库各自许可证不受影响。
