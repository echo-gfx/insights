# 采集与引擎接入

[首页](../README.zh-CN.md) · [工作台手册](guide.zh-CN.md) · [工具支持](tools.zh-CN.md) · [验证记录](validation.zh-CN.md)

已有录制时直接在工作台打开。需要复现某次调用时，先确定帧号和标记路径，再选择能保留这些信息的采集方式。

## 用 C++ 示例生成一次会话

从仓库根目录进入开发环境。验证脚本会编译 C++ 示例和纯命令行程序，跨 C 接口采集两次，检查帧、标记、绑定和离线报告。随后可以独立执行一次采集。

```sh
nix develop --no-write-lock-file
scripts/check-engine.sh
export PATH="$PWD/target/debug:$PATH"
session=$(insights capture fixtures/capture.toml --frame 70)
insights summary "$session"
insights report "$session" -o target/capture.html
```

[示例配方](../fixtures/capture.toml) 的输入为确定性测试事件。跳过 20 帧预热后，摘要应显示 160 帧。要用桌面程序打开这次录制，先运行 `cargo build --locked -p insights-cli`，再运行 `insights gui "$session"`。

## 配方和会话目录

- 只运行可信 TOML 配方。命令和参数分开传递，不经隐式 shell。配方中的 `cwd` 和输出根目录相对于 TOML，应用相对路径从 `cwd` 解析。`-o` 可指定新的输出根目录。
- 每次命令仅执行一次采集。标准输出为新会话目录，内有相对路径清单、原始文件和进程日志。`timeout_seconds` 限制应用、并行采集器和后处理的总时间。失败保留已有日志及原始输出。
- 应用可读取 `INSIGHTS_OUTPUT`、`INSIGHTS_RUN_DIR`、`INSIGHTS_RUN_ID`、`INSIGHTS_CAPTURE_MODE`，以及已配置的 `INSIGHTS_SCENARIO` 和 `INSIGHTS_SEED`。参数中可用 `{output}`、`{dir}`、`{run_id}`、`{frame}`。
- `--frame` 把请求传给生产端的 `INSIGHTS_TARGET_FRAME` 和 `{frame}`。引擎或采集器决定何时抓取。应核实实际帧号，不会自动复跑或把独立录制的时间拼接到原时间线。

## 选择采集器

运行 `insights doctor` 查看编译能力、工具路径和对应环境变量。绝对路径的环境覆盖优先于桌面设置，随后搜索 PATH 和已知安装目录。Windows 使用 PresentMon 需要相应 ETW 权限。Linux 的系统级采集取决于内核权限。工具不会自动提权。

| capture.kind | 配方约定 |
| --- | --- |
| engine | 默认，应用向 INSIGHTS_OUTPUT 写 trace.json，或用 capture.file 指定 CSV、Perfetto 等文件名 |
| presentmon | Windows，启动 PresentMon 控制台版，以应用文件名为目标。可用 capture.command 指定程序 |
| mangohud | Linux，使用透明叠加层和 log_interval=0 逐帧记录，约 1 秒后开始。透明叠加层仍有开销，比较时保持配置一致。见 [示例](../fixtures/mangohud.toml) |
| tracy | 启动 tracy-capture 收集 trace.tracy。需要匹配的客户端和原生 `tracy` 功能，见[示例](../fixtures/tracy.toml) |
| perfetto | capture.args 传配置及有限采集时长，工具追加 -o 和输出路径 |
| nsys | nsys profile 包装应用后导出 SQLite，需要 sqlite 功能。保留原始 .nsys-rep，录制模式为 profile |
| external | capture.command 和 capture.args 指定并行采集器，例如项目自有的厂商控制程序。capture.start_delay_ms 默认 200，采集器需自行正常结束 |

所有模式都可以使用 `capture.after` 字符串数组指定后处理程序和参数。选择能由当前构建读取的主输出，使用 [工具支持表](tools.zh-CN.md) 了解其他附件的作用。

## 导出计时数据和查询事件

用对应版本的原厂程序离线转换 Tracy 和 Nsight Systems 文件。下面的文件名、Python 路径和事件号需换成自己的值。

```sh
insights export input.tracy -o cpu.csv
insights export input.tracy --gpu -o gpu.csv
insights export input.nsys-rep -o input.sqlite
insights replay scene.rdc --python /absolute/path/to/python --event 345 -o event.json
```

`replay` 使用能导入匹配版本 `renderdoc` 模块的 Python，也可用 `INSIGHTS_RENDERDOC_PYTHON` 指定解释器。省略 `--event` 可列出动作树，查询结束后释放会话。桌面事件定位使用 qrenderdoc 自带的 Python 接口，无需额外设置这个解释器。读取 RDC 头和内嵌 JPEG 预览无需重放。

## 在引擎里保留帧号和 Pass 身份

见 [C 头文件](../crates/insights-sdk/include/insights.h)、[可编译示例](../crates/insights-sdk/examples/engine.cpp) 和 [Rust 记录器](../crates/insights-sdk/src/lib.rs)。示例中的时间由测试程序给定，不能代表显卡性能。

1. 每个记录器由一个写入者串行调用。帧 ID 递增，Pass 可以嵌套。用稳定的 Pass ID 和唯一提交 ID 关联不同队列的同一帧。
2. 在引擎已有的图形调试接口中实现 marker hook，例如 Vulkan 的 VK_EXT_debug_utils 或 D3D12 的 PIX 事件。回调同步执行，不能重入或抛出异常。SDK 不持有图形设备。
3. 在查询结果可用后写入 GPU 区间，可延迟到 frame_end 之后。引擎先将 GPU tick 转换并校准到同一 CPU 纳秒时钟。SDK 不主动等待 GPU，未校准时间不应写成应用时间线。
4. checkpoint 标记场景阶段，counter 记录温度、显存或 DrawCalls 等采样，resource 记录创建和释放。使用 arm 设置超预算触发，或 trigger 手工触发。保留的后续帧数须小于环形缓冲区容量。
5. frozen 为真时保存完整帧，再用 resume 继续。已淘汰帧的迟到查询返回 false。导出序列化在 save 时执行，真实引擎应把保存安排在性能测量窗口之外。

### 可选 C++17 标记

在包含 [insights_markers.hpp](../crates/insights-sdk/include/insights_markers.hpp) 之前启用所需宏。每个记录器可注册一个回调，例如 `insights_set_marker_hook(recorder, sink.emit, &sink)`。对象、线程及命令缓冲区要在整个 Pass 内保持有效。Pass 期间不能更换回调。释放对象前用 `insights_set_marker_hook(recorder, nullptr, nullptr)` 注销。

| 启用条件 | 对象和引擎职责 |
| --- | --- |
| `INSIGHTS_MARKERS_VULKAN` | `insights::VulkanMarkers` 接收命令缓冲区及 VK_EXT_debug_utils 的开始和结束函数指针 |
| `INSIGHTS_MARKERS_PIX` | `insights::PixMarkers` 接收 D3D12 命令列表。应用接入 WinPixEventRuntime、设置 pix3.h 包含路径并启用 USE_PIX |
| `INSIGHTS_MARKERS_TRACY` 和 `TRACY_ENABLE` | `insights::TracyMarkers<>` 记录 CPU Zone。应用链接匹配的 Tracy Client 并发送 FrameMark。见 [Tracy 示例](../crates/insights-sdk/examples/tracy.cpp) |
| `INSIGHTS_PERFETTO_CATEGORY` | `insights::PerfettoMarkers` 使用已在应用中声明的类别字符串。先包含 Perfetto 类别定义，再包含适配头文件 |

标记回调只转发 Pass 起止。引擎负责图形设备、客户端和采集会话的初始化。真实生产端复现步骤见[验证记录](validation.zh-CN.md)。
