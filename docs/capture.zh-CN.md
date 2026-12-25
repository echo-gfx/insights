# 引擎接入与事件查询

[首页](../README.zh-CN.md) · [工作台手册](guide.zh-CN.md) · [工具支持](tools.zh-CN.md) · [验证记录](validation.zh-CN.md)

Echo Insights 专注分析、对比与查看器桥接，不内置采集编排器或独立 C SDK。已有原厂工具录制（Perfetto、Tracy、RGP、Nsight Systems SQLite、PIX Timing、PresentMon、MangoHud 等）可直接打开；自研引擎只需按下面的 Chrome Trace JSON 扩展约定输出，即可完整获得帧边界、提交延迟、Pass 身份、计数器和资源活动分析。

## Chrome Trace JSON 扩展字段约定

顶层对象支持可选的 `insights` 元数据块，事件放入标准 `traceEvents` 数组（时间戳 `ts` 和时长 `dur` 单位为微秒，且 GPU 队列时间须已校准到同一 CPU 时钟）：

```json
{
  "insights": {
    "run_id": "run-001",
    "scenario": "Street",
    "capture_mode": "normal",
    "frame_source": "engine",
    "warmup_frames": 20
  },
  "traceEvents": [
    { "ph": "M", "name": "thread_name", "pid": 1, "tid": 1, "args": { "name": "Render thread" } },
    { "ph": "M", "name": "thread_name", "pid": 1, "tid": 2, "args": { "name": "Graphics Queue" } },
    { "ph": "X", "pid": 1, "tid": 1, "name": "Frame", "cat": "insights.frame", "ts": 0.0, "dur": 16667.0, "args": { "frame_id": 1, "domain": "cpu" } },
    { "ph": "X", "pid": 1, "tid": 1, "name": "QueueSubmit", "ts": 3.0, "dur": 2.0, "args": { "domain": "cpu", "submit_id": 1, "frame_id": 1 } },
    { "ph": "X", "pid": 1, "tid": 2, "cat": "gpu", "name": "GBuffer", "ts": 10.0, "dur": 5000.0, "args": { "domain": "gpu", "pass_id": 9, "frame_id": 1, "submit_id": 1 } },
    { "ph": "C", "pid": 1, "tid": 1, "name": "DrawCalls", "ts": 0.0, "args": { "value": 420, "unit": "count" } },
    { "ph": "i", "s": "p", "pid": 1, "tid": 1, "name": "Street", "cat": "insights.checkpoint", "ts": 0.0 },
    { "ph": "i", "s": "p", "pid": 1, "tid": 1, "name": "Create", "cat": "insights.resource", "ts": 7.0, "args": { "resource_id": 1, "bytes": 1048576, "created": true } }
  ]
}
```

| 类别 / 字段 | 用途 |
| --- | --- |
| `cat: "insights.frame"` + `args.frame_id` | 定义显式帧边界与稳定帧号 |
| `args.domain` (`"cpu"` / `"gpu"`) | 明确区分 CPU 线程与 GPU 队列轨道 |
| `args.pass_id`、`args.frame_id` | 在多队列和原厂抓包绑定中稳定识别 Pass |
| `args.submit_id` | 关联 CPU 提交与对应 GPU 工作负载，计算提交到执行延迟 |
| `ph: "C"` + `args.value` / `args.unit` | 计数器采样（如 DrawCalls、GPU 频率、显存） |
| `cat: "insights.checkpoint"` | 标记场景阶段，用于按阶段寻找正常对照帧 |
| `cat: "insights.resource"` + `args.bytes` / `created` | 记录资源创建与释放，辅助排查卡顿期分配压力 |

将输出文件与原厂抓包（如 `.rdc`、`.rgp`）放在同一目录，运行 `insights bundle DIR --primary trace.json` 即可生成清单。

## 查询 RenderDoc 抓包事件

无头列出动作树或查询单个动作号（只对可信 `.rdc` 文件执行）：

```sh
insights replay scene.rdc --python /absolute/path/to/python --event 345 -o event.json
```

`replay` 使用能导入匹配版本 `renderdoc` 模块的 Python，也可用 `INSIGHTS_RENDERDOC_PYTHON` 指定解释器。省略 `--event` 可列出全部动作树，查询结束后释放会话。桌面事件定位使用 qrenderdoc 自带的 Python 接口，无需额外设置此解释器；查看 RDC 头信息可直接运行 `insights analyze scene.rdc`。
