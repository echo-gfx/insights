# 工具支持与取舍

[首页](../README.zh-CN.md) · [拉起工具的图文步骤](getting-started.zh-CN.md#选中帧或-pass-后打开对应抓包) · [采集配方](capture.zh-CN.md) · [验证范围](validation.zh-CN.md)

先决定需要哪一类证据，再选输入格式和查看器。Echo 优先覆盖 Windows 和 Linux 上的 Vulkan 与 D3D12。

| 角色 | 最先解决的问题 | 最短路径 |
| --- | --- | --- |
| 游戏开发者 | 偶发卡顿、周期性尖峰、锁帧体验 | PresentMon、MangoHud 或引擎 CSV → analyze → 单文件 HTML |
| 渲染开发者 | 哪个 Pass 自身变慢，还是调用次数增加了 | Perfetto、Chrome Trace、Tracy → Compare → 关联帧 → RenderDoc、PIX、Nsight 或 RGP |
| 引擎开发者 | 时间线、提交和原厂抓包中的同名调用难以区分 | SDK 或引擎标记 → 稳定帧号、队列、Pass ID → 绑定一次调用 → 交接清单 |

## 从选中项打开查看器

在检查器中把附件绑定到一个帧或 Pass。再次选中它并按 `Ctrl+Enter` 即可打开唯一匹配的原始文件。缺少绑定时可从检查器展开的文件中选择，多个匹配时需要手动选定。对比模式使用当前操作的一侧。

| 原始文件 | 拉起的查看器 | 环境变量 |
| --- | --- | --- |
| `.rdc` | RenderDoc（qrenderdoc） | `INSIGHTS_QRENDERDOC` |
| `.tracy` | Tracy Profiler | `INSIGHTS_TRACY` |
| `.rgp` | Radeon GPU Profiler | `INSIGHTS_RGP` |
| `.nsys-rep` | Nsight Systems | `INSIGHTS_NSYS_UI` |
| `.ngfx-capture`、`.ngfx-gputrace`、`.ngfx-bincap` | Nsight Graphics | `INSIGHTS_NGFX` |
| `.wpix`、`.pix3` | PIX，仅 Windows | `INSIGHTS_PIX` |
| `.utrace` | Unreal Insights | `INSIGHTS_UNREAL` |

`insights doctor --lang zh-CN` 可检查工具发现结果。在「设置 → 外部工具」选择程序，或用上表中的环境变量指定绝对路径。环境变量优先。已检测到程序只说明找到了可执行文件。

- 有可信的 RDC 事件号时，`Ctrl+Enter` 和「RenderDoc · 定位 EID」都会请求定位。只有核对文件、动作和选择成功才会报告已选中。首次启动时如有确认窗口，先在 RenderDoc 中处理。等待 30 秒仍未确认时，查看器会保持打开。
- 其他查看器或未设置 EID 的抓包使用带工具名的打开按钮，同时复制帧号、队列和路径等调试上下文。手动定位时也可选「打开并复制」。仅复制使用 `Ctrl+Shift+C`。
- CSV、SQLite 等计时数据在 Echo 中查看。未编译原生 Tracy 或 RGP 读取器时仍能从桌面打开原始文件，时间线需要相应读取器或导出数据。只在可信文件上执行查看器和重放操作。

## 各格式能提供的证据

| 工具 | 当前实现 | 边界和接入理由 |
| --- | --- | --- |
| Perfetto | 默认读取 .pftrace、.pftrace.gz、.perfetto-trace、.pb，可启动本机 perfetto，支持按轨道前缀选定应用 | 跨线程事件、GPU 阶段、计数器、流与时钟。只解析支持的消息子集，不包含完整 SQL Trace Processor |
| Chrome Trace、引擎自定义事件 | 默认流式读取 JSON 和 gzip，支持完整事件、嵌套起止、计数器和流。SDK 可直接生成 | 为无专用插件的引擎提供稳定交换格式，明确传入帧号、队列和提交 ID |
| [PresentMon](https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md) | 读取 CSV，Windows 用控制台采集器按进程采集 | 按进程和交换链分流。多路预览提示来源有歧义。呈现间隔、显示间隔和 GPU 忙碌时间需要分开解释 |
| [MangoHud](https://github.com/flightlessmango/MangoHud/blob/master/data/MangoHud.conf) | 读取日志、传感器，Linux 支持命令包装 | 稀疏采样仅用于诊断。采集逐帧日志时使用 log_interval=0 |
| Tracy | 可选 v0.11.1 TracyWorker、capture、原厂 CSV 导出和查看器 | 原生跨版本能力受固定上游版本限制。新版使用匹配版本的 [tracy-csvexport](https://github.com/wolfpld/tracy/tree/master/csvexport) 导出单次 CPU 或 GPU 事件 |
| RenderDoc | 读取 RDC 头和 JPEG。可从帧或 Pass 通过 qrenderdoc 定位已绑定事件。CLI 按需列出动作树或查询单个动作 | 校验文件、动作号和实际选中事件。计时、管线和资源交由 RenderDoc 查看 |
| [Nsight Systems](https://docs.nvidia.com/nsight-systems/AnalysisGuide/) | nsys profile 和 export，可选 SQLite 读取 NVTX、Vulkan、DX12 API 和工作负载，桥接查看器 | 缺少表或关联键时不能还原完整调度。保留 .nsys-rep 给官方工具 |
| [PIX on Windows](https://devblogs.microsoft.com/pix/querying-the-pix-timing-capture-file-format/) | 可选官方 Timing Capture SQLite 表和可信 PixStorage.dll，桥接 PIX | 针对 D3D12。GPU Capture 与 Timing Capture 的容器和语义不同，GPU Capture 作为附件 |
| AMD RGP、Radeon Developer Panel | 可选读取严格校验过的 RDF 队列子集和部分旧式 RADV 抓包，发现 RDP、打开 RGP | 实验性命令缓冲区时间，单独标为 profile。缺失精确时间的事件仅作提示，不推断着色器级原因 |
| Unreal Insights | 导入 Timing Events CSV，.utrace 可作为附件打开 | 复用 TimerName、StartTime、Duration、ThreadName。引擎原始归档随版本变化，优先使用官方导出 |
| Nsight Graphics | 识别 `.ngfx-bincap`、`.ngfx-gputrace`、`.ngfx-capture`，传递原始文件并复制上下文 | 原厂程序中手动查找对应标记。尚未验证 NVIDIA 设备上的定位能力 |

## 通过现有格式接入

| 来源 | 建议路径 | 验收条件 |
| --- | --- | --- |
| Mesa Perfetto / u_trace、VulkanProfiler | 分别试用 GPU Render Stage 和 Chrome Trace Event JSON 读取器 | 先核对一个项目样本的轨道、单位、事件嵌套和帧边界。尚未对所有驱动或导出版本做兼容性承诺 |
| Unity、Godot | 导出逐帧时间、Draw 和内存数据，用 CSV / JSON 列映射 | 保留计时来源和单位。若要做 Pass 归因，还需事件时间线或 SDK 埋点 |
| Bevy、wgpu、自研引擎 | Rust SDK、C ABI、Tracy 或 Chrome Trace | 保留场景种子、稳定帧号、Pass 路径和提交关系 |
| 项目已有的 PIX、RDP 或 Nsight Graphics 采集程序 | `capture --frame` 通过 INSIGHTS_TARGET_FRAME 请求目标帧。由可信配方或引擎执行厂商调用 | 必须在对应平台验证厂商控制接口、文件完整性和目标帧。程序发现或附件关联本身不能证明定帧抓取成功 |

## 暂缓的方向

- **重复实现图形调试器**。像素历史、着色器单步、管线和描述符检查、波前占用、寄存器和 ISA 分析，优先保留原厂抓包和事件 ID。多厂商指标往往无法逐项等价比较。
- **直接解码全部私有格式**。ETL、.nsys-rep、.utrace、PIX GPU Capture 和完整 SQTT 维护成本高。能用官方导出就优先走导出，缺失的字段明确留空。
- **重复的帧日志和叠加层**。FRAPS、OCAT、FrameView 和 CapFrameX 的兼容帧表优先用列映射。暂缓 MSI Afterburner 和 RTSS 的专用控制与叠加层。新增适配器前，应确认有现有来源无法解释的慢帧或独有指标。
- **其他分析器**。Intel GPA 暂不新增专用解析器。常见 CPU 问题先用 Tracy 和 Perfetto，在确有独有证据时再考虑 VTune、Superluminal、Optick 导出。Nsight Compute 和 ROCm Profiler 的通用计算分析优先级低于图形帧回归。
- **独立排查流程**。RMV 的分配追踪、GPUView / WPA 的系统调度、GFXReconstruct 的 API 重放和 Aftermath / RGD 的崩溃分析，先保存原始文件作为通用附件。当前没有这些工具的专用解析或自动定位。
- **跨平台扩展**。暂缓专门的移动端、电池分析、Metal/Xcode、主机私有 SDK 和全套远程采集服务。现有通用导入仍可用于这些来源导出的数据。
- **自动判定硬件瓶颈**。没有直接证据时，计数器和名称匹配只给排查建议。没有硬件忙碌计数器时，事件覆盖率不能当作利用率。

## 验证范围

公开 Perfetto GPU 片段、两个真实 RADV 文件和三版 PresentMon Gold CSV 已通过独立脚本复测。Linux 上另用 Tracy 0.11.1 原厂采集和导出程序、MangoHud 0.8.4 与软件 Vulkan 驱动跑过真实采集。RenderDoc 1.47 已在 Linux 软件 Vulkan 环境中验证过真实 RDC 的事件定位和失败反馈。Windows ETW、PIX、NVIDIA 厂商工具和独显重放仍需对应设备验收。详见[验证记录与复现命令](validation.zh-CN.md)。
