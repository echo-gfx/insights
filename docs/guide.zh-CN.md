# 工作台手册

[首页](../README.zh-CN.md) · [图文入门](getting-started.zh-CN.md) · [采集与引擎接入](capture.zh-CN.md) · [工具支持](tools.zh-CN.md) · [验证记录](validation.zh-CN.md)

| 要解决的问题 | 查阅 |
| --- | --- |
| 录制怎么打开，面板如何找回 | [导航与设置](#导航与设置) |
| 哪几帧超出预算，GPU 轨道空隙说明什么 | [读懂帧时间和队列](#读懂帧时间和队列) |
| 如何把当前 Pass 交给 RenderDoc 等查看器 | [关联与定位](#把一次调用交给外部工具) |
| 前后两次录制怎样对齐 | [复查修复](#复查修复) |
| 如何导入自有数据，选择正确的进程 | [导入格式和来源筛选](#导入格式和来源筛选) |

## 导航与设置

点击标题栏的录制名称或「打开录制…」进入会话菜单，可打开文件、查看最近记录和会话详情，或配置外部工具。也可以把文件或目录拖进窗口。拖入两份录制会进入对比页。

| 快捷键 | 操作 |
| --- | --- |
| `Ctrl+O` / `Ctrl+Shift+O` | 打开录制 / 选择对比录制 |
| `Ctrl+1` / `Ctrl+2` | 单录制 / 双录制 |
| `Ctrl+F` | 在分析页搜索时间片，在其他页面打开命令面板 |
| `F3` / `Shift+F3` | 跳到下一个 / 上一个匹配项，可跨两份录制 |
| `W` / `S`、`A` / `D`、`F` | 缩放、平移、显示全程。先让焦点离开输入框 |
| `Ctrl+B` / `Ctrl+I` / `Ctrl+J` | 切换侧栏、检查器、底部分析区。窄窗口中的检查器会浮在时间线上 |
| `Ctrl+Shift+P` | 查找命令、恢复面板、切换布局 |
| `Ctrl+,` | 设置 |
| `Ctrl+C` | 复制选中的表格行，用制表符分隔 |
| `Ctrl+Shift+C` | 复制当前调试上下文 |
| `Ctrl+Enter` | 从当前时间线打开唯一匹配的原厂抓包 |

拖动标签页调整停靠位置，拖动分隔线调整大小。单录制和对比页分别保存布局。需要找回面板时，按 `Ctrl+Shift+P` 搜索「恢复默认布局」或 `Reset layout to default`。

### 语言、偏好和工具路径

桌面默认跟随系统。简体中文环境（如 `zh-CN`、`zh-Hans`、`zh-SG`）使用简体中文，其他未支持的语言回退到英语。可在 **设置 → 外观 → 语言** 中固定语言。标记、阶段、队列、文件名和厂商工具名保留原文。在中文界面中也可以搜索英文命令。

设置会自动保存，包括主题、语言、目标帧率、时间单位、滚轮行为和面板启动状态。配置目录为 `echo-insights/`，依次从 `XDG_CONFIG_HOME`、`APPDATA`、`$HOME/.config` 选择根目录。`settings.json` 保存偏好与最近文件，`layouts.json` 保存布局。

在「外部工具」里点「选择…」指定可执行文件，「重置」清除手选路径，「重新扫描」刷新检测结果。对应环境变量优先级最高，其次是手选路径、`PATH` 和已知安装目录。`insights doctor --lang zh-CN` 可列出环境变量和当前构建能力。检测到程序只代表找到了可执行文件。

## 读懂帧时间和队列

从检查器打开「分析帧时间和队列」，点选一段异常跳转到其中最慢的一帧。也可以直接在终端输出统计。

```sh
insights analyze fixtures/pacing.manifest.json --format json
insights analyze fixtures/pacing.manifest.json --fps 60 --top 5 --lang zh-CN
insights analyze fixtures/frames.csv --warmup-frames 1 --budget-ms 16.667
insights analyze fixtures/pacing.manifest.json --format html --lang zh-CN -o target/pacing.html
```

- **帧时间**以毫秒显示，JSON 中的单位看字段后缀。`--fps` 和 `--budget-ms` 二选一。P50、P95、P99 和 P99.9 采用向上取整的最近秩。1% low 是最慢 1% 帧的平均帧时间的倒数，取样帧数向上取整。
- **异常帧**包括超预算帧，以及比中位数增加超过 50% 且至少增加 1 ms 的帧。连续 5 帧以上标为持续，至少三次近似等间隔的异常可标为周期性。`--top` 限制按最差帧排序后显示的段数。
- **对照帧**在同一阶段、前后约 60 帧内寻找接近中位数的正常帧。检查自身耗时、含子项耗时、调用次数和计数器变化。资源创建和释放只反映观测窗口内的活动。
- **GPU 事件覆盖率**按各队列记录区间的并集计算，硬件利用率需要设备计数器。单轨空隙可能被其他队列覆盖。全局空隙只统计首尾工作事件之间至少 100 μs 的空段。队列重叠按区间交集计算，并发队列的耗时不能直接相加。
- **提交延迟**只使用明确的关联。一个源事件发往多个目标时取最早的非负延迟。引擎提交 ID 以 CPU 提交结束为起点，其他来源使用自身的流起点。最长显式顺序链只包含已记录的依赖。

## 把一次调用交给外部工具

[查看从选中调用到 RenderDoc 的实机截图](getting-started.zh-CN.md#选中帧或-pass-后打开对应抓包)。一份清单包含一条主时间线和独立附件。清单格式为 `schema_version: 1`，路径相对清单所在目录。显式设置 `primary: true` 可以避免选错主文件。清单中作为附件关联的 `.rdc` 仅读取文件头，不会自动重放；仅当 `.rdc` 作为主文件直接打开时执行本机 RenderDoc 重放。

1. 把同一次录制的时间线和原厂抓包放在同一目录，打开目录并在检查器里点「保存清单」。只扫描目录直接包含的文件，已有的 `insights.manifest.json` 会受到保护。
2. 在帧条上选一帧，或点选队列中的一次 Pass。展开「其他抓包」，选择「绑定帧…」或「绑定 Pass…」。如果是可信的 RDC，可以填写已核对的事件号。点击「保存绑定」会替换这个附件原有的关联。
3. 按 `Ctrl+Enter` 打开唯一匹配的目标。有多个候选时在检查器里选定文件。**RenderDoc · 定位 EID** 会让 qrenderdoc 核对文件、动作和实际选中的事件。事件号从 1 开始，只在这份 RDC 内有效。事件确实存在与它是否对应所选 Pass 需要分别核实。
4. 无事件号时点击带有查看器名称的打开按钮。定位未确认时，可用「打开并复制」启动原厂查看器，按复制出的帧号、队列、标记路径和时间范围手动查找。只需文字时按 `Ctrl+Shift+C`。只对可信文件执行重放。

命令行也能完成绑定。下面假定 `captures/` 已有 `trace.json` 和 `frame.rdc`。请替换为自己录制里的文件名、帧号、队列、标记和事件号。

```sh
insights bundle captures --primary trace.json
insights bind captures/insights.manifest.json frame.rdc --frame 70 --domain gpu --queue "Graphics Queue" --marker GBuffer --occurrence 0 --event 345
insights links captures --format json
insights gui captures
```

重复 `--marker` 表示多级路径，`--occurrence` 从 0 开始。`links` 只列附件及候选。更新绑定会保留清单内其他工具的扩展字段。

### 关联依据

- 同次运行可以匹配帧号、Pass ID、完整路径和队列。GPU 跨帧执行时优先使用引擎提供的帧号。路径规范化只去掉已知外层包装。
- 旧录制和手工绑定都缺少 `run_id` 时可使用显式事件号。若主录制已有 `run_id`，需要核实旧关联并重新绑定。不同运行只保留逻辑帧或检查点提示。
- 时间关联需要共用的 `clock_id`、主时间线原点 `clock_origin_ns` 和双方的 `clock_error_ns`，合计误差上限为 1 ms。两次独立录制的相对时间不能直接对齐。

## 复查修复

```sh
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu --format json
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format html --lang zh-CN -o target/changes.html
```

上方为基准（Base），下方为对比（Head）。点击标题栏的录制名称可返回对比、分别替换或交换两侧。每侧跳过的预热帧数取各自元数据与 `--warmup-frames` 中的较大值。

1. **先核对来源。** 检查目标应用、帧定义、采集模式、驱动、分辨率和场景种子。缺失元数据时应另行核实。
2. **比较同一路径。** 「回归分析」按 CPU、GPU 等类型和完整路径匹配标记，默认按单次均值的 `Head − Base` 降序排列。正值表示变慢，负值表示变快。可切换 P50、P95、P99。只出现于一侧的标记显示新增或移除。基准为零时百分比显示为 `—`。
3. **对齐代表调用。** 点击一行，两侧分别定位耗时最接近所选统计值的调用，以各自起点为零。「已联动」同步缩放、平移、光标和测量。「对齐最慢帧」分别定位两侧预热后的最慢帧。每侧保留独立的文件、帧号和事件号。
4. **固定已知事件。** 分别选择时间片并点击「设为基准锚点」「设为对比锚点」。切换表格行时保留这组零点。点「自动」恢复代表调用对齐。
5. **限定同一段时间。** 按住 `Shift` 拖动测量，点击「对比选区」。只比较共同覆盖的等长区间，跨边界调用按选区裁剪。检查器会显示调用的完整耗时。点击「完整录制」恢复。

`report` 默认生成独立 HTML，也可指定 `--format markdown` 或 `--format json`。省略 `-o` 时写到标准输出。命令行的人类可读结果默认英文，`--lang` 支持 `en`、`zh-CN`、`system`，独立于桌面设置。脚本应使用 JSON。命令成功返回 0，表示处理完成，性能验收条件由项目自己的测试系统决定。

## 导入格式和来源筛选

### 帧表和 Chrome Trace

- [帧表示例](../fixtures/pacing.manifest.json)用 `columns.frame`、`duration`、`timestamp`、`unit`、`counters` 映射列。常见帧时列包括 `FrameTime`、`FrameTimeMs`、`FrameTimeUs`、`FrameTimeNs` 和 `MsBetweenPresents`。支持 ns、us、ms、s。缺少时间戳时按帧时累加。
- JSON 帧表可用记录数组，也可用含 `frames` 数组和可选 `insights` 元数据的对象。首条记录决定列名和类型。自定义事件表还需开始时间和持续时间，可映射 `name`、`track`、`domain`。
- [Chrome Trace 示例](../fixtures/tutorial/base.json)里的 `ts` 与 `dur` 使用微秒。用名为 `Frame` 的 `X` 或 `B/E` 事件携带 `args.frame_id`。`args.domain` 区分 CPU/GPU，`args.submit_id` 标记提交关系，`args.pass_id` 保留 Pass 身份。计数器用 `C`，阶段边界用 `i` 和 `insights.checkpoint` 类别。

### PresentMon 和 Perfetto

PresentMon 在主文件的 `columns` 中用 `process` 指定进程名或 PID 字符串，用 `swapchain` 指定交换链。[示例清单](../fixtures/presentmon.manifest.json) 选择了公开样本里的 Presenter.exe 和一条交换链。PID 和地址可能随运行改变。多路预览会优先选择有效行数最多的一路，可能选中桌面合成器。请先筛选来源，再分别比较呈现间隔或显示间隔。

Perfetto 系统追踪中的不同应用可能复用 GPU 和队列编号。用 `columns.track_prefix` 按区分大小写的轨道名前缀筛选。筛选后保留原始时间原点，排除跨范围的流和归属不明的全局计数器。[vkcube 示例](../fixtures/vkcube.manifest.json)用 `vkcube-render0-` 选中 6 条轨道、459 帧。复现这两份公开样本需要先运行[下载与校验脚本](validation.zh-CN.md#公开抓包)。
