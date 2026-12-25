use insights_sdk::Recorder;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn invoke(dir: &Path, args: &[&str], code: i32) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_insights"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{args:?} stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
fn json(dir: &Path, args: &[&str], code: i32) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    serde_json::from_slice(&invoke(dir, &args, code).stdout).unwrap()
}
#[test]
fn language_flag_applies_to_help_and_preserves_migration_exit_codes() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["--lang", "zh-CN", "analyze", "--help"][..],
        &["analyze", "--lang=zh-CN", "--help"],
    ] {
        let help = invoke(temp.path(), args, 0);
        assert!(String::from_utf8_lossy(&help.stdout).contains("分析帧时间尖峰"));
    }
    invoke(temp.path(), &["--lang", "zh-CN", "bisect-run"], 128);
    invoke(temp.path(), &["--lang=system", "bisect-run"], 128);
    invoke(temp.path(), &["--lang", "unknown", "doctor"], 1);
}

#[test]
fn tutorial_reports_localize_presentation_and_keep_json_stable() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let pacing = "pacing.manifest.json";
    let en = json(&fixtures, &["analyze", pacing], 0);
    let zh = json(&fixtures, &["--lang", "zh-CN", "analyze", pacing], 0);
    assert_eq!(en, zh);
    assert_eq!(zh["frames"]["count"], 13);
    assert_eq!(zh["frames"]["over_budget"], 3);
    assert_eq!(zh["episodes"][0]["worst_frame"], 112);
    assert_eq!(zh["episodes"][0]["evidence"]["reference_frame"], 109);
    assert_eq!(zh["episodes"][0]["kind"], "periodic");

    let output = |args: &[&str]| String::from_utf8(invoke(&fixtures, args, 0).stdout).unwrap();
    let text = output(&["analyze", pacing, "--lang", "zh-CN"]);
    assert!(text.contains("对照帧 #109"));
    assert!(text.contains("DrawCalls +118.00 count"));
    assert!(text.contains("GpuClock -420.00 MHz"));
    let html = output(&["report", pacing, "--lang", "zh-CN"]);
    assert!(html.contains(r#"<html lang="zh-CN">"#));
    assert!(html.contains(r#""kind":"周期性""#));
    assert!(html.contains("不足 100 帧"));
    assert!(output(&["report", pacing]).contains(r#"<html lang="en">"#));

    let (base, head) = ("tutorial/base.json", "tutorial/head.json");
    let c = json(&fixtures, &["compare", base, head, "--domain", "gpu"], 0);
    assert_eq!(c["base_frames"]["mean_ns"], 19_000_000.);
    assert_eq!(c["head_frames"]["mean_ns"], 15_000_000.);
    let pass = c["markers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["path"][0] == "GBuffer")
        .unwrap();
    assert_eq!(pass["base"]["mean_ns"], 9_000_000.);
    assert_eq!(pass["head"]["mean_ns"], 5_000_000.);
    let table = output(&["compare", base, head, "--lang", "zh-CN"]);
    assert!(table.contains("均值变化 ms"));
    assert!(table.contains("GPU | GBuffer | 9.000 | 5.000 | -4.000"));
}

#[test]
fn summary_analysis_compare_and_error_exit_codes() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    fs::write(d.join("base.csv"), "FrameTime,DrawCalls\n10,9\n10,10\n").unwrap();
    fs::write(d.join("head.csv"), "FrameTime,DrawCalls\n12,10\n20,12\n").unwrap();
    let summary = json(d, &["summary", "base.csv"], 0);
    assert_eq!(summary["frames"]["count"], 2);
    let analysis = json(d, &["analyze", "head.csv", "--fps", "60"], 0);
    assert_eq!(analysis["frames"]["over_budget"], 1);
    assert_eq!(analysis["episodes"][0]["worst_frame"], 1);
    let report = json(d, &["report", "head.csv", "--base", "base.csv"], 0);
    assert_eq!(report["analysis"]["frames"], analysis["frames"]);
    let c = json(d, &["compare", "base.csv", "head.csv"], 0);
    assert_eq!(report["comparison"], c);
    assert_eq!(c["base_frames"]["p95_ns"], 10_000_000);
    assert_eq!(c["head_frames"]["p95_ns"], 20_000_000);
    assert!(c.get("status").is_none());
    let md = invoke(d, &["report", "head.csv", "--format", "markdown"], 0);
    assert!(
        String::from_utf8(md.stdout)
            .unwrap()
            .contains("Episodes: 1")
    );
    for old in ["run", "diff", "trend", "history", "bisect", "bisect-run"] {
        let failure = invoke(d, &[old, "foo"], if old == "bisect-run" { 128 } else { 1 });
        assert!(String::from_utf8_lossy(&failure.stderr).contains("removed"));
    }
    invoke(
        d,
        &["compare", "base.csv", "head.csv", "--threshold-ms", "0.1"],
        1,
    );
    invoke(d, &["report", "head.csv", "--policy", "old.toml"], 1);
    for flag in ["--serve", "--target", "--timings"] {
        let output = invoke(d, &["replay", "a.rdc", flag], 1);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("unexpected argument") && err.contains("replay CAPTURE.rdc [--event ID]")
        );
    }
    invoke(d, &["analyze", "base.csv", "--fps", "0"], 1);
    invoke(
        d,
        &["analyze", "base.csv", "--fps", "60", "--budget-ms", "10"],
        1,
    );
    invoke(d, &["summary", "missing.csv"], 1);
    let info = json(d, &["doctor"], 0);
    assert!(info["tools"].as_array().unwrap().len() >= 10);
}
#[test]
fn engine_round_trip_diagnostics_and_offline_report() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let mut r = Recorder::new(8);
    r.metadata.run_id = Some("first".into());
    for i in 0..4 {
        let time = i * 12_000_000;
        let duration = if i == 3 { 22_000_000 } else { 12_000_000 };
        assert!(r.begin_frame(i, time));
        if i == 0 {
            assert!(r.checkpoint("Street", time));
        }
        assert!(r.begin_pass(9, "Draw", time + 1000));
        assert!(r.end_pass(time + 2000));
        assert!(r.submit(i, time + 3000, time + 5000));
        if i == 3 {
            assert!(r.resource(1, 1024, true, time + 7000));
        }
        assert!(r.counter("</script><img src=x>", "count", time, i as f64));
        assert!(r.end_frame(time + duration));
        assert!(r.gpu_zone(
            i,
            "Graphics Queue",
            (9, "Draw"),
            i,
            time + 10000,
            time + duration - 5000
        ));
    }
    r.save(d.join("trace.json")).unwrap();
    let a = json(d, &["analyze", "trace.json"], 0);
    assert_eq!(a["scheduling"]["submit_count"], 4);
    assert_eq!(a["scheduling"]["submit_to_gpu_p95_ns"], 5000);
    assert_eq!(
        a["episodes"][0]["evidence"]["contributors"][0]["self_delta_ns"],
        10_000_000
    );
    assert_eq!(a["episodes"][0]["phase"], "Street");
    assert_eq!(a["resources"]["allocated_bytes"], 1024);
    let diff = json(
        d,
        &["compare", "trace.json", "trace.json", "--domain", "gpu"],
        0,
    );
    let row = &diff["markers"][0];
    assert_eq!(row["domain"], "gpu");
    assert_eq!(row["mean_delta_ns"], 0.);
    assert_eq!(row["base"]["call_count"], 4);
    fs::write(d.join("linked.rdc"), "corrupt").unwrap();
    invoke(d, &["bundle", ".", "--primary", "trace.json"], 0);
    invoke(d, &["bundle", "."], 1);
    invoke(
        d,
        &[
            "bind",
            "insights.manifest.json",
            "linked.rdc",
            "--frame",
            "3",
            "--marker",
            "Draw",
            "--event",
            "90",
        ],
        0,
    );
    for bad_id in ["0", "4294967296"] {
        let error = invoke(
            d,
            &[
                "bind",
                "insights.manifest.json",
                "linked.rdc",
                "--frame",
                "3",
                "--event",
                bad_id,
            ],
            1,
        );
        assert!(String::from_utf8_lossy(&error.stderr).contains("RenderDoc event ID"));
    }
    let links = json(d, &["links", "."], 0);
    assert!(
        links
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["resolution"]["kind"] == "manual" && v["binding"]["event_id"] == 90)
    );
    invoke(
        d,
        &[
            "report",
            ".",
            "--output",
            "report.html",
            "--base",
            "trace.json",
        ],
        0,
    );
    let html = fs::read_to_string(d.join("report.html")).unwrap();
    assert!(!html.contains("</script><img src=x>"));
    assert!(html.contains("\\u003c/script\\u003e"));
    assert!(!html.contains("https://"));
    invoke(
        d,
        &[
            "bind",
            "insights.manifest.json",
            "linked.rdc",
            "--frame",
            "90",
        ],
        1,
    );
}
#[test]
fn binding_a_preview_with_multiple_streams_leaves_the_manifest_intact() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::write(
        d.join("streams.csv"),
        "Application,ProcessID,FrameTime\none,1,12\ntwo,2,10\n",
    )
    .unwrap();
    fs::write(d.join("scene.utrace"), "test").unwrap();
    invoke(d, &["bundle", "."], 0);
    let file = d.join("insights.manifest.json");
    let before = fs::read(&file).unwrap();
    let err = invoke(
        d,
        &[
            "bind",
            "insights.manifest.json",
            "scene.utrace",
            "--frame",
            "0",
        ],
        1,
    );
    assert!(String::from_utf8_lossy(&err.stderr).contains("select one application stream"));
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[test]
fn compare_shows_source_warnings_and_one_sided_markers() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    for (f, app) in [("base", "one"), ("head", "two")] {
        fs::write(
            d.join(format!("{f}.csv")),
            format!("Application,FrameTime\n{app},12\n{app},13\n"),
        )
        .unwrap();
        fs::write(
            d.join(format!("{f}.json")),
            format!(r#"{{"traceEvents":[{{"name":"{app}","ts":0,"dur":4,"tid":1,"ph":"X"}}]}}"#),
        )
        .unwrap();
    }
    let c = json(d, &["compare", "base.csv", "head.csv"], 0);
    assert!(
        c["warnings"][0]
            .as_str()
            .unwrap()
            .contains("Different applications")
    );
    let c = json(d, &["compare", "base.json", "head.json"], 0);
    assert_eq!(c["markers"].as_array().unwrap().len(), 2);
    assert!(c["markers"][0]["head"].is_null() && c["markers"][1]["base"].is_null());
}

// The test executable doubles as a cross-platform fixture program. Only a
// test recipe sets this flag and supplies an isolated output directory.
#[test]
fn fixture_application() {
    let Ok(action) = std::env::var("ECHO_TEST_CHILD") else {
        return;
    };
    if action == "failed" {
        panic!("child failed intentionally");
    }
    if action == "timeout" {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    if action == "missing" {
        return;
    }
    let out = PathBuf::from(std::env::var_os("INSIGHTS_OUTPUT").unwrap());
    if action == "21" {
        assert_eq!(std::env::var("INSIGHTS_TARGET_FRAME").unwrap(), "2");
    } else {
        assert!(std::env::var_os("INSIGHTS_TARGET_FRAME").is_none());
    }
    fs::write(
        out,
        format!("FrameTime,DrawCalls\n32,0\n10,2\n{action},4\n"),
    )
    .unwrap();
}
fn recipe(dir: &Path, action: &str) {
    let exe = std::env::current_exe().unwrap();
    let text = format!(
        r#"command = '{}'
args = ["--exact","fixture_application"]
output = "out"
warmup_frames = 1
timeout_seconds = 1
[env]
ECHO_TEST_CHILD = "{action}"
[metadata]
scenario = "Street"
seed = 42
[capture]
file = "frames.csv"
"#,
        exe.display()
    );
    fs::write(dir.join("capture.toml"), text).unwrap();
}

#[test]
fn capture_is_one_recording_and_rejects_retired_recipe_settings() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    recipe(d, "21");
    let out = invoke(d, &["capture", "capture.toml", "--frame", "2"], 0);
    let path = std::str::from_utf8(&out.stdout).unwrap().trim();
    let root = Path::new(path);
    assert!(root.join("frames.csv").is_file());
    assert!(root.join("insights.manifest.json").is_file());
    assert!(!root.join("run-000").exists());
    assert!(!root.join("history.jsonl").exists());
    assert!(!d.join("out/history.jsonl").exists());
    let s = json(d, &["summary", path], 0);
    assert_eq!(s["frames"]["count"], 2);
    assert_eq!(s["frames"]["p95_ns"], 21_000_000);
    assert_eq!(s["metadata"]["scenario"], "Street");
    recipe(d, "12");
    let out = invoke(d, &["capture", "capture.toml"], 0);
    let other = std::str::from_utf8(&out.stdout).unwrap().trim();
    assert_ne!(path, other);
    let c = json(d, &["compare", path, other], 0);
    assert_eq!(c["head_frames"]["count"], 2);
    let config = fs::read_to_string(d.join("capture.toml")).unwrap();
    for key in [
        "repeat = 2",
        "warmup_runs = 1",
        "policy = 'gate.toml'",
        "diagnostic = {}",
    ] {
        fs::write(d.join("invalid.toml"), format!("{key}\n{config}")).unwrap();
        invoke(d, &["capture", "invalid.toml"], 1);
    }
    assert_eq!(fs::read_dir(d.join("out")).unwrap().count(), 2);
}

#[test]
fn child_failure_timeout_and_missing_output_stop_capture() {
    for action in ["failed", "timeout", "missing"] {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        recipe(d, action);
        let start = std::time::Instant::now();
        let result = invoke(d, &["capture", "capture.toml"], 1);
        assert!(!d.join("out/history.jsonl").exists());
        if action == "timeout" {
            assert!(start.elapsed().as_secs() < 4);
            assert!(String::from_utf8_lossy(&result.stderr).contains("timeout"));
        }
    }
}
