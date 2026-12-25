"use strict";
const data = JSON.parse(document.getElementById("data").textContent);
const {analysis:a, metadata:m, peaks, assets} = data;
const overview = document.getElementById("overview");
const evidence = document.getElementById("evidence");
const ms = ns => (ns / 1e6).toFixed(3);
// Only report labels are translated. Trace labels and paths are opaque data.
const translations = {
    "zh-CN": {
        "Frame P95": "帧时间 P95",
        "Frame P99": "帧时间 P99",
        "1% low": "1% 低帧率",
        "Over budget": "超预算帧",
        "Frame pacing": "帧时间分析",
        "Budget {0} ms · P50 {1} ms · P99.9 {2} ms · Warm-up skipped {3}": "预算 {0} ms · P50 {1} ms · P99.9 {2} ms · 已跳过 {3} 帧预热",
        "Peak per {0} frame(s). Orange exceeds the budget. Select a peak for details.": "每 {0} 帧显示一个峰值。橙色表示超出预算。点击峰值查看详情。",
        "Frame #{0}": "第 {0} 帧",
        "Phase": "阶段",
        "Warm-up": "预热",
        "Frames": "帧数",
        "Frame duration distribution": "帧时间分布",
        "Upper bound (ms)": "上限 (ms)",
        "Count": "数量",
        "Frame excursions · {0} of {1}": "异常帧段 · 显示 {0} 段，共 {1} 段",
        "{0} frame(s)": "{0} 帧",
        "Resource events · {0} created ({1} bytes) · {2} destroyed ({3} bytes)": "资源事件 · 创建 {0} 个（{1} 字节）· 销毁 {2} 个（{3} 字节）",
        "No nearby unaffected reference frame in this phase.": "此阶段附近没有正常帧可供对照。",
        "Compared with nearby frame #{0}. Investigate the following changes.": "与附近的第 {0} 帧对照，可进一步排查以下变化。",
        "Domain": "类型",
        "Path": "路径",
        "Δ Self (ms)": "自身耗时变化 (ms)",
        "Δ Inclusive (ms)": "含子项耗时变化 (ms)",
        "Δ Calls": "调用次数变化",
        "Counter": "计数器",
        "Unit": "单位",
        "Δ Mean": "均值变化",
        "Scheduling": "调度",
        "GPU event coverage {0}% · overlap {1} ms · global gaps ≥100 μs {2} ms": "GPU 事件覆盖率 {0}% · 重叠 {1} ms · 全局空隙（≥100 μs）合计 {2} ms",
        "Coverage measures recorded intervals. Hardware utilization requires device counters.": "覆盖率按已记录的事件区间计算。硬件利用率需要设备计数器。",
        "Submit → GPU P95 {0} ms · {1} linked events": "提交到 GPU 的 P95 延迟 {0} ms · {1} 个关联事件",
        "Sequential flow chain": "顺序事件链",
        "Wait / queue overlap": "等待 / 队列重叠",
        "Time (ms)": "时间 (ms)",
        "Counters": "计数器",
        "Min": "最小",
        "Mean": "均值",
        "Peak": "峰值",
        "Linked evidence": "关联证据",
        " (missing)": "（文件缺失）",
        "{0} candidates": "{0} 个候选",
        "event #{0}": "事件 #{0}"
    }
};
const labels = translations[document.documentElement.lang] ?? {};
function t(message, ...args) {
    const template = Object.hasOwn(labels, message) ? labels[message] : message;
    return template.replace(/\{(\d+)\}/g, (_, index) => args[index]);
}
function add(parent, tag, text) {
    const el = document.createElement(tag);
    if (text != null) el.textContent = text;
    parent.appendChild(el);
    return el;
}
function table(parent, labels, rows) {
    if (!rows.length) return;
    const wrapper = add(parent, "div");
    wrapper.className = "scroll";
    const grid = add(wrapper, "table");
    for (const [i,row] of [labels,...rows].entries()) {
        const tr = add(grid,"tr");
        for (const cell of row) add(tr, i ? "td" : "th", cell ?? "—");
    }
}
function focusFrame(n) {
    const el = document.getElementById("frame-" + n);
    if (el) {
        el.open = true;
        location.hash = el.id;
        el.scrollIntoView({block:"center"});
    }
}
add(overview,"p",[data.source,m.scenario,m.phase,m.backend,m.gpu,m.driver,m.resolution,m.quality,m.commit_hash,m.run_id].filter(Boolean).join("  ·  "));
for (const note of a.warnings) add(overview,"aside",note);
const f = a.frames;
if (f) {
    const cards = add(overview,"section");
    for (const [key,value] of [[t("Frame P95"),ms(f.p95_ns)+" ms"],[t("Frame P99"),ms(f.p99_ns)+" ms"],[t("1% low"),f.one_percent_low_fps.toFixed(1)+" FPS"],[t("Over budget"),f.over_budget+" / "+f.count]]) {
        add(add(cards,"div",key),"b",value);
    }
    add(overview,"h2",t("Frame pacing"));
    add(overview,"p",t("Budget {0} ms · P50 {1} ms · P99.9 {2} ms · Warm-up skipped {3}", ms(f.budget_ns), ms(f.p50_ns), ms(f.p999_ns), a.skipped_warmup));
    const plot=add(overview,"div");
    plot.className="plot";
    const scale = 94 / Math.max(f.worst_ns, f.budget_ns, 1);
    const status=add(overview,"small",t("Peak per {0} frame(s). Orange exceeds the budget. Select a peak for details.", data.bin));
    for (const [id,ns] of peaks) {
        const bar=add(plot,"button");
        bar.title=t("Frame #{0}", id)+" · "+ms(ns)+" ms";
        bar.setAttribute("aria-label",bar.title);
        bar.style.setProperty("--h",scale*ns+"%");
        if (ns>f.budget_ns) bar.className="hot";
        bar.onfocus=bar.onmouseenter=()=>{status.textContent=bar.title;};
        bar.onclick=()=>{status.textContent=bar.title;focusFrame(id);};
    }
    add(plot,"hr").style.bottom=scale*f.budget_ns+"%";
    table(overview,[t("Phase"),t("Frames"),"P50 (ms)","P95 (ms)",t("Over budget")],a.phases.map((p,i)=>[i===0 && a.skipped_warmup ? t("Warm-up") : p.name,p.frames.count,ms(p.frames.p50_ns),ms(p.frames.p95_ns),p.frames.over_budget]));
    const dist=add(overview,"details");
    add(dist,"summary",t("Frame duration distribution"));
    table(dist,[t("Upper bound (ms)"),t("Count")],[4,8,12,16.67,25,33.33,50,100,">100"].map((n,i)=>[n,f.histogram[i]]));
    add(evidence,"h2",t("Frame excursions · {0} of {1}", a.episodes.length, a.episode_count));
}
for (const [i,e] of a.episodes.entries()) {
    const row=add(evidence,"details");
    row.id="frame-"+e.worst_frame;
    row.open=i===0;
    add(row,"summary","#"+e.worst_frame+" · "+ms(e.duration_ns)+" ms · "+e.kind+" · "+t("{0} frame(s)", e.length)+" "+(e.phase??""));
    const v=e.evidence;
    const r=v.resources;
    if (r.created || r.destroyed) add(row,"p",t("Resource events · {0} created ({1} bytes) · {2} destroyed ({3} bytes)", r.created, r.allocated_bytes, r.destroyed, r.freed_bytes));
    add(row,"p",v.reference_frame==null?t("No nearby unaffected reference frame in this phase."):t("Compared with nearby frame #{0}. Investigate the following changes.", v.reference_frame));
    table(row,[t("Domain"),t("Path"),t("Δ Self (ms)"),t("Δ Inclusive (ms)"),t("Δ Calls")],v.contributors.map(k=>[k.domain,k.path.join(" / "),ms(k.self_delta_ns),ms(k.inclusive_delta_ns),k.calls_delta]));
    table(row,[t("Counter"),t("Unit"),t("Δ Mean")],v.counters.map(k=>[k.name,k.unit,k.delta.toFixed(3)]));
    for (const hint of v.checks) add(row,"p",hint);
}
const q=a.scheduling;
if(q.observed_span_ns || q.submit_count || Object.keys(q.waits_ns).length){
    add(evidence,"h2",t("Scheduling"));
    if (q.observed_span_ns) add(evidence,"p",t("GPU event coverage {0}% · overlap {1} ms · global gaps ≥100 μs {2} ms", q.coverage_percent.toFixed(1), ms(q.overlap_ns), ms(q.gap_ns)));
    add(evidence,"small",t("Coverage measures recorded intervals. Hardware utilization requires device counters."));
    if(q.submit_count) add(evidence,"p",t("Submit → GPU P95 {0} ms · {1} linked events", ms(q.submit_to_gpu_p95_ns), q.submit_count));
    if(q.longest_linked_chain.length) add(evidence,"p",t("Sequential flow chain")+" · "+q.longest_linked_chain.join(" → "));
    table(evidence,[t("Wait / queue overlap"),t("Time (ms)")],Object.entries({...q.waits_ns,...q.queue_overlap_ns}).map(([k,v])=>[k,ms(v)]));
}
if (a.counters.length) add(evidence,"h2",t("Counters"));
table(evidence,[t("Counter"),t("Unit"),t("Min"),t("Mean"),t("Peak")],a.counters.map(k=>[k.name,k.unit,k.min.toFixed(2),k.mean.toFixed(2),k.peak.toFixed(2)]));
if(assets.length) add(evidence,"h2",t("Linked evidence"));
for(const asset of assets){
    const r=asset.resolution;
    add(evidence,"p",asset.kind+" · "+asset.path+(asset.available?"":t(" (missing)")));
    if(r){
        add(evidence,"small",r.reason+" · "+t("{0} candidates", r.total)+(asset.binding.event_id==null?"":" · "+t("event #{0}", asset.binding.event_id)));
        for(const c of r.candidates){
            const link=add(evidence,"a"," #"+(c.frame_id??"—")+" "+(c.queue??""));
            if(document.getElementById("frame-"+c.frame_id)){
                link.href="#frame-"+c.frame_id;
                link.onclick=()=>focusFrame(c.frame_id);
            }
        }
    }
    if(asset.thumbnail) add(evidence,"img").src="data:image/jpeg;base64,"+asset.thumbnail;
}
