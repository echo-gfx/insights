# 数据验证与复现

[首页](../README.zh-CN.md) · [图文入门](getting-started.zh-CN.md) · [工作台手册](guide.zh-CN.md) · [支持的工具](tools.zh-CN.md)

下列验证使用 Linux / WSL 和 Nix 开发环境。先用仓库内的教学数据检查界面、命令和统计口径。公开抓包、原厂程序和真实设备的验证范围分别列出。

## 教学数据与界面

```sh
cargo test --locked -p insights-i18n
cargo test --locked -p insights-cli --no-default-features
cargo test --locked -p insights-ui --all-features
```

- [命令行测试](../crates/insights-cli/tests/cli.rs)核对两种语言下的 JSON、中文统计、HTML 语言标记和教程数值。帧表排除预热后为 13 帧，3 帧超预算。对比示例中，GBuffer 的每次平均耗时从 9 ms 降至 5 ms。
- [桌面测试](../crates/insights-ui/src/workspace/docking.rs)检查切换语言后能返回已加载的录制、英文命令仍可搜索，未绑定和多目标时打开检查器。翻译维护在[简体中文词条](../crates/insights-i18n/src/zh_cn.rs)和[离线报告界面](../crates/insights-cli/src/report.js)中。新增文案时只翻译展示文本，保留文件路径、用户标记和 JSON 字段。
- 教程截图来自 Xvfb、Mesa llvmpipe 下运行的桌面程序和 Chromium 打开的离线 HTML。用 `insights dev gui --slices 100000 --frames 120` 可另行检查密集时间线，查询基准可执行 `cargo bench --locked -p insights-query --bench timeline`。

## 公开抓包

```sh
nix develop --no-write-lock-file
cargo build --locked -p insights-cli --no-default-features
export PATH="$PWD/target/debug:$PATH"
scripts/check-captures.sh
insights summary fixtures/presentmon.manifest.json --format json
insights summary fixtures/vkcube.manifest.json --format json
```

[验证脚本](../scripts/check-captures.sh) 将 6 份文件下载到 `target/real-traces`，每次检查 SHA-256。普通测试跳过该网络依赖。[外部样本测试](../crates/insights-query/tests/public_traces.rs) 校验以下数值。

| 输入 | 对照口径 | 结果 |
| --- | --- | --- |
| Perfetto GPU Render Stages | 以 `vkcube-render0-` 过滤，和 Trace Processor v60.0 的 `gpu_slice` 及 `track` 表核对 | 6 条轨道、3,220 个切片、459 帧。帧时总和 7,667,943,691 ns，P95 为 18,755,364 ns，最大 35,013,802 ns |
| [PresentMon Gold](https://github.com/GameTechDev/PresentMon/tree/02aa0982242107ff8241bf05e814ffea397663be/Tests/Gold) 的 test_case_0、v1、v2 | 选择 PID 10792，按每份文件的帧时间列独立统计有效间隔 | 依次为 18、19、18 帧，P95 依次为 16.8808、16.8808、16.7508 ms |
| [OpenRGP 样本](https://github.com/FireBurn/OpenRGP/tree/HEAD/test/data)中的 gfx12_decode 和 rdna2_vkcube | 校验设备和首个队列区间。在没有帧边界时保留空帧表 | GFX1201 为 30,400 ns，NAVI22 为 84,400 ns。只验证这两份文件的队列子集 |

Perfetto 全文件有两个应用复用队列编号。自动预览展示 `vulkan_samples` 的 1,604 帧，其他轨道仍在会话内。PresentMon 文件有 10 路数据，按行数自动选中的进程是桌面合成器。两种情况下 `compare` 都会提示多路预览，需先筛选目标再解释差异。Perfetto 官方处理器对全文件另报告 11 个部分重叠的完整事件被丢弃。表格中的一致性结论限定在所选应用和列出的统计量。

可用以下 SQL 在 Trace Processor 上复算 vkcube 帧时。P95 采用最近秩，按帧时排序后取第 437 项。

```sql
WITH frames AS (
  SELECT s.dur, ROW_NUMBER() OVER (ORDER BY s.dur) AS pos, COUNT(*) OVER () AS n
  FROM gpu_slice s JOIN track t ON s.track_id = t.id
  WHERE t.name = 'vkcube-render0-01-frame'
)
SELECT COUNT(*), SUM(dur),
       MAX(CASE WHEN pos = (95 * n + 99) / 100 THEN dur END) AS p95,
       MAX(dur)
FROM frames;
```

## 真实生产端

[check-live.sh](../scripts/check-live.sh) 使用本地工具，不负责下载或安装。两个模式会分别重建 CLI，执行 Tracy 复测时保持 `tracy` 功能启用。

| 命令 | 前置条件 | 实测结果 |
| --- | --- | --- |
| `scripts/check-live.sh tracy` | TRACY_SRC 指向 [Tracy v0.11.1](https://github.com/wolfpld/tracy/tree/v0.11.1) 源码，PATH 中有同版 tracy-capture 和 tracy-csvexport。需要 C++20 编译器，使用本机端口 42723 | 真实客户端写入 120 个 FrameMark 和 120 个 Draw units 区域。原生读取器与官方逐次导出 CSV 的标记统计完全一致。帧边界排除初始化、按需采集的空缺和没有结束边界的连续尾帧 |
| `scripts/check-live.sh mangohud` | Linux、X11、Vulkan 驱动、支持示例参数的 vkcube 和 MangoHud，输出路径不含逗号 | Xvfb、Mesa llvmpipe 和 [MangoHud 0.8.4](https://github.com/flightlessmango/MangoHud/blob/v0.8.4/src/overlay.cpp) 环境中，最近一次日志有 4,390 帧。独立读取 CSV 复算帧数和 P95 一致 |

MangoHud 在该版本启用 `no_display` 会阻止自动日志开始。配方使用透明叠加层和逐帧日志，启动前的帧不进入文件，行数随运行速度变化。软件渲染只验证采集、导入和计算，不能推断真实显卡的速度、温度或功耗。

## 事件定位和关联

- 在 Linux、Xvfb 和 Mesa llvmpipe 上，用 RenderDoc 1.47 的 `renderdoccmd` 抓取运行中的 `vkcube`。在 qrenderdoc 中加载该 RDC，脚本确认了动作 11，拒绝了无对应动作的 2 和 1234567。该版本允许回读某些无效的选择号，因此先用 `GetAction` 核对动作，再核对 `CurSelectedEvent` 和 `CurEvent`。
- [工具拉起教程](getting-started.zh-CN.md#选中帧或-pass-后打开对应抓包)使用另一份本地 `vkcube` 抓包。取 RenderDoc 帧号 253 和动作 11 的 `EventGPUDuration`，将这一次重放结果写成单事件 Chrome Trace，起点设为 0，标注 `capture_mode: replay` 和 `args.frame_id`。选中 `vkCmdDraw`，手工绑定同一文件里的 EID 11。通过 `Ctrl+Enter` 和检查器按钮分别拉起 qrenderdoc，确认它选中 `vkCmdDraw(36, 1)`。该时间线只含一次重放调用，不含完整帧边界。教程只提交截图。
- 双录制联动测试使用测试时间线、手工关联的清单和真实 RDC。在 Echo 主时间线按 `Ctrl+Enter`，确认 RenderDoc 选中 Draw 11 并展示纹理。另在对比页编辑 Base 绑定，输入 0 或取消时清单保持原样。保存有效事件号后，用 `links --format json` 复查帧、队列、Pass ID、调用序号和事件号，Head 未改变。测试验证了事件交接，未验证同一引擎多工具同步采集。复现时需使用自己文件中的实际动作号，操作见[使用指南](guide.zh-CN.md)。
- [接口测试](../scripts/check-replay.py) 用替身验证事件查询进程清理、文件不匹配、动作不存在或不匹配、选择未获确认等情况。清单测试覆盖 schema v1、主文件与附件分离、保留扩展字段和跨运行限制。桌面测试检查 Base 与 Head 复制各自的事件号，并保留原有视口。

## 确定性样本和设备边界

```sh
cargo fmt --all -- --check
cargo test --locked --workspace --all-targets --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
scripts/check-engine.sh
```

- [引擎验证脚本](../scripts/check-engine.sh) 编译并调用真实 C ABI，独立采集两次。每次去除 20 帧预热后保留 160 帧。识别 70、110、150 三个周期性尖峰，核对提交延迟、资源分配、按路径比较、离线报告和主文件不出现在 `links` 列表。示例程序指定事件时间，`--frame` 仅传递请求。
- PIX 和 Nsight Systems 的时间线读取使用测试数据库。PIX、Nsight、Unreal Insights 等查看器的文件分发有自动化测试，尚未在相应原厂 UI 内逐一验收。未在 Windows 实测桌面、ETW 实时采集、WinPixEventRuntime 或 PixStorage.dll，未在独显上验收 NVIDIA / AMD 厂商程序或 RenderDoc 重放。
