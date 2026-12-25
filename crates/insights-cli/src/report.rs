use crate::output::{Format, Output};
use anyhow::Result;
use base64::Engine;
use insights_i18n::{locale, t, tf, tr};
use insights_ingest::{
    binding::resolve,
    manifest::{ManifestAssetKind, SessionBundle},
    rdc,
};
use insights_query::{
    analysis::{Analysis, FrameStats},
    comparison::Comparison,
};
use serde_json::{Value, json};
use std::fmt::Write;

fn ms(n: u64) -> f64 {
    n as f64 / 1e6
}
fn plain(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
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
    tf!(
        "cli.report.frames_average_frame_time_ms_average",
        p0 = f.count,
        p1 = format!("{:.3}", f.mean_ns / 1e6),
        p2 = format!("{:.2}", 1e9 / f.mean_ns.max(1.)),
        p3 = format!("{:.3}", ms(f.p50_ns)),
        p4 = format!("{:.3}", ms(f.p95_ns)),
        p5 = format!("{:.3}", ms(f.p99_ns)),
        p6 = format!("{:.3}", ms(f.p999_ns)),
        p7 = format!("{:.2}", f.one_percent_low_fps),
        p8 = format!("{:.3}", ms(f.budget_ns)),
        p9 = f.over_budget,
        p10 = format!("{:.2}", 100. * f.over_budget as f64 / f.count as f64)
    )
}
pub fn analysis(a: &Analysis) -> String {
    analysis_with(a, md)
}

fn analysis_with(a: &Analysis, fmt_cell: fn(&str) -> String) -> String {
    let mut out = a.frames.as_ref().map(stats).unwrap_or_default();
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "cli.report.warm_up_skipped_episodes",
            p0 = a.skipped_warmup,
            p1 = a.episode_count
        )
    );
    for e in &a.episodes {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "cli.report.num_ms_frames",
                p0 = e.worst_frame,
                p1 = format!("{:.3}", ms(e.duration_ns)),
                p2 = tr(e.kind),
                p3 = e.length,
                p4 = fmt_cell(e.phase.as_deref().unwrap_or(t!("cli.report.unlabelled")))
            )
        );
        if let Some(id) = e.evidence.reference_frame {
            let _ = writeln!(out, "{}", tf!("cli.report.reference_frame_num", v = id));
        }
        for m in &e.evidence.contributors {
            let _ = writeln!(
                out,
                "{}",
                tf!(
                    "cli.report.ms_self_calls",
                    p0 = m.domain.label(),
                    p1 = fmt_cell(&m.path.join(" / ")),
                    p2 = format!("{:+.3}", m.self_delta_ns as f64 / 1e6),
                    p3 = format!("{:+}", m.calls_delta)
                )
            );
        }
        for c in &e.evidence.counters {
            let _ = writeln!(
                out,
                "  - {} {:+.2} {}",
                fmt_cell(&c.name),
                c.delta,
                fmt_cell(c.unit.as_deref().unwrap_or(""))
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
            tf!(
                "cli.report.gpu_event_coverage_pct_ms_overlap_ms",
                p0 = format!("{:.1}", s.coverage_percent),
                p1 = format!("{:.3}", ms(s.overlap_ns)),
                p2 = format!("{:.3}", ms(s.gap_ns))
            )
        );
    }
    if let Some(t) = s.submit_to_gpu_p95_ns {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "cli.report.linked_submit_to_gpu_p95_ms_edges",
                p0 = format!("{:.3}", ms(t)),
                p1 = s.submit_count
            )
        );
    }
    if !s.longest_linked_chain.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "cli.report.longest_explicit_sequential_chain",
                v = fmt_cell(&s.longest_linked_chain.join(" → "))
            )
        );
    }
    for (label, duration) in s.waits_ns.iter().chain(&s.queue_overlap_ns) {
        let _ = writeln!(out, "{} {:.3} ms", fmt_cell(label), ms(*duration));
    }
    for warning in &a.warnings {
        let _ = writeln!(
            out,
            "{}",
            tf!("cli.report.warning", v = fmt_cell(tr(warning)))
        );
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
            (None, Some(_)) => t!("cli.report.added").into(),
            (Some(_), None) => t!("cli.report.removed").into(),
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
        row(t!("common.frame"), t!("common.duration").into(), a, b);
    }
    for m in &c.markers {
        row(m.domain.label(), m.path.join(" / "), m.base, m.head);
    }
    rows
}

pub fn diff(c: &Comparison) -> String {
    let mut out = format!(
        "\n## {}\n\n",
        t!("cli.report.capture_comparison_base_to_head")
    );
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
    let mut out = format!(
        "<h2>{}</h2>",
        t!("cli.report.capture_comparison_base_to_head")
    );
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
    let fmt_cell: fn(&str) -> String = if output.format == Format::Html {
        plain
    } else {
        md
    };
    output.write(&rows, || {
        rows.iter()
            .map(|r| {
                format!(
                    "- {} · {}",
                    fmt_cell(r["path"].as_str().unwrap_or("")),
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
        include_str!("../assets/report.css"),
        t!("cli.report.offline_report")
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
    let mut data = json!({"analysis":a,"metadata":s.metadata,"source":s.source_format,"bin":bin,"peaks":peaks,"assets":assets(b,true),"i18n":insights_i18n::report_catalog()});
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
            escape(&analysis_with(a, plain)),
            include_str!("../assets/report.js")
        ),
    )
}
