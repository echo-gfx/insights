# 图文入门：从卡顿帧到一次 GPU 调用

[返回首页](../README.zh-CN.md) · [English](getting-started.md) · [Workbench Guide](guide.md) · [CLI Reference](cli.md)

本教程通过仓库内置的两组独立模拟数据，带你走完一次完整的性能排查闭环：

1. 用**帧日志**（`fixtures/pacing.manifest.json`）回答「什么时候发生卡顿」。
2. 用**两份 Chrome Trace 时间线**（`fixtures/tutorial/base.json` 与 `head.json`）回答「哪个 GPU Pass 变慢了」并验证修复效果。

第 1–5 步完全离线运行，无需安装任何显卡厂商工具。教程末尾的[可选章节](#可选从选中调用直接打开-renderdoc-抓包)演示如何将时间线与你自己的 RenderDoc 抓包关联并直接跳转定位。

## 1. 构建并打开帧日志，设置语言与帧率

在图形界面环境下，从仓库根目录使用 Cargo 构建桌面端（需 Rust nightly、C/C++20 编译器，Linux 还需桌面开发库）并打开帧时间示例：

```sh
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/pacing.manifest.json
```

*Linux 上使用 Nix？* 可先执行 `nix develop --no-write-lock-file` 进入开发环境，再运行上述命令。

> **没有图形环境？** 可用 `cargo build --locked -p insights-cli --no-default-features`（支持稳定版 Rust 1.89+）构建无头命令行版本，保留相同的 `export PATH` 后直接跟做下文各步的 CLI 命令。如果后续运行 `insights gui` 提示子命令不存在，重新执行上面的默认构建即可。

按 `Ctrl+,` 打开**设置**，将**语言**设为「简体中文」，**目标帧率**设为 **60**。修改会立即生效并自动保存，按 `Ctrl+1` 返回时间线。

![设置页的语言选项和目标帧率，选中简体中文和 60 FPS](images/settings.zh-CN.png)

## 2. 找出 3 次周期性卡顿

按 `F` 缩放至完整录制，在右侧**检查器**中点击**分析帧时间和队列**（若检查器已隐藏，按 `Ctrl+I` 打开）。

![帧时间分析结果，右侧列出第 112、108、104 帧及各自与对照帧的差异](images/pacing.zh-CN.png)

顶部帧条共有 **14 帧**。最左侧的第 100 帧耗时 32 ms，被清单标记为预热帧，因此统计只纳入其余 **13 帧**。在 60 FPS 目标下，单帧预算约为 16.67 ms，超出预算的第 **104**、**108**、**112** 帧恰好每隔 4 帧出现一次。

点击 **#112 · 28.50 ms** 聚焦最慢的有效帧，检查器会自动选取附近的正常帧（**第 109 帧**）作为对照：

| 指标 | 第 109 帧 | 第 112 帧 | 变化 |
| --- | ---: | ---: | ---: |
| 帧时间 | 12.00 ms | 28.50 ms | +16.50 ms |
| DrawCalls | 91 | 209 | +118 |
| GpuClock | 1700 MHz | 1280 MHz | −420 MHz |

绘制调用数明显上升、同时 GPU 频率下降，这两条线索都值得深入排查；不过单凭帧日志还不足以直接断定根因。

你会注意到时间线显示 0 条事件轨道、标记汇总也为空：这是因为 [pacing.manifest.json](../fixtures/pacing.manifest.json) 只是为 [frames.csv](../fixtures/frames.csv) 补充了列映射、单位和预热帧数，而帧日志只记录逐帧指标，不包含 Pass 级时间片。关于清单配置细节，请参阅 [Workbench Guide](guide.md#import-formats-and-source-filters)。

也可以在终端运行相同的分析（关闭窗口后运行，或在另一个已设置 `PATH` 的终端中执行）：

```sh
insights analyze fixtures/pacing.manifest.json --fps 60 --lang zh-CN
```

## 3. 在时间线上定位一次 GPU Pass

按 `Ctrl+O` 打开 [base.json](../fixtures/tutorial/base.json)，或直接通过终端启动。这是一组独立的 3 帧 Chrome Trace 教学数据，与上文的第 112 帧无关。

```sh
insights gui fixtures/tutorial/base.json
```

按 `F` 显示全程，然后在 GPU 轨道上点击中间的 **GBuffer (10.00 ms)** 时间片；也可以按 `Ctrl+F` 搜索 `GBuffer`，并用 `F3` 逐个跳转匹配项。

![选中第 71 帧里耗时 10 ms 的 GBuffer，检查器显示 Graphics Queue 和 Pass 编号 2](images/pass.zh-CN.png)

右侧「本次调用」显示耗时 **10.00 ms**，下方标记汇总显示共调用 **3 次**、平均 **9.00 ms**。按 `Ctrl+Shift+C` 复制当前选中调用的调试上下文，核对内容是否包含第 **71** 帧、`Graphics Queue`、`GBuffer` 以及 Pass 编号 **2**。

### 查看同一帧内的 JFR 事件

[模拟 JFR 导出文件](../fixtures/tutorial/runtime.jfr.json) 与 `base.json` 使用同一个时间零点，所以这里显式指定偏移量为 0。示例无需安装 JDK。

```sh
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
```

1. 在检查器的慢帧列表中点击 **#71**。两条时间线同时高亮 18–38 ms，共 **20 ms**。也可以按住 `Shift` 拖动，测量任意区间。
2. 在「选区内的事件」中点击 **GC pause**。这次 GC 周期持续 **9 ms**，其中暂停 **6 ms**，两者相加会重复计算。
3. 点击 **Thread park**。线程从 35 ms 停驻到 43 ms，检查器显示完整耗时 **8 ms**，其中只有 **3 ms** 落在这一帧内。下方的「汇总」「调用树」「自底向上」会切换到当前录制，按选区内的时间统计。
4. 点击 **demo.Renderer.buildDraws** 查看 19 ms 时采到的调用栈。采样点没有实测耗时。点击复制图标可复制调用栈，按 `Ctrl+Shift+C` 可复制带有原始帧号和共享时间的调试上下文。
5. 点击「选区内的事件」标题旁的复制图标，可复制两个来源的选区摘要。核对线程停驻的完整区间为 35–43 ms，与本帧重叠 3 ms。
6. 按 `Ctrl+F` 搜索 `buildDraws`，全程有 4 个匹配项。点击搜索框左侧的漏斗，将搜索限定在第 71 帧。按 `Enter` 跳到主录制中 18 ms 开始的调用，再按 `F3` 跳到 JFR 中 19 ms 的采样点。两次跳转都保留原来的帧选区。
7. 点击调用栈中的 **demo.Scene.render**，按调用方搜索。搜索范围仍是第 71 帧，这次通过调用栈找到了同一个采样点。按一次 `Esc` 清除搜索，再按一次清除选区。

![第 71 帧的共享时间轴，显示 JFR 的 GC 暂停、线程停驻和采样调用栈](images/sources.zh-CN.png)

排查自己的录制时，先打开 `engine.tracy`，再用 **+** 或 `Ctrl+Alt+O` 添加同一次运行的 `profile.jfr`。读取原始 `.jfr` 需要 [JDK 的 jfr 命令](tools.md#jdk-flight-recorder)。看到「起点对齐 · 未校准」时，先在 Tracy 中选中一个已知事件并点击「固定参考点」，再在 JFR 中选中同一时刻并点击「对齐到参考点」。

两条时间线上的金色竖线标出同一个参考时刻。点击 Tracy 标题栏中的参考时间，可以按当前缩放比例回到该位置。清除参考点会保留已设的偏移量和帧选区。也可以点击毫秒偏移量直接输入数值，正数向后移，负数向前移。

只有两个来源的 `run_id` 和 `clock_id` 分别相同、都提供 `clock_origin_ns` 和 `clock_error_ns`，且误差之和不超过 1 ms 时，工作台才会自动校准。可参考 [Tracy 和 JFR 双清单示例](capture.md#calibrating-tracy-and-jfr-from-the-same-run)。手动偏移仅在当前会话中生效，重新打开时可用 `--offset-ns` 指定纳秒数。即使时钟已校准，时间重叠也只能提供排查线索，不能单独证明卡顿原因。

如果时钟误差可能改变事件归属，检查器会分别提示有多少区间或采样点可能移入、移出选区。选中具体事件可查看它是否受影响。统计和搜索仍采用当前偏移量。一次[实录验证](validation.md#live-capture-check-on-linux)中，某个采样点离帧起点只有 7.314 微秒，改用近似参考点就会把它划到帧外。

## 4. 对比修改前后的两份录制

若窗口仍开着 `base.json`，直接按 `Ctrl+Shift+O` 选择 [head.json](../fixtures/tutorial/head.json)；也可以关闭窗口后从终端一次性打开双录制对比：

```sh
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

在下方**回归分析**中保持**均值**，点击 **GPU / GBuffer** 行（窗口较窄时可在**筛选路径…**中输入 `GBuffer`）。

![GBuffer 的代表调用分别位于第 72 和 92 帧，两侧从调用起点对齐](images/compare.zh-CN.png)

| 检查项 | 基准（`base.json`） | 对比（`head.json`） |
| --- | ---: | ---: |
| GBuffer 调用次数 | 3 | 3 |
| 单次调用平均耗时 | 9 ms | 5 ms |
| 代表调用所在帧 | 72 | 92 |
| 平均帧时间 | 19 ms | 15 ms |

调用次数保持不变，单次平均耗时下降了 **4 ms**。点击回归表中的某一行时，工作台会在两份录制中分别选取耗时最接近当前统计值的代表调用并按起点对齐，因此上下两条时间线分别聚焦第 72 帧和第 92 帧。将统计维度切到 **P95**，可以看到 10 ms 与 6 ms 的对比。

若想在切换回归条目时保留这两次调用的对齐位置，依次点击「设为基准锚点」和「设为对比锚点」。点击对比工具栏中的图钉可回到金色参考线所在的时刻。点击「自动」可恢复按代表调用对齐。多源工作区里的参考点不受影响。

> 每侧仅含 3 帧数据，仅用于熟悉工作台交互；真实设备的性能结论需要采集更大样本。

命令行中可执行等价的对比（完整参数见 [CLI Reference](cli.md#compare)）：

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu --lang zh-CN
```

## 5. 导出离线 HTML 报告

生成可离线分享的单文件报告，队友直接用浏览器即可交互查看：

```sh
insights analyze fixtures/pacing.manifest.json --format html --lang zh-CN -o target/pacing.html
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format html --lang zh-CN -o target/comparison.html
```

用浏览器打开 `target/pacing.html`。图表已自动排除预热帧；点击最右侧的橙色柱，即可展开第 112 帧的对照指标与计数器变化。打开 `target/comparison.html` 则可查看 GBuffer 的对比详情。对外分享前，请检查报告中的元数据、标记路径及可能嵌入的抓包缩略图。

![浏览器中的独立 HTML 报告，显示 13 帧中的 3 个峰值和第 112 帧的计数器变化](images/report.zh-CN.png)

命令行输出和 HTML 报告支持 `--lang en` / `--lang zh-CN` / `--lang system`，自动化脚本请使用 `--format json`（详见 [CLI Reference](cli.md)）。

## 可选：从选中调用直接打开 RenderDoc 抓包

本节需要你自备可信的 `.rdc` 抓包。以下截图基于 Linux 上的 RenderDoc 1.47 与一份真实 `vkcube` 抓包（搭配单次绘制的重放计时时间线）；仓库自带的 `base.json` 和 `head.json` 不含 `.rdc` 文件。

> **直接打开 `.rdc` 自动重放：** 你也可以直接把单个 `.rdc` 作为主文件拖入 Echo Insights。只要本机具备 RenderDoc 重放环境（无头 Python `renderdoc` 模块或已安装的 `qrenderdoc`），Echo 就会在隔离进程中提取完整的 Pass/Draw 树、GPU 耗时、通用计数器与精确 EID 并写入本地缓存，选中任意调用即可直接 `Ctrl+Enter` 跳转，无需手动绑定。缺少重放环境、或 `.rdc` 作为清单附件关联时，Echo 仅读取文件头和缩略图。请仅对可信文件执行重放。

### 首次关联

1. 按 `Ctrl+,` 打开**设置 → 外部工具**，确认已检测到 **RenderDoc**。若未检测到，点击**选择…**指定 `qrenderdoc`（或 `qrenderdoc.exe`），再点击**重新扫描**。（`renderdoccmd` 是命令行采集程序，查看抓包必须使用图形界面程序。）
2. 将同一次录制的时间线与 `.rdc` 抓包放入同一目录，把**整个目录**拖入工作台，并在检查器中点击**保存清单**（已有清单可直接打开）。
3. 在帧条上选中目标帧，或在 GPU 轨道上点选具体 Pass，然后按 `Ctrl+Enter`。尚未绑定时，检查器会展开目录内可用的抓包——在对应文件下点击**绑定帧…**或**绑定 Pass…**。
4. 如需精确跳转到某个动作，先在 RenderDoc 的 Event Browser 中核对目标动作号，填入 **RenderDoc EID（可选）** 后点击**保存绑定**；不确定时可留空。下图中帧号 **253** 和动作号 **11** 均来自该份 `cube.rdc`，二者不可混用。

![选择第 253 帧的 vkCmdDraw，右侧在 cube.rdc 下填写已核对的 EID 11，准备保存绑定](images/bind.zh-CN.png)

### 再次打开

重新选中已绑定的调用，按 `Ctrl+Enter` 或点击检查器中的 **RenderDoc · 定位 EID 11**。若多个文件同时匹配，在检查器中点选需要打开的那一份；在对比视图中，快捷键作用于当前操作的一侧。

![Echo 右侧检查器显示关联的 cube.rdc 和 RenderDoc 定位按钮，左下角确认已选中 EID 11](images/launch.zh-CN.png)

RenderDoc 会打开原始 `.rdc` 文件。核对左侧 Event Browser 中选中的 `vkCmdDraw(36, 1)` 以及右侧 Texture Viewer 的输出。Echo 只有在收到 RenderDoc 对加载文件与选中事件的双向确认后，才会显示「RenderDoc 已选中 EID 11」。

![由 Echo 拉起的 RenderDoc，Event Browser 选中第 11 号动作，Texture Viewer 显示绘制出的立方体](images/renderdoc.png)

- **未绑定 EID 时：** 点击**用 RenderDoc 打开**会直接打开原文件并复制调试上下文；若事件定位未获确认，可改点**打开并复制**手动查找。
- **其他原厂查看器：** Tracy、RGP、PIX、Nsight Systems、Nsight Graphics 和 Unreal Insights 会打开对应的原生文件并复制调试上下文；CSV、SQLite 等计时导出文件留在 Echo 中查看（详见 [Supported Formats and Tools](tools.md#opening-native-viewers)）。
- **排查无法打开：** 先查看检查器中的文件、工具与平台状态提示，或运行 `insights links 目录 --format json` 核对路径、帧号与候选数量。切换时间线选中项后，Echo 绝不会沿用无关的 EID。

## 下一步

- 在 [Workbench Guide](guide.md) 中查阅全部快捷键、统计口径与双录制对比技巧。
- 在 [CLI Reference](cli.md) 中查看所有命令行子命令、选项与环境变量。
- 在 [Supported Formats and Tools](tools.md) 中挑选适合你项目的输入格式，或按 [Engine Integration](capture.md) 接入自研引擎的 Chrome Trace JSON 输出。
