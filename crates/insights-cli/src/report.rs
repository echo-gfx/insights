use crate::{Output, SummaryOptions};
use anyhow::Result;
use base64::Engine;
use insights_i18n::{locale, tr, tr_format};
use insights_ingest::{
    binding::resolve,
    manifest::{ManifestAssetKind, SessionBundle},
    rdc,
};
use insights_ir::TraceSession;
use insights_query::{
    analysis::{Analysis, DEFAULT_BUDGET_NS, FrameStats, frame_stats},
    comparison::{Comparison, measured_range},
    detect_gpu_bubbles, summarize_markers_in_range,
};
use serde_json::{Value, json};
use std::fmt::Write;

fn ms(n: u64) -> f64 {
    n as f64 / 1e6
}
pub(crate) fn md(s: &str) -> String {
    escape(s)
        .replace(['\n', '\r'], " ")
        .replace('|', "&#124;")
        .replace('\u{60}', "&#96;")
}
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn stats(f: &FrameStats) -> String {
    tr_format!(
        "Frames: {}\nAverage frame time: {:.3} ms\nAverage frame rate: {:.2} FPS\nP50 / P95 / P99 / P99.9: {:.3} / {:.3} / {:.3} / {:.3} ms\n1% low: {:.2} FPS\nOver {:.3} ms: {} ({:.2}%)",
        f.count,
        f.mean_ns / 1e6,
        1e9 / f.mean_ns.max(1.),
        ms(f.p50_ns),
        ms(f.p95_ns),
        ms(f.p99_ns),
        ms(f.p999_ns),
        f.one_percent_low_fps,
        ms(f.budget_ns),
        f.over_budget,
        100. * f.over_budget as f64 / f.count as f64
    )
}
pub fn summary(s: &TraceSession, o: &SummaryOptions) -> Result<()> {
    let skip = s.metadata.warmup_frames.min(s.frames.len());
    let frames = frame_stats(&s.frames[skip..], DEFAULT_BUDGET_NS);
    let range = measured_range(s, 0);
    let mut markers = summarize_markers_in_range(s, range, o.domain.optional());
    markers.truncate(o.top);
    let mut gaps = detect_gpu_bubbles(s, range, 100_000);
    let count = gaps.bubbles.len();
    gaps.bubbles
        .sort_by_key(|v| std::cmp::Reverse(v.duration_ns));
    gaps.bubbles.truncate(3);
    let data = json!({"source":s.source_format,"metadata":s.metadata,"frames":frames,"raw_frame_count":s.frames.len(),"skipped_warmup":skip,"tracks":s.tracks.len(),"slices":s.total_slice_count(),"counters":s.counters.len(),"flows":s.flows.len(),"markers":markers,"gpu":gaps,"track_gap_count":count,"warnings":s.warnings});
    o.output.write(&data, || {
        let mut out = frames
            .as_ref()
            .map(stats)
            .unwrap_or_else(|| tr("Frames: 0 (frame statistics unavailable)").into());
        if let Some(source) = &s.metadata.frame_source {
            out.push_str(&tr_format!(
                "\nFrame source: {} · {} excluded",
                md(source),
                skip
            ));
        }
        out.push_str(&tr_format!(
            "\nTracks: {}\nSlices: {}\nCounters: {}\nFlows: {}\n",
            s.tracks.len(),
            s.total_slice_count(),
            s.counters.len(),
            s.flows.len()
        ));
        if gaps.observed_span_ns > 0 {
            let _ = writeln!(
                out,
                "{}",
                tr_format!(
                    "GPU event coverage: {:.1}% · {} lane gaps · {:.3} ms global gaps ≥100 µs",
                    gaps.coverage_percent,
                    count,
                    ms(gaps.total_bubble_ns)
                )
            );
            for g in &gaps.bubbles {
                let _ = writeln!(
                    out,
                    "  [{}] {} → {}  {:.3} ms",
                    md(&g.track_name),
                    md(&g.prev_slice_name),
                    md(&g.next_slice_name),
                    ms(g.duration_ns)
                );
            }
        }
        out.push_str(tr("Top marker paths:\n"));
        for m in markers {
            let _ = writeln!(
                out,
                "{}",
                tr_format!(
                    "  [{}] {}  {:.3} ms mean  {} calls",
                    m.domain.label(),
                    md(&m.path.join(" / ")),
                    m.stats.mean_ns / 1e6,
                    m.stats.call_count
                )
            );
        }
        for w in &s.warnings {
            let _ = writeln!(out, "{}", tr_format!("Warning: {}", md(tr(w))));
        }
        out
    })
}

pub fn analysis(a: &Analysis) -> String {
    let mut out = a.frames.as_ref().map(stats).unwrap_or_default();
    let _ = writeln!(
        out,
        "{}",
        tr_format!(
            "\nWarm-up skipped: {} · Episodes: {}",
            a.skipped_warmup,
            a.episode_count
        )
    );
    for e in &a.episodes {
        let _ = writeln!(
            out,
            "{}",
            tr_format!(
                "\n- #{} {:.3} ms · {} ({} frames) · {}",
                e.worst_frame,
                ms(e.duration_ns),
                tr(e.kind),
                e.length,
                md(e.phase.as_deref().unwrap_or(tr("unlabelled")))
            )
        );
        if let Some(id) = e.evidence.reference_frame {
            let _ = writeln!(out, "{}", tr_format!("  Reference frame #{}", id));
        }
        for m in &e.evidence.contributors {
            let _ = writeln!(
                out,
                "{}",
                tr_format!(
                    "  - {} {} {:+.3} ms self · {:+} calls",
                    m.domain.label(),
                    md(&m.path.join(" / ")),
                    m.self_delta_ns as f64 / 1e6,
                    m.calls_delta
                )
            );
        }
        for c in &e.evidence.counters {
            let _ = writeln!(
                out,
                "  - {} {:+.2} {}",
                md(&c.name),
                c.delta,
                md(c.unit.as_deref().unwrap_or(""))
            );
        }
        for h in &e.evidence.checks {
            let _ = writeln!(out, "  - {}", tr(h));
        }
    }
    let s = &a.scheduling;
    if s.observed_span_ns > 0 {
        let _ = writeln!(
            out,
            "{}",
            tr_format!(
                "GPU event coverage {:.1}% · {:.3} ms overlap · {:.3} ms global gaps ≥100 µs",
                s.coverage_percent,
                ms(s.overlap_ns),
                ms(s.gap_ns)
            )
        );
    }
    if let Some(t) = s.submit_to_gpu_p95_ns {
        let _ = writeln!(
            out,
            "{}",
            tr_format!(
                "Linked submit → GPU P95 {:.3} ms ({} edges)",
                ms(t),
                s.submit_count
            )
        );
    }
    if !s.longest_linked_chain.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tr_format!(
                "Longest explicit sequential chain: {}",
                md(&s.longest_linked_chain.join(" → "))
            )
        );
    }
    for (label, duration) in s.waits_ns.iter().chain(&s.queue_overlap_ns) {
        let _ = writeln!(out, "{} {:.3} ms", md(label), ms(*duration));
    }
    for warning in &a.warnings {
        let _ = writeln!(out, "{}", tr_format!("Warning: {}", md(tr(warning))));
    }
    out
}
fn rows(c: &Comparison) -> Vec<Vec<String>> {
    let mut rows = vec![
        [
            "Domain",
            "Frame / marker",
            "Base ms",
            "Head ms",
            "Δ mean ms",
            "P50 ms",
            "P95 ms",
            "P99 ms",
            "Count",
            "Change",
        ]
        .map(|v| tr(v).to_owned())
        .to_vec(),
    ];
    let timing =
        |value: Option<f64>| value.map_or_else(|| "—".to_string(), |v| format!("{:.3}", v / 1e6));
    let mut row = |domain: &str,
                   name: String,
                   a: Option<insights_query::MarkerStatistics>,
                   b: Option<insights_query::MarkerStatistics>| {
        let stats = [a, b];
        let [base, head] = stats.map(|v| v.map(|s| s.mean_ns));
        let pair = |get: fn(insights_query::MarkerStatistics) -> u64| {
            stats.map(|v| timing(v.map(|n| get(n) as f64))).join(" → ")
        };
        let delta = base.zip(head).map(|(x, y)| y - x);
        let change = match (base, head) {
            (None, Some(_)) => tr("Added").into(),
            (Some(_), None) => tr("Removed").into(),
            (Some(x), Some(y)) if x > 0. => format!("{:+.2}%", 100. * (y - x) / x),
            _ => "—".into(),
        };
        rows.push(vec![
            domain.into(),
            name,
            timing(base),
            timing(head),
            timing(delta),
            pair(|v| v.p50_ns),
            pair(|v| v.p95_ns),
            pair(|v| v.p99_ns),
            stats
                .map(|v| v.map_or_else(|| "—".into(), |s| s.call_count.to_string()))
                .join(" → "),
            change,
        ]);
    };
    if c.base_frames.is_some() || c.head_frames.is_some() {
        let [a, b] = [&c.base_frames, &c.head_frames].map(|v| {
            v.as_ref().map(|f| insights_query::MarkerStatistics {
                mean_ns: f.mean_ns,
                min_ns: 0,
                max_ns: f.worst_ns,
                p50_ns: f.p50_ns,
                p95_ns: f.p95_ns,
                p99_ns: f.p99_ns,
                call_count: f.count as u64,
            })
        });
        row(tr("Frame"), tr("Duration").into(), a, b);
    }
    for m in &c.markers {
        row(m.domain.label(), m.path.join(" / "), m.base, m.head);
    }
    rows
}

pub fn diff(c: &Comparison) -> String {
    let mut out = format!("\n## {}\n\n", tr("Capture comparison · Base → Head"));
    for w in &c.warnings {
        let _ = writeln!(out, "- {}\n", md(tr(w)));
    }
    for (i, row) in rows(c).iter().enumerate() {
        let _ = writeln!(
            out,
            "| {} |",
            row.iter().map(|s| md(s)).collect::<Vec<_>>().join(" | ")
        );
        if i == 0 {
            let _ = writeln!(out, "|{}", "---|".repeat(row.len()));
        }
    }
    out
}
fn table(rows: Vec<Vec<String>>) -> String {
    let mut out = String::from("<div class=scroll><table>");
    for (i, row) in rows.iter().enumerate() {
        let tag = if i == 0 { "th" } else { "td" };
        out.push_str("<tr>");
        for v in row {
            let _ = write!(out, "<{tag}>{}</{tag}>", escape(v));
        }
        out.push_str("</tr>");
    }
    out.push_str("</table></div>");
    out
}
pub fn diff_html(c: &Comparison) -> String {
    let mut out = format!("<h2>{}</h2>", tr("Capture comparison · Base → Head"));
    for note in &c.warnings {
        let _ = write!(out, "<p>{}</p>", escape(tr(note)));
    }
    out + &table(rows(c))
}
fn assets(b: &SessionBundle, inline: bool) -> Vec<Value> {
    b.linked_assets.iter().map(|asset| {
        let resolution = asset.binding.as_ref().map(|binding| resolve(&b.session, binding));
        let thumbnail = if inline && asset.kind == ManifestAssetKind::RenderDoc {
            rdc::thumbnail(&asset.path).ok().flatten().map(|bytes| {
                base64::engine::general_purpose::STANDARD.encode(bytes)
            })
        } else {
            None
        };
        let path = if inline {
            std::path::PathBuf::from(asset.path.file_name().unwrap_or_default())
        } else {
            asset.path.clone()
        };
        json!({
            "path": path, "kind": asset.kind, "binding": asset.binding, "resolution": resolution,
            "metadata": asset.rdc_metadata, "available": asset.path.is_file(), "thumbnail": thumbnail
        })
    }).collect()
}
pub fn links(b: &SessionBundle, output: &Output) -> Result<()> {
    let rows = assets(b, false);
    output.write(&rows, || {
        rows.iter()
            .map(|r| {
                format!(
                    "- {} · {}",
                    md(r["path"].as_str().unwrap_or("")),
                    tr(r["resolution"]["reason"].as_str().unwrap_or("Unbound"))
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

pub fn page(title: &str, body: &str) -> String {
    let title = escape(title);
    format!(
        r##"<!doctype html><html lang="{}"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:">
<title>{title}</title><style>{}</style><main><header>ECHO &nbsp; / &nbsp; INSIGHTS &nbsp; · &nbsp; {}</header><h1>{title}</h1>{body}</main></html>"##,
        locale().tag(),
        include_str!("report.css"),
        tr("OFFLINE REPORT")
    )
}
fn inline_json(data: &Value) -> String {
    data.to_string()
        .replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('&', r"\u0026")
}
fn localize_label(value: &mut Value) {
    if let Some(message) = value.as_str() {
        *value = Value::String(tr(message).to_owned());
    }
}

pub fn html(b: &SessionBundle, a: &Analysis, comparison: Option<&Comparison>) -> String {
    let s = &b.session;
    let frames = &s.frames[a.skipped_warmup..];
    let bin = frames.len().div_ceil(500).max(1);
    let peaks: Vec<_> = frames
        .chunks(bin)
        .filter_map(|v| {
            v.iter()
                .max_by_key(|f| f.duration_ns())
                .map(|f| (f.frame_number, f.duration_ns()))
        })
        .collect();
    let mut data = json!({"analysis":a,"metadata":s.metadata,"source":s.source_format,"bin":bin,"peaks":peaks,"assets":assets(b,true)});
    // Localize presentation fields in the offline copy only. The public JSON
    // and the original session retain their portable identifiers and values.
    for warning in data["analysis"]["warnings"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        localize_label(warning);
    }
    for episode in data["analysis"]["episodes"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        localize_label(&mut episode["kind"]);
        for hint in episode["evidence"]["checks"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            localize_label(hint);
        }
    }
    for asset in data["assets"].as_array_mut().into_iter().flatten() {
        if let Some(reason) = asset.pointer_mut("/resolution/reason") {
            localize_label(reason);
        }
    }
    // Inert JSON, with every tag boundary escaped even in arbitrary marker names.
    let payload = inline_json(&data);
    let diff = comparison.map(diff_html).unwrap_or_default();
    page(
        &b.name,
        &format!(
            r#"<div id="overview"></div>{diff}<div id="evidence"></div><noscript><pre>{}</pre></noscript><script type="application/json" id="data">{payload}</script><script>{}</script>"#,
            escape(&analysis(a)),
            include_str!("report.js")
        ),
    )
}
