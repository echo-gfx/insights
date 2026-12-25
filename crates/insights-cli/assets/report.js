"use strict";
const data = JSON.parse(document.getElementById("data").textContent);
const {analysis:a, metadata:m, peaks, assets, i18n} = data;
const overview = document.getElementById("overview");
const evidence = document.getElementById("evidence");
const ms = ns => (ns / 1e6).toFixed(3);
const fmt = (v, d) => (typeof v === "number" && Number.isFinite(v) ? v.toFixed(d) : "—");
// Only report labels are translated via data.i18n from insights-i18n. Trace labels and paths are opaque data.
const labels = i18n ?? {};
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
    for (const [key,value] of [[t("frame_p95"),ms(f.p95_ns)+" ms"],[t("frame_p99"),ms(f.p99_ns)+" ms"],[t("n_1_pct_low"),fmt(f.one_percent_low_fps,1)+" FPS"],[t("over_budget"),f.over_budget+" / "+f.count]]) {
        add(add(cards,"div",key),"b",value);
    }
    add(overview,"h2",t("frame_pacing"));
    add(overview,"p",t("budget_ms_p50_ms_p99_9_ms_warm_up", ms(f.budget_ns), ms(f.p50_ns), ms(f.p999_ns), a.skipped_warmup));
    const plot=add(overview,"div");
    plot.className="plot";
    const scale = 94 / Math.max(f.worst_ns, f.budget_ns, 1);
    const status=add(overview,"small",t("peak_per_frame_s_orange_exceeds_the", data.bin));
    for (const [id,ns] of peaks) {
        const bar=add(plot,"button");
        bar.title=t("frame_num", id)+" · "+ms(ns)+" ms";
        bar.setAttribute("aria-label",bar.title);
        bar.style.setProperty("--h",scale*ns+"%");
        if (ns>f.budget_ns) bar.className="hot";
        bar.onfocus=bar.onmouseenter=()=>{status.textContent=bar.title;};
        bar.onclick=()=>{status.textContent=bar.title;focusFrame(id);};
    }
    add(plot,"hr").style.bottom=scale*f.budget_ns+"%";
    table(overview,[t("phase"),t("frames"),"P50 (ms)","P95 (ms)",t("over_budget")],a.phases.map((p,i)=>[i===0 && a.skipped_warmup ? t("warm_up") : p.name,p.frames.count,ms(p.frames.p50_ns),ms(p.frames.p95_ns),p.frames.over_budget]));
    const dist=add(overview,"details");
    add(dist,"summary",t("frame_duration_distribution"));
    table(dist,[t("upper_bound_ms"),t("count")],[4,8,12,16.67,25,33.33,50,100,">100"].map((n,i)=>[n,f.histogram[i]]));
    add(evidence,"h2",t("frame_excursions_of", a.episodes.length, a.episode_count));
}
for (const [i,e] of a.episodes.entries()) {
    const row=add(evidence,"details");
    row.id="frame-"+e.worst_frame;
    row.open=i===0;
    add(row,"summary","#"+e.worst_frame+" · "+ms(e.duration_ns)+" ms · "+e.kind+" · "+t("frame_s", e.length)+" "+(e.phase??""));
    const v=e.evidence;
    const r=v.resources;
    if (r.created || r.destroyed) add(row,"p",t("resource_events_created_bytes", r.created, r.allocated_bytes, r.destroyed, r.freed_bytes));
    add(row,"p",v.reference_frame==null?t("no_nearby_unaffected_reference_frame"):t("compared_with_nearby_frame_num", v.reference_frame));
    table(row,[t("domain"),t("path"),t("self_ms"),t("inclusive_ms"),t("calls")],v.contributors.map(k=>[k.domain,k.path.join(" / "),ms(k.self_delta_ns),ms(k.inclusive_delta_ns),k.calls_delta]));
    table(row,[t("counter"),t("unit"),t("mean")],v.counters.map(k=>[k.name,k.unit,fmt(k.delta,3)]));
    for (const hint of v.checks) add(row,"p",hint);
}
const q=a.scheduling;
if(q.observed_span_ns || q.submit_count || q.longest_linked_chain.length || Object.keys(q.waits_ns).length || Object.keys(q.queue_overlap_ns).length){
    add(evidence,"h2",t("scheduling"));
    if (q.observed_span_ns) add(evidence,"p",t("gpu_event_coverage_pct_overlap_ms", fmt(q.coverage_percent,1), ms(q.overlap_ns), ms(q.gap_ns)));
    add(evidence,"small",t("coverage_measures_recorded_intervals"));
    if(q.submit_count) add(evidence,"p",t("submit_to_gpu_p95_ms_linked_events", ms(q.submit_to_gpu_p95_ns), q.submit_count));
    if(q.longest_linked_chain.length) add(evidence,"p",t("sequential_flow_chain")+" · "+q.longest_linked_chain.join(" → "));
    table(evidence,[t("wait_queue_overlap"),t("time_ms")],Object.entries({...q.waits_ns,...q.queue_overlap_ns}).map(([k,v])=>[k,ms(v)]));
}
if (a.counters.length) add(evidence,"h2",t("counters"));
table(evidence,[t("counter"),t("unit"),t("min"),t("mean_2"),t("peak")],a.counters.map(k=>[k.name,k.unit,fmt(k.min,2),fmt(k.mean,2),fmt(k.peak,2)]));
if(assets.length) add(evidence,"h2",t("linked_evidence"));
for(const asset of assets){
    const r=asset.resolution;
    add(evidence,"p",asset.kind+" · "+asset.path+(asset.available?"":t("missing")));
    if(r){
        add(evidence,"small",r.reason+" · "+t("candidates", r.total)+(asset.binding.event_id==null?"":" · "+t("event_num", asset.binding.event_id)));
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
