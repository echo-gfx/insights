# Echo Insights

[English](README.md) · [图文入门](docs/getting-started.zh-CN.md) · [Workbench Guide](docs/guide.md) · [CLI Reference](docs/cli.md) · [Formats & Tools](docs/tools.md)

Echo Insights 是面向渲染与引擎开发者的本地图形调试工作台。它帮助你串联完整的排查链路：先从帧时间定位卡顿，再在时间线上选中目标 GPU Pass，带着帧号、队列和标记路径跳转至原厂图形调试器，最后通过双录制对比验证优化效果。

![在 Echo Insights 中对齐两次 GBuffer 调用并对比耗时](docs/images/compare.zh-CN.png)

## 快速上手

使用仓库自带的模拟数据即可构建并体验双录制对比，无需安装任何显卡厂商工具。

> **环境要求：** 构建桌面端需要 **Rust nightly**、**C/C++20 编译器**（用于内置 Tracy / RGP 原生读取器），Linux 还需图形界面开发库（依赖清单见 [`.github/actions/setup-linux-deps`](.github/actions/setup-linux-deps/action.yml)）。若只需无头命令行工具（支持 Linux 与 Windows 稳定版 Rust 1.89+），请参阅下方[构建选项](#构建选项)。

```sh
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

打开后，点击下方「回归分析」中的 **GBuffer** 行。两条时间线会自动按各自代表调用的起点对齐，右侧检查器会显示两次录制各调用 3 次，单次平均耗时从 **9 ms 降至 5 ms**。完整操作请参考[图文入门教程](docs/getting-started.zh-CN.md)，涵盖周期性卡顿分析、复制调试上下文以及关联真实的 RenderDoc 抓包。

排查**同一次运行**的慢帧时，先打开帧时间线，按 `Ctrl+Alt+O` 添加其他录制。可以先试试[免装 JDK 的示例](docs/getting-started.zh-CN.md#查看同一帧内的-jfr-事件)，点选第 **71** 帧，查看 6 ms 的 GC 暂停、采样堆栈和与本帧重叠 3 ms 的线程停驻。

```sh
insights gui fixtures/tutorial/base.json --add-source fixtures/tutorial/runtime.jfr.json --offset-ns 0
```

*Linux 上使用 Nix？* 可先进入仓库提供的可复现[开发环境](flake.nix)，再执行上述 Cargo 命令：

```sh
nix develop --no-write-lock-file
```

### 界面与命令行语言

桌面端默认跟随系统语言，可在 **设置 → 常规 → 语言**（`Ctrl+,`）中随时切换「跟随系统」、English 或简体中文。命令行输出默认使用英文，可通过 `--lang zh-CN` 或 `--lang system` 切换（包括 `--lang zh-CN --help`）。JSON 字段名、标记路径与事件号始终保持原样。

## 从自己的数据开始

| 手头的数据 | 推荐起步方式 |
| --- | --- |
| 实时 Tracy 与 JVM JFR | 运行 `insights gui --tracy 127.0.0.1:8086 --jfr-pid PID`。Tracy 目标需启用 `TRACY_ON_DEMAND`，JFR Attach 需要本机 JDK 17+。 |
| PresentMon、MangoHud 或引擎导出的帧日志 | 运行 `insights analyze PATH --fps 60 --lang zh-CN`，定位超预算帧并对照正常帧查看计数器变化。 |
| 同一次运行的 Tracy 和 JFR | 运行 `insights gui engine.tracy --add-source profile.jfr`。若显示「未校准」，先[对齐两边的同一时刻](docs/getting-started.zh-CN.md#查看同一帧内的-jfr-事件)，再选中慢帧。 |
| JVM 应用的 JFR 录制 | 确保 JDK `jfr` 命令可用后运行 `insights gui PATH`，在时间线上查看 GC、等待、锁、I/O、CPU 负载计数器和采样堆栈。 |
| Perfetto、Chrome Trace、Tracy、RGP 或 SQLite 时间线 | 运行 `insights gui PATH`，用 `Ctrl+F` 搜索并点选时间片，按 `Ctrl+Shift+C` 复制调试上下文。 |
| 时间线与原厂抓包（`.rdc`、`.rgp`、`.tracy` 等） | 在工作台中打开所在目录并点击「保存清单」，将抓包绑定到目标帧或 Pass；唯一匹配时按 `Ctrl+Enter` 直接拉起查看器。 |
| 修改前后的两份录制 | 运行 `insights compare BASE HEAD --domain gpu --lang zh-CN`。 |

也可以让工作台启动目标并同时连接 Tracy。目标是 JVM 时默认 Attach JFR，原生目标则加 `--no-jfr`。

```sh
insights gui --tracy 127.0.0.1:8086 --launch ./game --target-arg=--profile --no-jfr
```

实时来源会出现在同一工作台中。时钟无法可靠校准时，可在两条时间线上固定并对齐同一个事件。点击工具栏的停止按钮可结束实时采集。

运行 `insights doctor --lang zh-CN` 可检查内置读取器、本机已检测到的外部查看器以及 RenderDoc 重放后端。直接打开主 `.rdc` 文件时，Echo 会在隔离进程中调用本机 RenderDoc 重放（优先无头 Python `renderdoc` 模块，回退已安装的 `qrenderdoc`）并缓存 Pass 耗时、通用计数器与精确 EID，选中任意调用后按 `Ctrl+Enter` 即可直接在 `qrenderdoc` 中定位。作为清单附件关联的 `.rdc` 仅执行快速文件头扫描，不会自动重放。请仅对可信文件执行重放或打开操作。

## 构建选项

- **Windows x64 安装包**：将 [NSIS 3](https://nsis.sourceforge.io/Download) 安装到默认位置，或将 `makensis.exe` 所在目录加入 `PATH`。在仓库根目录打开 PowerShell，运行
  ```powershell
  .\scripts\build-windows-installer.ps1
  ```
  脚本会构建桌面版并生成 `target\release\setup.exe`。安装程序需要管理员权限，默认安装到 `%ProgramFiles%\Echo Insights`，供所有用户使用。安装后可从开始菜单启动，在 Windows 设置中卸载。
- **无头命令行构建（Linux / Windows，稳定版 Rust 1.89+）：**
  ```sh
  cargo build --locked -p insights-cli --no-default-features
  ```
- **内置读取器：** 支持 Perfetto（官方 `trace_processor_shell` + SQLite 缓存）、Chrome Trace、CSV/JSON 帧日志与计时导出、JFR（JDK `jfr print --json` 导出 + 缓存）、Windows PresentMon `.etl`（`PresentMon` CLI 自动转换 + 缓存）、Tracy（0.11.0–0.15.1 原生读取 + `tracy-csvexport` 透明回退）、AMD RGP 队列计时、Nsight Systems（SQLite 及 `nsys` 自动转换 `.nsys-rep`）、可选 Nsight Graphics `.ngfx-gputrace`（子进程隔离 `ngfx-trace`）、Unreal `.utrace`（`UnrealInsights` 自动导出）、PIX Timing/GPU 抓包（子进程隔离的 `PixStorage.dll` / `pixtool`）以及 RenderDoc `.rdc`（支持本机重放与磁盘缓存，无重放环境时降级为文件头和缩略图）。JFR 执行采样和分配采样按点事件显示，GC、等待、锁和 I/O 事件按录制区间显示。编译原生读取器需要 C/C++20 工具链；已验证的 Linux / Windows 构建配置见 [CI 工作流](.github/workflows/ci.yml)。

## 文档导航

入门教程提供中英双语，其余深度参考文档统一以英文维护：

- [图文入门](docs/getting-started.zh-CN.md)（[English](docs/getting-started.md)）— 基于仓库内置示例的五步完整演练，另附可选的 RenderDoc 实机关联指南
- [Workbench Guide](docs/guide.md) — 快捷键、面板布局、帧时间与队列指标口径、抓包清单与绑定、对比工作流及导入筛选
- [CLI Reference](docs/cli.md) — 全部命令行子命令、参数选项、输出格式与环境变量速查
- [Supported Formats and Tools](docs/tools.md) — 各格式可提供的证据、外部查看器支持与工程取舍
- [Engine Integration and RenderDoc Event Queries](docs/capture.md) — 自研引擎 Chrome Trace JSON 扩展约定与无头 `insights replay` 查询
- [Validation and Reproduction](docs/validation.md) — 自动化测试、公开抓包对照基准与平台验收边界
- [Product Scope and Boundaries](docs/PLAN.md) — 项目定位与接入验收标准

## 许可证

Echo Insights 采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可证，可任选其一。[随仓库分发的第三方组件](third_party/README.md)保留各自的上游许可证。
