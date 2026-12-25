//! Simplified Chinese catalog. Translate presentation text only.

pub(super) fn translate(message: &str) -> &str {
    match message {
        "Workspace" => "工作区",
        "Self-Time Hotspot / Callers" => "自身耗时热点 / 调用者",
        "Calls" => "调用次数",
        "Self Mean" => "平均自身耗时",
        "Self Total" => "自身总耗时",
        "Incl. Total" => "含子项总耗时",
        "Self Share" => "自身占比",
        "No markers match the current filter." => "没有符合筛选条件的标记。",
        "← (root)" => "←（根节点）",
        "Unknown" => "未知",
        "Backend" => "图形 API",
        "Selected marker" => "已选标记",
        "Clear selection (Esc)" => "清除选择 (Esc)",
        "Focus instance" => "定位本次调用",
        "Focus slowest" => "定位最慢调用",
        "Debug context" => "调试上下文",
        "No frames" => "暂无帧",
        "On budget" => "未超预算",
        "Frame budget" => "帧时间预算",
        "avg FPS" => "平均帧率",
        "Avg" => "平均",
        "Min" => "最小",
        "Max" => "最大",
        "Slowest frames" => "最慢的帧",
        "Device" => "设备",
        "Track" => "轨道",
        "Depth" => "深度",
        "Start" => "开始",
        "End" => "结束",
        "Duration" => "耗时",
        "vs Mean" => "相对均值",
        "This instance" => "本次调用",
        "Domain" => "类型",
        "Avg / Frame" => "每帧平均",
        "Incl. Mean" => "平均含子项耗时",
        "Marker summary" => "标记汇总",
        "Debug annotations" => "调试注释",
        "Slice" => "时间片",
        "Flow links" => "关联事件",
        "Observed GPU work" => "已记录的 GPU 工作",
        "0 track gaps" => "无轨道空隙",
        "Analyzing…" => "正在分析…",
        "Analyze frame pacing and queues" => "分析帧时间和队列",
        "Frame pacing" => "帧时间分析",
        "No nearby unaffected reference frame" => "附近没有可用的正常参考帧",
        "Computing statistics…" => "正在统计…",
        "Call Hierarchy" => "调用层级",
        "% of Parent" => "占父项比例",
        "Marker" => "标记",
        "Total" => "总耗时",
        "Self" => "自身耗时",
        "Mean" => "均值",
        "Total / max" => "总耗时 / 最大值",
        "Δ time" => "耗时变化",
        "Base" => "基准",
        "Head" => "对比",
        "Status" => "状态",
        "Δ calls" => "调用变化",
        "Base calls" => "基准调用",
        "Head calls" => "对比调用",
        "Δ mean" => "均值变化",
        "No marker statistics in this range" => "选区内没有标记统计",
        "No matching markers" => "没有匹配的标记",
        "Filter paths…" => "筛选路径…",
        "All domains" => "全部类型",
        "Cycle all domains, GPU, CPU and other tracks" => "在全部、GPU、CPU 和其他轨道间切换",
        "All changes" => "全部变化",
        "Filter by change status" => "按变化状态筛选",
        "Cycle noise threshold · 0%, 1%, 5%, 10%" => "切换变化阈值 · 0%、1%、5%、10%",
        "Show roots" => "显示根节点",
        "Hide roots" => "隐藏根节点",
        "Computing…" => "正在计算…",
        "Fewer columns" => "精简列",
        "+ Columns" => "+ 更多列",
        "Copy" => "复制",
        "Copy the selected row as tab-separated values (Ctrl+C)" => {
            "复制选中行，以制表符分隔 (Ctrl+C)"
        }
        "CNT" => "计数",
        "Measured duration · percentage of the containing frame when available" => {
            "测量时长，以及在可确定所属帧时显示的帧内占比"
        }
        "Click frame to jump · Drag viewport box to pan · Drag empty area to select range" => {
            "点击帧可跳转 · 拖动视窗框可平移 · 拖动空白处可选择范围"
        }
        "Restore all hidden tracks" => "恢复全部隐藏轨道",
        "Gaps" => "空隙",
        "Collapse all nested depths" => "折叠所有嵌套层级",
        "Expand all nested depths" => "展开所有嵌套层级",
        "Zoom out (S / Ctrl+-)" => "缩小 (S / Ctrl+-)",
        "Zoom in (W / Ctrl+=)" => "放大 (W / Ctrl+=)",
        "Fit full range (F / Ctrl+0)" => "显示全部 (F / Ctrl+0)",
        "Process" => "进程",
        "GPU track gap" => "GPU 轨道空隙",
        "Click to zoom" => "点击缩放",
        "Direct" => "直接关联",
        "All flows" => "全部关联",
        "Flows off" => "隐藏关联",
        "Window" => "视窗",
        "Cycle flow lines · Direct / All / Off" => "切换关联线 · 直接关联 / 全部 / 关闭",
        "Gaps ✓" => "空隙 ✓",
        "Toggle GPU track gap highlights" => "切换 GPU 轨道空隙高亮",
        "BASE" => "基准",
        "HEAD" => "对比",
        "Tracks" => "轨道",
        "Synthetic trace" => "模拟录制",
        "Perfetto trace" => "Perfetto 录制",
        "Tracy trace" => "Tracy 录制",
        "RGP trace" => "RGP 录制",
        "RenderDoc capture" => "RenderDoc 抓包",
        "Insights manifest" => "Insights 清单",
        "Frame log" => "帧日志",
        "Auto" => "自动",
        "Open trace…" => "打开录制…",
        "Compare captures" => "对比录制",
        "Choose two traces to compare markers by domain and full path." => {
            "选择两份录制，按类型和完整路径对比标记。"
        }
        "Locating…" => "正在定位…",
        "Manual · locked" => "手动 · 已锁定",
        "Marker start" => "标记起点",
        "Independent" => "独立",
        "Swap Base and Head" => "交换基准和对比录制",
        "Linked" => "已联动",
        "Link" => "联动",
        "Link pan, zoom, cursor and measurements" => "联动平移、缩放、光标和测量",
        "Base ✓" => "基准 ✓",
        "Set Base" => "设为基准锚点",
        "Use the selected Base slice start as time zero" => "将基准录制中所选时间片的起点设为零点",
        "Head ✓" => "对比 ✓",
        "Set Head" => "设为对比锚点",
        "Use the selected Head slice start as time zero" => "将对比录制中所选时间片的起点设为零点",
        "Return to alignment by representative marker" => "恢复按代表性标记对齐",
        "Full captures" => "完整录制",
        "Use range" => "使用选区",
        "Compare selection" => "对比选区",
        "Shift-drag to measure, then compare the shared part of that range" => {
            "按住 Shift 拖动测量，然后对比两侧共同覆盖的部分"
        }
        "Align slowest" => "对齐最慢帧",
        "Align each capture at the start of its own slowest frame after warm-up" => {
            "分别按两份录制中预热后的最慢帧起点对齐"
        }
        "Comparison" => "录制对比",
        "Capture" => "录制",
        "Frames" => "帧数",
        "Select a marker to inspect both captures." => "选择标记以查看两份录制的详情。",
        "Timing" => "耗时统计",
        "Statistics use clipped durations. Instances show full durations." => {
            "统计按选区裁剪，单次调用显示完整耗时。"
        }
        "Row selection finds the closest duration on each side. Frame numbers are local to each capture." => {
            "点击一行可分别定位耗时最接近统计值的调用。帧号仅在各自录制内有效。"
        }
        "Instances" => "具体调用",
        "Frame" => "帧",
        "Offset" => "偏移",
        "Enabled" => "已启用",
        "Disabled" => "已禁用",
        "Dark" => "深色",
        "Light" => "浅色",
        "Apply this theme immediately and on the next launch." => {
            "立即应用并在下次启动时使用此主题。"
        }
        "Sets the frame budget for the reference line and over-budget warnings." => {
            "为参考线和超预算提醒设置每帧的时间预算。"
        }
        "Display durations in the timeline, tables and inspector." => {
            "设置时间线、表格和检查器中的时间单位。"
        }
        "Zoom" => "缩放",
        "Scroll Tracks" => "滚动轨道",
        "Ctrl+scroll always zooms at the cursor." => "Ctrl+滚轮始终以光标为中心缩放。",
        "Show Inspector on launch" => "启动时显示检查器",
        "Show analysis panels on launch" => "启动时显示分析面板",
        "Settings" => "设置",
        "Appearance" => "外观",
        "Theme" => "主题",
        "Timeline" => "时间线",
        "Target FPS" => "目标帧率",
        "Time unit" => "时间单位",
        "Mouse wheel" => "鼠标滚轮",
        "Workbench" => "工作台",
        "Inspector on launch" => "启动时显示检查器",
        "Analysis on launch" => "启动时显示分析面板",
        "Other platform" => "其他平台",
        "Detected" => "已检测到",
        "Not detected" => "未检测到",
        "Viewers" => "查看器",
        "Capture tools" => "采集工具",
        "Exporters" => "导出工具",
        "Choose…" => "选择…",
        "Reset" => "重置",
        "External tools" => "外部工具",
        "Environment variables take priority over chosen paths and PATH." => {
            "环境变量优先于手动选择的路径和 PATH。"
        }
        "Re-scan" => "重新扫描",
        "Tool" => "工具",
        "Executable / variable" => "可执行文件 / 变量",
        "Executable / environment variable" => "可执行文件 / 环境变量",
        "Actions" => "操作",
        "Search commands…" => "搜索命令…",
        "Open comparison…" => "打开对比录制…",
        "Go to workspace" => "前往工作区",
        "Toggle sidebar" => "切换侧栏",
        "Toggle light / dark theme" => "切换浅色 / 深色主题",
        "Open settings" => "打开设置",
        "Open external tools settings" => "打开外部工具设置",
        "Layout" => "布局",
        "Toggle inspector" => "切换检查器",
        "Toggle analysis panels" => "切换分析面板",
        "Reset layout to default" => "恢复默认布局",
        "Focus layout" => "专注布局",
        "Analysis layout" => "分析布局",
        "Compare layout" => "对比布局",
        "Lock / unlock layout" => "锁定 / 解锁布局",
        "Show timeline" => "显示时间线",
        "Show regressions" => "显示回归分析",
        "Show summary" => "显示汇总",
        "Show call tree" => "显示调用树",
        "Show bottom-up" => "显示自底向上分析",
        "Find slices" => "查找时间片",
        "Copy debug context" => "复制调试上下文",
        "Open associated capture" => "打开关联抓包",
        "Focus slowest frame" => "定位最慢帧",
        "Fit all" => "显示全部",
        "Cycle flows · direct, all, off" => "切换关联线 · 直接关联、全部、关闭",
        "Toggle GPU track gaps" => "切换 GPU 轨道空隙",
        "Restore hidden tracks" => "恢复隐藏轨道",
        "Link / unlink timelines" => "联动 / 取消联动时间线",
        "Set Base anchor" => "设置基准锚点",
        "Set Head anchor" => "设置对比锚点",
        "Align by representative marker" => "按代表性标记对齐",
        "Compare selection / full captures" => "对比选区 / 完整录制",
        "Toggle FPS monitor" => "切换帧率监视器",
        "Toggle GPUI element inspector" => "切换 GPUI 元素检查器",
        "Summary" => "汇总",
        "Call Tree" => "调用树",
        "Bottom-Up" => "自底向上",
        "Inspector" => "检查器",
        "Compare" => "对比",
        "Regressions" => "回归分析",
        "Several matching captures · choose one in the inspector" => {
            "有多个匹配的抓包，请在检查器中选择"
        }
        "Choose a capture in the inspector or bind it to a frame or pass" => {
            "请在检查器中选择抓包，或把它绑定到帧或 Pass"
        }
        "Debug context copied" => "已复制调试上下文",
        "RenderDoc started · selection unconfirmed" => "RenderDoc 已启动 · 未确认事件选择",
        "Optional RenderDoc EID" => "RenderDoc EID（可选）",
        "Choose a capture first" => "请先选择抓包",
        "Save the manifest first" => "请先保存清单",
        "Capture changed" => "抓包已更改",
        "Selection changed. Choose the target again." => "选区已变更，请重新选择目标。",
        "Select a unique frame or pass" => "请选择唯一的帧或 Pass",
        "Expected a positive RenderDoc event number" => "请输入正整数形式的 RenderDoc 事件号",
        "Capture preview unavailable" => "无法预览抓包",
        "Copy context" => "复制上下文",
        "Hide other captures" => "收起其他抓包",
        "Save manifest" => "保存清单",
        "Open a capture folder to link files." => "打开抓包目录以关联文件。",
        "Original" => "原始文件",
        "Open this trusted RDC and verify the event in RenderDoc" => {
            "在 RenderDoc 中打开可信的 RDC 并验证事件"
        }
        "Open & copy" => "打开并复制",
        "Open the original capture and copy the selected debug context" => {
            "打开原始抓包并复制所选调试上下文"
        }
        "Compare in Echo" => "在 Echo 中对比",
        "Configure viewer…" => "配置查看器…",
        "Hide preview" => "隐藏预览",
        "Preview" => "预览",
        "Replace existing association with this selection?" => "用当前选择替换已有的关联吗？",
        "Save binding" => "保存绑定",
        "Association saved" => "已保存关联",
        "Cancel" => "取消",
        "Bind frame…" => "绑定帧…",
        "Bind pass…" => "绑定 Pass…",
        "File missing" => "文件缺失",
        "Timing data · view in Echo" => "计时数据 · 在 Echo 中查看",
        "Attachment · no viewer" => "附件 · 无查看器",
        "Trace or manifest" => "录制或清单",
        "Generating demo…" => "正在生成示例…",
        "Swapped Base and Head" => "已交换基准和对比录制",
        "Search slices…" => "搜索时间片…",
        "Timeline (Ctrl+1)" => "时间线 (Ctrl+1)",
        "Compare (Ctrl+2)" => "对比 (Ctrl+2)",
        "Switch to light theme" => "切换至浅色主题",
        "Switch to dark theme" => "切换至深色主题",
        "Settings (Ctrl+,)" => "设置 (Ctrl+,)",
        "Drop a trace or manifest here, or drop two files to compare." => {
            "将录制或清单拖到此处，也可以拖入两个文件进行对比。"
        }
        "Load synthetic demo" => "加载模拟示例",
        "Recent files" => "最近文件",
        "Computing comparison…" => "正在计算对比结果…",
        "Locating representative slices…" => "正在定位代表性时间片…",
        "Shared selection" => "共有选区",
        "Independent captures" => "独立录制",
        "Manual alignment" => "手动对齐",
        "Full captures · Marker start" => "完整录制 · 标记起点",
        "Ready" => "就绪",
        "Scroll / Ctrl+Scroll" => "滚轮 / Ctrl+滚轮",
        "Zoom around cursor" => "以光标为中心缩放",
        "Left-drag / Middle-drag" => "左键拖动 / 中键拖动",
        "Pan horizontally" => "水平平移",
        "Two-finger swipe X" => "双指横滑",
        "Track column scroll" => "在轨道列滚动",
        "Scroll tracks vertically" => "垂直滚动轨道",
        "Shift+Drag" => "Shift+拖动",
        "Measure time range" => "测量时间范围",
        "Double-click slice" => "双击时间片",
        "Focus slice range" => "聚焦时间片",
        "Zoom · Pan · Fit all" => "缩放 · 平移 · 显示全部",
        "Commands & layouts" => "命令与布局",
        "Find & step slices" => "查找并跳转时间片",
        "Clear search / measure / selection" => "清除搜索 / 测量 / 选择",
        "Toggle sidebar / drawer / inspector" => "切换侧栏 / 分析区 / 检查器",
        "Switch views · Settings" => "切换视图 · 设置",
        "Open trace / Compare" => "打开录制 / 对比",
        "Ctrl+Shift+P  Commands" => "Ctrl+Shift+P  命令",
        "Keyboard & mouse shortcuts" => "键盘与鼠标快捷操作",
        "Align two slices and Shift-drag a range that overlaps both captures" => {
            "请先对齐两个时间片，然后按住 Shift 拖出两份录制都有数据的范围"
        }
        "Both captures need a frame after warm-up" => "两份录制在预热后都需要至少一帧",
        "Built-in synthetic trace" => "内置模拟录制",
        "Format" => "格式",
        "Slices" => "时间片",
        "Linked captures" => "关联抓包",
        "Session" => "会话",
        "Show comparison" => "显示对比",
        "Replace Base…" => "替换基准录制…",
        "Replace Head…" => "替换对比录制…",
        "Compare with…" => "选择对比录制…",
        "Session details" => "会话详情",
        "External tools…" => "外部工具…",
        "Open a trace or compare captures" => "打开录制或对比抓包",
        "Toggle sidebar (Ctrl+B)" => "切换侧栏 (Ctrl+B)",
        "Toggle analysis panels (Ctrl+J)" => "切换分析面板 (Ctrl+J)",
        "Toggle inspector (Ctrl+I)" => "切换检查器 (Ctrl+I)",
        "Search commands" => "搜索命令",
        "Search slices" => "搜索时间片",
        "Previous match (Shift+Enter / Shift+F3)" => "上一个匹配项 (Shift+Enter / Shift+F3)",
        "Next match (Enter / F3)" => "下一个匹配项 (Enter / F3)",
        "Clear search (Esc)" => "清除搜索 (Esc)",
        "Search commands (Ctrl+Shift+P)" => "搜索命令 (Ctrl+Shift+P)",
        "Searching…" => "正在搜索…",
        "Base " => "基准 ",
        "Head " => "对比 ",
        "Language" => "语言",
        "System" => "跟随系统",
        "Change the interface language without closing any recordings." => {
            "更改界面语言，已打开的录制会保留。"
        }
        "active" => "活动",
        "Other" => "其他",
        "Regression" => "变慢",
        "Improvement" => "加快",
        "Stable" => "稳定",
        "Added" => "新增",
        "Removed" => "移除",
        "Unavailable" => "不可用",
        "periodic" => "周期性",
        "burst" => "连续",
        "sustained" => "持续",
        "isolated" => "单次",
        "Check shader compilation and pipeline cache misses" => "检查着色器编译与管线缓存未命中",
        "Check asset streaming and transfer size" => "检查资源流式加载与传输量",
        "Check synchronization, queue depth and present pacing" => "检查同步、队列深度和呈现节奏",
        "Check GPU clock, temperature and power limits" => "检查 GPU 频率、温度和功耗限制",
        "Inspect resource allocations and transfer pressure" => "检查资源分配和传输负载",
        "Fewer than 100 frames. Tail percentiles can equal the maximum." => {
            "不足 100 帧，高分位数可能与最大值相同。"
        }
        "No complete frames after warm-up. Frame metrics unavailable." => {
            "预热后没有完整帧，无法统计帧时间。"
        }
        "No complete frames after warm-up." => "预热后没有完整帧。",
        "Multiple streams in preview. Select a process and swapchain or track prefix before attributing a change." => {
            "预览包含多路数据。请先选择进程和交换链或轨道前缀，再分析变化。"
        }
        "Different track filters. Verify the selected applications." => {
            "轨道筛选条件不同，请核对所选应用。"
        }
        "Timing sources differ. Check how each tool defines a frame." => {
            "计时来源不同，请核对各工具的帧定义。"
        }
        "Check collection modes. Sampled or replayed timings can differ from live timings." => {
            "请核实采集模式，采样或重放的耗时可能与实时运行不同。"
        }
        "Different or unknown runs need a logical frame or checkpoint" => {
            "不同或未知的运行需要逻辑帧号或检查点"
        }
        "Missing shared clock" => "缺少共用时钟",
        "Unknown clock transform or error" => "未知的时钟转换关系或误差",
        "Clock error exceeds 1 ms or time precedes run" => "时钟误差超过 1 ms 或时间早于运行起点",
        "Missing frame, marker or calibrated time" => "缺少帧、标记或已校准的时间",
        "No matching evidence" => "无匹配的证据",
        "Several candidates. Select an occurrence or queue" => "存在多个候选，请选择调用序号或队列",
        "Explicit user binding" => "用户手动绑定",
        "Logical reproduction only. Timestamps are independent" => {
            "仅逻辑关联，两次运行的时间戳相互独立"
        }
        "Wrapper-stripped marker path" => "已忽略外层包装的标记路径",
        "Shared calibrated clock and run" => "同次运行，共用已校准时钟",
        "Matching run and explicit identifiers" => "运行和标识符均匹配",
        "RenderDoc header only. Open in RenderDoc for replay, or link to a timed capture." => {
            "仅读取了 RenderDoc 文件头。请在 RenderDoc 中重放或关联带计时的录制。"
        }
        "Open in Tracy. Import a Tracy CSV export or enable the tracy reader for the timeline." => {
            "在 Tracy 中打开。要查看时间线，请导入 Tracy CSV 或启用 tracy 读取器。"
        }
        "Open in Radeon GPU Profiler. Enable the experimental rgp reader for queue timing." => {
            "在 Radeon GPU Profiler 中打开。启用实验性 rgp 读取器可查看队列计时。"
        }
        "No PIX Timing Capture tables found. Open the original capture in PIX." => {
            "未找到 PIX 计时表，请在 PIX 中打开原始抓包。"
        }
        "Attachment" => "附件",
        "Expected capture is not loaded" => "未加载预期的抓包",
        "Event not found in this capture" => "此抓包中没有该事件",
        "Viewer did not select the requested event" => "查看器未选中指定事件",
        "RenderDoc UI could not verify event selection" => "RenderDoc 无法验证所选事件",
        "Viewer exited before confirming the event" => "查看器在确认事件前已退出",
        "Event selection not confirmed" => "未确认事件选择",
        "select one application stream before binding a frame or pass" => {
            "请先选定一路应用数据，再绑定帧或 Pass"
        }
        "cannot bind an event ID across recordings" => "不能跨录制绑定事件号",
        "manifest changed during update" => "更新期间清单已被更改",
        "unlabelled" => "未标注",
        "Warm-up" => "预热",
        "Frames: 0 (frame statistics unavailable)" => "帧数 0（无可用的帧统计）",
        "Top marker paths:\n" => "耗时最高的标记路径\n",
        "Frame / marker" => "帧 / 标记",
        "Base ms" => "基准 ms",
        "Head ms" => "对比 ms",
        "Δ mean ms" => "均值变化 ms",
        "Count" => "次数",
        "Change" => "变化",
        "Capture comparison · Base → Head" => "录制对比 · 基准 → 对比",
        "Capture comparison" => "录制对比",
        "OFFLINE REPORT" => "离线报告",
        "Unbound" => "未绑定",
        "unknown" => "未知",
        "other platform" => "其他平台",
        "found" => "已找到",
        "invalid override" => "指定路径无效",
        "optional, missing" => "可选，未安装",
        "configured" => "已设置",
        "unset or invalid" => "未设置或无效",
        "frame debugger" => "帧调试器",
        "capture" => "采集",
        "profile viewer" => "性能分析查看器",
        "capture control" => "采集控制",
        "timeline viewer" => "时间线查看器",
        "offline export" => "离线导出",
        "capture and SQLite export" => "采集和 SQLite 导出",
        "Windows D3D12 viewer" => "Windows D3D12 查看器",
        "Windows frame pacing" => "Windows 帧时间采集",
        "Linux frame pacing" => "Linux 帧时间采集",
        "system tracing" => "系统追踪",
        "timing viewer" => "计时查看器",
        "Allow ETW access for PresentMon. Run with the permissions appropriate for your machine." => {
            "请允许 PresentMon 访问 ETW，并使用适合本机的权限运行。"
        }
        "Open the matched file and copy context (Ctrl+Enter)" => {
            "打开匹配的抓包并复制上下文 (Ctrl+Enter)"
        }
        "Verify this event in RenderDoc (Ctrl+Enter)" => {
            "在 RenderDoc 中验证并定位此事件 (Ctrl+Enter)"
        }
        "File does not match this viewer" => "文件与查看器不匹配",
        "Event navigation unavailable" => "无法定位事件",
        "Follow a frame or pass from a local trace into a graphics debugger" => {
            "从本地时间线的帧或 Pass 跳转到图形调试器"
        }
        "Language of human-readable CLI output and reports. The GUI uses Settings" => {
            "命令行和报告的显示语言。桌面语言在设置中选择"
        }
        "Open a timeline or a pair of traces in the desktop workbench" => {
            "在桌面工作台中打开单份录制或对比两份录制"
        }
        "Print frame statistics, GPU event coverage and the most expensive markers" => {
            "显示帧统计、GPU 事件覆盖率和耗时最高的标记"
        }
        "Inspect spikes, over-budget runs, contributing passes, counters and flow delays" => {
            "分析帧时间尖峰、连续超预算帧、相关 Pass、计数器和事件延迟"
        }
        "Write an offline report, optionally comparing a second recording" => {
            "生成离线报告，可选一份基准录制进行对比"
        }
        "Compare two recordings for investigation. Differences never set an exit code" => {
            "对比两份录制，耗时差异不影响退出码"
        }
        "List built-in readers and optional local tools, without launching any" => {
            "列出内置读取器和可选本机工具，不启动工具"
        }
        "Save a directory of related captures as insights.manifest.json" => {
            "为同一目录内的录制保存 insights.manifest.json 清单"
        }
        "Show how linked evidence maps to the primary trace" => "查看附件与主时间线的关联",
        "Bind a linked asset to an explicit frame or marker in an existing manifest" => {
            "在已有清单中把附件绑定到指定帧或标记"
        }
        "Collect one recording using a trusted local TOML recipe" => {
            "通过可信的本地 TOML 配方采集一次录制"
        }
        "Parent for the new session directory" => "新会话目录的上级目录",
        "Request this frame from a cooperating engine or collector" => {
            "向支持定帧的引擎或采集器请求此帧"
        }
        "List or look up events in a trusted RenderDoc capture" => {
            "列出或查询可信 RenderDoc 抓包中的事件"
        }
        "Use the installed official exporter for .tracy or .nsys-rep" => {
            "使用本机官方导出器转换 .tracy 或 .nsys-rep 文件"
        }
        "Development helpers with synthetic data" => "使用模拟数据的开发工具",
        "Absolute Python interpreter path with the matching RenderDoc module available" => {
            "可导入匹配版本 RenderDoc 模块的 Python 解释器绝对路径"
        }
        "Look up a single action ID instead of listing all actions" => {
            "只查询指定动作号，省略时列出全部动作"
        }
        _ => message,
    }
}

// A literal on each side lets format! check the arguments at compile time.
#[doc(hidden)]
#[macro_export]
macro_rules! zh_cn_format {
    ("{caller_count} callers") => { "{caller_count} 个调用者" };
    ("{over_budget} over budget") => { "{over_budget} 帧超出预算" };
    ("Target {target_fps} fps") => { "目标 {target_fps} FPS" };
    ("Frame #{}") => { "第 {} 帧" };
    ("Self {self_pct:.0}%") => { "自身 {self_pct:.0}%" };
    ("Children {:.0}%") => { "子项 {:.0}%" };
    ("{} track gaps") => { "{} 处轨道空隙" };
    ("Covered {}") => { "覆盖 {}" };
    ("Gaps {}") => { "空隙 {}" };
    ("1% low {:.1} FPS · P99.9 {}") => { "1% 低帧率 {:.1} FPS · P99.9 {}" };
    ("{} episodes · {} warm-up frames skipped") => { "{} 段异常 · 已跳过 {} 帧预热" };
    ("Compared with #{id}") => { "对照帧 #{id}" };
    ("{} {}  {:+.2} ms self · {:+} calls") => { "{} {}  自身 {:+.2} ms · 调用 {:+} 次" };
    ("Submit → GPU P95 {} · {} links") => { "提交 → GPU P95 {} · {} 条关联" };
    ("Range {duration} ×") => { "选区 {duration} ×" };
    ("Range {} ×") => { "选区 {} ×" };
    ("{count} markers") => { "{count} 个标记" };
    ("COUNTERS ({})") => { "计数器 ({})" };
    ("Window {window_label}") => { "视窗 {window_label}" };
    ("{}f · {window_label}") => { "{} 帧 · {window_label}" };
    ("{} frames") => { "{} 帧" };
    ("+{hidden_count} hidden") => { "已隐藏 {hidden_count} 条" };
    ("Aggregated (×{})") => { "聚合 (×{})" };
    ("Gap {duration}") => { "空隙 {duration}" };
    ("Active {} / Span {} ({pct:.0}% busy)") => { "活动 {} / 跨度 {} (占 {pct:.0}%)" };
    ("{} · depth {}") => { "{} · 深度 {}" };
    ("Show {hidden_count} hidden") => { "显示隐藏的 {hidden_count} 条" };
    ("Set {env_var}, choose an executable or add it to PATH.") => { "请设置 {env_var}、选择可执行文件或将其添加到 PATH。" };
    ("Choose {} executable") => { "选择 {} 可执行文件" };
    ("Reset {} executable") => { "重置 {} 可执行文件" };
    ("Layout could not be saved · {err}") => { "无法保存布局 · {err}" };
    ("Could not start {} · {e}") => { "无法启动 {} · {e}" };
    ("RenderDoc started · verifying EID {}") => { "RenderDoc 已启动 · 正在验证 EID {}" };
    ("RenderDoc selected EID {id}") => { "RenderDoc 已选中 EID {id}" };
    ("{e} · use Open & copy for manual navigation") => { "{e} · 请使用“打开并复制”手动定位" };
    ("{} started · context copied") => { "{} 已启动 · 已复制上下文" };
    ("Frame #{id}") => { "第 {id} 帧" };
    ("Pass ID {pass}") => { "Pass 编号 {pass}" };
    ("Other captures ({})") => { "其他抓包 ({})" };
    ("Locate EID {eid}") => { "定位 EID {eid}" };
    ("Showing {} of {} · refine the binding") => { "已显示 {} / {} 个候选，请细化绑定条件" };
    ("Could not bind · {e}") => { "无法绑定 · {e}" };
    ("{} not detected") => { "未检测到 {}" };
    ("{} unavailable on this platform") => { "此平台不支持 {}" };
    ("Open {}") => { "打开 {}" };
    ("Locate EID {id}") => { "定位 EID {id}" };
    ("Loading {}…") => { "正在加载 {}…" };
    ("Could not load trace · {err:#}") => { "无法加载录制 · {err:#}" };
    ("Saved {}") => { "已保存 {}" };
    ("Could not save manifest · {e}") => { "无法保存清单 · {e}" };
    ("Choose {}") => { "选择 {}" };
    ("Base {}f · {}    Head {}f · {}") => { "基准 {} 帧 · {}    对比 {} 帧 · {}" };
    ("{} slices · {} tracks · {} frames{fps_text}") => { "{} 个时间片 · {} 条轨道 · {} 帧{fps_text}" };
    ("Select a slice on {} to set its reference point") => { "请选择{}录制中的时间片作为参考点" };
    ("Aligned independent slowest frames · Base #{} / Head #{}") => { "已对齐各自的最慢帧 · 基准 #{} / 对比 #{}" };
    ("{} · {} frames · {}") => { "{} · {} 帧 · {}" };
    ("Base · {}\nHead · {}") => { "基准 · {}\n对比 · {}" };
    ("Session menu · {}") => { "会话菜单 · {}" };
    ("Frames: {}\nAverage frame time: {:.3} ms\nAverage frame rate: {:.2} FPS\nP50 / P95 / P99 / P99.9: {:.3} / {:.3} / {:.3} / {:.3} ms\n1% low: {:.2} FPS\nOver {:.3} ms: {} ({:.2}%)") => { "帧数 {}\n平均帧时间 {:.3} ms\n平均帧率 {:.2} FPS\nP50 / P95 / P99 / P99.9 为 {:.3} / {:.3} / {:.3} / {:.3} ms\n1% 低帧率 {:.2} FPS\n超过 {:.3} ms 的帧数 {} ({:.2}%)" };
    ("\nFrame source: {} · {} excluded") => { "\n帧来源 {} · 已排除 {} 帧" };
    ("\nTracks: {}\nSlices: {}\nCounters: {}\nFlows: {}\n") => { "\n轨道数 {}\n时间片数 {}\n计数器数 {}\n关联事件数 {}\n" };
    ("GPU event coverage: {:.1}% · {} lane gaps · {:.3} ms global gaps ≥100 µs") => { "GPU 事件覆盖率 {:.1}% · {} 处轨道空隙 · 全局空隙（≥100 µs）合计 {:.3} ms" };
    ("  [{}] {}  {:.3} ms mean  {} calls") => { "  [{}] {}  平均 {:.3} ms  调用 {} 次" };
    ("Warning: {}") => { "注意：{}" };
    ("\nWarm-up skipped: {} · Episodes: {}") => { "\n已跳过 {} 帧预热 · {} 段异常" };
    ("\n- #{} {:.3} ms · {} ({} frames) · {}") => { "\n- #{} {:.3} ms · {}（{} 帧）· {}" };
    ("  Reference frame #{}") => { "  对照帧 #{}" };
    ("  - {} {} {:+.3} ms self · {:+} calls") => { "  - {} {} 自身耗时 {:+.3} ms · 调用次数 {:+}" };
    ("GPU event coverage {:.1}% · {:.3} ms overlap · {:.3} ms global gaps ≥100 µs") => { "GPU 事件覆盖率 {:.1}% · 重叠 {:.3} ms · 全局空隙（≥100 µs）合计 {:.3} ms" };
    ("Linked submit → GPU P95 {:.3} ms ({} edges)") => { "提交到 GPU 的 P95 延迟 {:.3} ms（{} 条关联）" };
    ("Longest explicit sequential chain: {}") => { "最长显式顺序链 {}" };
    ("RenderDoc capture: {}\nSize: {} bytes\nHeader version: {:?}\nRenderDoc version: {}") => { "RenderDoc 抓包 {}\n大小 {} 字节\n文件头版本 {:?}\nRenderDoc 版本 {}" };
    ("Offline: Perfetto, Chrome Trace, frame logs, timing CSV, RDC headers. Native Tracy {} · RGP {} · SQLite {} · desktop {}") => { "离线读取 Perfetto、Chrome Trace、帧日志、计时 CSV 和 RDC 文件头。原生 Tracy {} · RGP {} · SQLite {} · 桌面端 {}" };
    ("Linux perf_event_paranoid = {}. Kernel tracing may require separate permissions.") => { "Linux perf_event_paranoid = {}。内核追踪可能需要额外权限。" };
    ("Open in {}") => { "用 {} 打开" };
    ("RenderDoc · EID {}") => { "RenderDoc · 定位 EID {}" };
    ("Tool scan complete · {count} detected") => { "扫描完成 · 检测到 {count} 个工具" };
}
