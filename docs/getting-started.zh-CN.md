# 从卡顿帧到一次 GPU 调用

[返回首页](../README.zh-CN.md) · [English](getting-started.md) · [工作台手册](guide.zh-CN.md)

这次练习用两组独立的模拟数据。先用帧日志回答「什么时候卡」，再用两份带标记的时间线回答「哪次调用耗时发生了变化」。两组数据都在仓库里。只有[打开对应抓包](#选中帧或-pass-后打开对应抓包)这一步需要自备抓包和查看器，可以跳过。

## 1. 打开帧日志，选择语言

下面的命令在 Linux 图形会话中验证过。从仓库根目录启动 [Nix 开发环境](../flake.nix)。进入新 shell 后，继续执行后面三行。

```sh
nix develop --no-write-lock-file
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/pacing.manifest.json
```

按 `Ctrl+,` 打开设置，在 **Language / 语言** 中选「简体中文」，把目标帧率设为 **60**。切换立即生效，重启也会保留。按 `Ctrl+1` 回到时间线。

![设置页的语言选项和目标帧率，选中简体中文和 60 FPS](images/settings.zh-CN.png)

> 如果没有图形环境，执行 `cargo build --locked -p insights-cli --no-default-features`，然后用同样的 `export PATH` 命令和下文的命令行步骤。看到 `unrecognized subcommand 'gui'` 时，重新执行上面的默认构建命令。

## 2. 找出 3 次周期性卡顿

在时间线上按 `F` 显示全程。在右侧检查器中点击 **分析帧时间和队列**。如果检查器隐藏了，按 `Ctrl+I` 打开。

![帧时间分析结果，右侧列出第 112、108、104 帧及各自与对照帧的差异](images/pacing.zh-CN.png)

帧条显示 **14 帧**。最左侧的第 100 帧耗时 32 ms，清单将它标为预热。统计只计算后面的 **13 帧**。60 FPS 的单帧预算约为 16.67 ms，超预算的是第 104、108、112 帧，刚好每隔 4 帧出现一次。

点击 **#112 · 28.50 ms** 定位最慢的有效帧。检查器选取第 109 帧作对照。

| 指标 | 第 109 帧 | 第 112 帧 | 变化 |
| --- | ---: | ---: | ---: |
| 帧时间 | 12.00 ms | 28.50 ms | +16.50 ms |
| DrawCalls | 91 | 209 | +118 |
| GpuClock | 1700 MHz | 1280 MHz | −420 MHz |

这两项变化值得进一步检查。单凭帧日志还无法判断是绘制量、频率还是其他因素导致了卡顿。

**清单从哪里来？** [pacing.manifest.json](../fixtures/pacing.manifest.json) 是仓库里手写的教学配置。[frames.csv](../fixtures/frames.csv) 保存原始数值，清单指定列名、时间单位、计数器单位和预热帧数。它们只有逐帧数据，所以界面显示 0 条事件轨道，汇总里也没有 Pass。直接打开 CSV 时会缺少清单给出的预热和列映射信息。

在终端运行同一分析时，可以先关闭窗口。后面的 `gui` 命令也可以换成在窗口里按 `Ctrl+O` 打开文件。

```sh
insights analyze fixtures/pacing.manifest.json --fps 60 --lang zh-CN
```

## 3. 在时间线上选中一次 GBuffer

换到 [base.json](../fixtures/tutorial/base.json)。这是另一组教学数据，含 3 帧 Chrome Trace 事件，和前面的第 112 帧没有关联。

```sh
insights gui fixtures/tutorial/base.json
```

按 `F` 显示全程。在 GPU 轨道点击中间的 **GBuffer (10.00 ms)**，也可以按 `Ctrl+F` 搜索 `GBuffer` 并用 `F3` 逐个跳转。

![选中第 71 帧里耗时 10 ms 的 GBuffer，检查器显示 Graphics Queue 和 Pass 编号 2](images/pass.zh-CN.png)

右侧「本次调用」显示 **10.00 ms**，下方汇总显示 3 次调用，平均 **9.00 ms**。按 `Ctrl+Shift+C` 复制调试上下文，核对帧号 **71**、队列 `Graphics Queue`、标记 `GBuffer` 和 Pass 编号 **2**。复制的是选中的这次调用。

## 选中帧或 Pass 后打开对应抓包

这一步需要自己的可信抓包，没有抓包可直接跳到[双录制对比](#4-复查两份录制)。下面的截图使用 Linux 上的 RenderDoc 1.47 和一份真实 `vkcube` 抓包，时间线来自这份文件的单次绘制重放计时。仓库里的 `base.json` 和 `head.json` 不包含这份抓包。

### 首次关联

1. 按 `Ctrl+,`，在「外部工具」确认 RenderDoc 已检测到。若未检测到，点「选择…」指定 `qrenderdoc` 或 `qrenderdoc.exe`，再点「重新扫描」。`renderdoccmd` 是采集程序，查看抓包需要图形界面程序。
2. 把同次录制的时间线和 `.rdc` 放入一个目录，拖入 **整个目录**，在检查器点「保存清单」。已有清单可直接打开。也可以直接打开 `.rdc`：本机有 RenderDoc 重放环境时会自动提取 Pass/Draw 树、GPU 耗时、通用计数器与精确 EID（无重放环境时降级为文件头和缩略图）。
3. 在帧条选一帧，或在 GPU 轨道点选一次具体调用。按 `Ctrl+Enter`，尚未关联的抓包会在检查器展开。找到对应文件，点击「绑定帧…」或「绑定 Pass…」。
4. 如需精确跳转，先在 RenderDoc 的 Event Browser 核对目标动作，填入它的 EID，再点「保存绑定」。不确定时留空。图中的帧号 **253** 和动作号 **11** 都属于这份 `cube.rdc`，二者不可互换。

![选择第 253 帧的 vkCmdDraw，右侧在 cube.rdc 下填写已核对的 EID 11，准备保存绑定](images/bind.zh-CN.png)

### 再次打开

在时间线上选回这次调用，按 **Ctrl+Enter**，或点击右侧 **RenderDoc · 定位 EID 11**。快捷键作用于当前操作的一侧。多个文件同时匹配时，检查器会显示候选，点击想打开的那一份。

![Echo 右侧检查器显示关联的 cube.rdc 和 RenderDoc 定位按钮，左下角确认已选中 EID 11](images/launch.zh-CN.png)

RenderDoc 会打开原始文件。核对左侧 Event Browser 中选中的 `vkCmdDraw(36, 1)` 和右侧纹理。只有收到 RenderDoc 对文件和事件的确认后，Echo 才显示「RenderDoc 已选中 EID 11」。

![由 Echo 拉起的 RenderDoc，Event Browser 选中第 11 号动作，Texture Viewer 显示绘制出的立方体](images/renderdoc.png)

- **未绑定事件号**时，点「用 RenderDoc 打开」会打开原文件并复制上下文。事件定位未确认时可改点「打开并复制」手动查找。
- **其他查看器**按原生文件类型选择。Tracy、RGP、PIX、Nsight 和 Unreal Insights 可打开对应文件并复制上下文。CSV 和 SQLite 等计时导出留在 Echo 中查看。详见[支持的文件与查看器](tools.zh-CN.md#从选中项打开查看器)。
- **无法打开**时，先看检查器里的文件、工具和平台提示。用 `insights links 录制目录 --format json` 核对文件是否存在、帧号及匹配数量。更换调用后不会沿用无关的 EID。

## 4. 复查两份录制

关闭示例窗口后运行下方命令。若仍在 `base.json` 的窗口中，可按 `Ctrl+Shift+O` 选择 [head.json](../fixtures/tutorial/head.json)。

```sh
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

在下方「回归分析」里保持 **均值**，点击 **GPU / GBuffer** 行。窗口较小时可在「筛选路径」中输入 `GBuffer`。

![GBuffer 的代表调用分别位于第 72 和 92 帧，两侧从调用起点对齐](images/compare.zh-CN.png)

| 检查项 | 基准 base.json | 对比 head.json |
| --- | ---: | ---: |
| GBuffer 调用次数 | 3 | 3 |
| 每次调用平均耗时 | 9 ms | 5 ms |
| 代表调用所在帧 | 72 | 92 |
| 平均帧时间 | 19 ms | 15 ms |

**每次调用平均少了 4 ms，调用次数相同。** 点击表格行时，工作台会在两侧分别选择耗时最接近均值的调用，因此这里选中的是第 72 和 92 帧。切换到 P95，可看到 10 ms 和 6 ms。每侧只有 3 帧，适合练习操作，无法据此评估真实设备上的长期表现。

```sh
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --domain gpu --lang zh-CN
```

## 5. 导出可离线阅读的报告

```sh
insights analyze fixtures/pacing.manifest.json --format html --lang zh-CN -o target/pacing.html
insights compare fixtures/tutorial/base.json fixtures/tutorial/head.json --format html --lang zh-CN -o target/comparison.html
```

用浏览器打开 `target/pacing.html`。这里的图已经排除了预热帧。点击最右侧的橙色柱，会展开第 112 帧的对照数据。打开 `target/comparison.html` 可以复查 GBuffer 的差异。分享前检查元数据、标记路径和可能嵌入的抓包缩略图。

![浏览器中的独立 HTML 报告，显示 13 帧中的 3 个峰值和第 112 帧的计数器变化](images/report.zh-CN.png)

接下来可以按[工具支持表](tools.zh-CN.md)选择自己的输入格式，或阅读[引擎接入与事件查询](capture.zh-CN.md)了解自定义引擎 JSON 字段约定。
