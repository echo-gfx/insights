# Echo Insights

[English](README.md) · [图文入门](docs/getting-started.zh-CN.md) · [拉起原厂工具](docs/getting-started.zh-CN.md#选中帧或-pass-后打开对应抓包) · [工作台手册](docs/guide.zh-CN.md) · [工具支持](docs/tools.zh-CN.md)

Echo Insights 是面向渲染和引擎开发者的本地图形调试工作台。先从帧时间找到卡顿，再选中一次 GPU Pass，把帧号、队列和标记路径带到原厂工具中检查，最后用两份录制复查修复效果。

![在 Echo Insights 中对齐两次 GBuffer 调用并比较耗时](docs/images/compare.zh-CN.png)

## 用仓库里的示例试一次

在 Linux 图形会话中，从仓库根目录进入 [Nix 开发环境](flake.nix)，再依次执行构建和启动命令。示例使用模拟数据，无需安装显卡厂商的分析工具。

```sh
nix develop --no-write-lock-file
cargo build --locked -p insights-cli
export PATH="$PWD/target/debug:$PATH"
insights gui fixtures/tutorial/base.json --compare fixtures/tutorial/head.json
```

点击下方「回归分析」中的 **GBuffer**。两条时间线会按代表调用的起点对齐。右侧显示两次录制各调用 3 次，平均每次从 **9 ms 降到 5 ms**。[图文教程](docs/getting-started.zh-CN.md)还会带你查找周期性卡顿、复制调试上下文并导出报告。

按 `Ctrl+,`，在 **Language / 语言** 里选择「跟随系统」、English 或简体中文。命令行默认输出英文，可加 `--lang zh-CN` 或 `--lang system`。运行 `insights --lang zh-CN --help` 查看中文命令说明。标记路径、事件号和 JSON 数据保持原样。

## 从自己的数据开始

| 手头的数据 | 第一步 |
| --- | --- |
| PresentMon、MangoHud 或引擎帧日志 | `insights analyze PATH --fps 60 --lang zh-CN`，对照正常帧查看计数器变化 |
| Perfetto 或 Chrome Trace 时间线 | `insights gui PATH`，按 `Ctrl+F` 搜索，点选时间片后按 `Ctrl+Shift+C` 复制调试上下文 |
| 时间线和原厂抓包 | 打开目录并保存清单，把附件绑定到帧或 Pass。仅有一个关联目标时按 `Ctrl+Enter` 打开 |
| 修改前后的两份录制 | `insights compare BASE HEAD --domain gpu`，或用 `insights compare BASE HEAD --format html -o comparison.html --lang zh-CN` 分享结果 |

用 `insights doctor --lang zh-CN` 检查本机工具与 RenderDoc 重放后端。直接打开 `.rdc` 时，Echo 会优先通过无头 RenderDoc Python 模块或已安装的 `qrenderdoc` 重放提取 Pass/Draw GPU 耗时、通用计数器与精确 EID 并本地缓存，选中任意调用即可直接 `Ctrl+Enter` 在 `qrenderdoc` 中定位；其他查看器使用带工具名的打开按钮，同时复制调试上下文。只在可信文件上执行重放。

## 构建与参考

- 只用命令行时，执行 `cargo build --locked -p insights-cli --no-default-features`。[CI 配置](.github/workflows/ci.yml)列出了 Ubuntu 桌面构建依赖和 Linux、Windows 命令行测试。
- 默认内置 Perfetto、Chrome Trace、帧日志、计时 CSV、Tracy（0.9.0–0.11.1）、RGP 队列计时、Nsight Systems / PIX Timing SQLite 与 RenderDoc `.rdc` 读取器（支持本机 RenderDoc 重放与缓存，不可重放时降级为文件头和缩略图）。构建原生读取器需要 C/C++20 工具链。
- [工作台手册](docs/guide.zh-CN.md)介绍快捷键、统计口径、清单和绑定。[工具支持](docs/tools.zh-CN.md)列出不同格式能读取什么，以及哪些操作要回到原厂工具完成。
- [引擎接入与事件查询](docs/capture.zh-CN.md)说明自定义引擎的 Chrome Trace JSON 扩展字段约定和 RenderDoc 无头事件查询。[验证记录](docs/validation.zh-CN.md)列出可复现的测试和设备覆盖范围。[产品边界](docs/PLAN.md)说明项目定位。

## 许可证

Echo Insights 采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可证，可任选其一。[随仓库分发的第三方代码](third_party/README.md)沿用各自的上游许可证。
