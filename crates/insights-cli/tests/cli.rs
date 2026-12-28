use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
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

fn json_cmd(dir: &Path, args: &[&str], code: i32) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    serde_json::from_slice(&invoke(dir, &args, code).stdout).unwrap()
}

#[test]
#[cfg(feature = "gui")]
fn related_recordings_require_a_primary_and_one_or_no_offsets_per_source() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let help = invoke(d, &["gui", "--help", "--lang", "zh-CN"], 0);
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("--add-source") && text.contains("--offset-ns"));
    for invalid in [
        &["gui", "--add-source", "j.jfr"][..],
        &["gui", "main.tracy", "--offset-ns", "0"],
        &[
            "gui",
            "main.tracy",
            "--compare",
            "head.tracy",
            "--add-source",
            "j.jfr",
        ],
        &[
            "gui",
            "main.tracy",
            "--add-source",
            "j.jfr",
            "--offset-ns",
            "bad",
        ],
    ] {
        invoke(d, invalid, 1);
    }
    let out = invoke(
        d,
        &[
            "gui",
            "main.tracy",
            "--add-source",
            "j.jfr",
            "--add-source",
            "trace.json",
            "--offset-ns",
            "-900000",
            "--lang",
            "en",
        ],
        1,
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("one --offset-ns per --add-source"));
}

#[test]
fn doctor_finds_the_jfr_exporter_in_java_home_after_path() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("test jdk");
    let on_path = temp.path().join("user bin");
    let tool = |dir: &Path| {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("jfr{}", std::env::consts::EXE_SUFFIX));
        fs::write(&path, b"test-only").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    };
    let jdk_tool = tool(&home.join("bin"));
    let discover = |java_home: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_insights"))
            .current_dir(temp.path())
            .env_remove("INSIGHTS_JFR")
            .env("XDG_CONFIG_HOME", temp.path())
            .env("PATH", &on_path)
            .env("JAVA_HOME", java_home)
            .args(["doctor", "--format", "json"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["env"] == "INSIGHTS_JFR")
            .unwrap()["executable"]
            .clone()
    };
    assert_eq!(discover(&home), json!(jdk_tool));
    assert_eq!(discover(Path::new("test jdk")), discover(Path::new("")));
    let path_tool = tool(&on_path);
    assert_eq!(discover(&home), json!(path_tool));
}

#[test]
fn jfr_export_is_analyzable_without_a_jdk_or_inferred_frames() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial");
    let a = json_cmd(&dir, &["analyze", "runtime.jfr.json"], 0);
    assert!(a["frames"].is_null());
    assert_eq!(a["counters"][0]["name"], "JVM user CPU");
    assert_eq!(a["counters"][0]["count"], 3);
    assert_eq!(a["scheduling"]["waits_ns"]["CPU wait"], 2_000_000);
    assert_eq!(a["scheduling"]["waits_ns"]["CPU park"], 8_000_000);
    assert!(
        a["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("point observations")))
    );
}

#[test]
fn language_flag_applies_to_help_and_rejects_unknown_locale() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["--lang", "zh-CN", "analyze", "--help"][..],
        &["analyze", "--lang=zh-CN", "--help"],
    ] {
        let help = invoke(temp.path(), args, 0);
        assert!(String::from_utf8_lossy(&help.stdout).contains("分析帧时间尖峰"));
    }
    invoke(temp.path(), &["--lang", "unknown", "doctor"], 1);
}

#[test]
fn tutorial_output_localizes_markdown_and_keeps_json_stable() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let pacing = "pacing.manifest.json";
    let en = json_cmd(&fixtures, &["analyze", pacing], 0);
    let zh = json_cmd(&fixtures, &["--lang", "zh-CN", "analyze", pacing], 0);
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
    assert!(text.contains("周期性"));
    assert!(text.contains("不足 100 帧"));
    let limited = json_cmd(&fixtures, &["analyze", pacing, "--top", "1"], 0);
    assert_eq!(limited["episodes"].as_array().unwrap().len(), 1);

    let (base, head) = ("tutorial/base.json", "tutorial/head.json");
    let c = json_cmd(&fixtures, &["compare", base, head, "--domain", "gpu"], 0);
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
    assert!(table.contains("录制对比 · 基准 → 对比"));
}

#[test]
fn rejects_removed_output_options_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    for command in [
        &["analyze", "trace.json"][..],
        &["compare", "base.json", "head.json"],
        &["doctor"],
        &["links", "."],
    ] {
        let mut args = command.to_vec();
        args.extend(["--format", "html", "-o", "result.html"]);
        let out = invoke(temp.path(), &args, 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("invalid value 'html'"));
        assert!(!temp.path().join("result.html").exists());
    }
    let out = invoke(
        temp.path(),
        &["compare", "base.json", "head.json", "--top", "1"],
        1,
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("--top"));
}

#[test]
fn analyze_compare_and_error_exit_codes() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    fs::write(d.join("base.csv"), "FrameTime,DrawCalls\n10,9\n10,10\n").unwrap();
    fs::write(d.join("head.csv"), "FrameTime,DrawCalls\n12,10\n20,12\n").unwrap();
    let analysis = json_cmd(d, &["analyze", "head.csv", "--fps", "60"], 0);
    assert_eq!(analysis["frames"]["over_budget"], 1);
    assert_eq!(analysis["episodes"][0]["worst_frame"], 1);
    let c = json_cmd(d, &["compare", "base.csv", "head.csv"], 0);
    assert_eq!(c["base_frames"]["p95_ns"], 10_000_000);
    assert_eq!(c["head_frames"]["p95_ns"], 20_000_000);
    assert!(c.get("status").is_none());
    let md = invoke(d, &["analyze", "head.csv", "--format", "markdown"], 0);
    assert!(
        String::from_utf8(md.stdout)
            .unwrap()
            .contains("Episodes: 1")
    );
    invoke(d, &["analyze", "base.csv", "--fps", "0"], 1);
    invoke(
        d,
        &["analyze", "base.csv", "--fps", "60", "--budget-ms", "10"],
        1,
    );
    invoke(d, &["analyze", "missing.csv"], 1);
    let info = json_cmd(d, &["doctor"], 0);
    assert_eq!(info["tracy"], true);
    assert_eq!(info["rgp"], true);
    assert_eq!(info["rdc"], true);
    assert!(info.get("rdc_replay").is_some());
    assert_eq!(info["sqlite"], true);
    assert!(info["tools"].as_array().unwrap().len() >= 10);
}

#[test]
fn reports_never_replace_inputs_or_linked_captures() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let log = "FrameTimeMs\n10\n";
    fs::write(d.join("base.csv"), log).unwrap();
    fs::write(d.join("other.csv"), log).unwrap();
    invoke(d, &["bundle", ".", "--primary", "base.csv"], 0);
    fs::hard_link(d.join("base.csv"), d.join("alias")).unwrap();
    let manifest = "insights.manifest.json";
    for args in [
        &["analyze", ".", "-o", manifest][..],
        &["analyze", manifest, "-o", "other.csv"],
        &["links", ".", "-o", "base.csv"],
        &["compare", "base.csv", "other.csv", "-o", "alias"],
        &["compare", "base.csv", "other.csv", "-o", "other.csv"],
        &["replay", "base.csv", "-o", "base.csv"],
    ] {
        let out = invoke(d, args, 1);
        assert!(String::from_utf8_lossy(&out.stderr).contains("overwrite input"));
    }
    assert_eq!(fs::read_to_string(d.join("base.csv")).unwrap(), log);
    fs::write(d.join("report.json"), "old").unwrap();
    invoke(
        d,
        &["analyze", manifest, "--format", "json", "-o", "report.json"],
        0,
    );
    let report: Value = serde_json::from_slice(&fs::read(d.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["frames"]["count"], 1);
}

#[test]
fn chrome_trace_diagnostics_and_bindings() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let mut events = vec![
        json!({"ph":"M","name":"thread_name","pid":1,"tid":1,"args":{"name":"Render thread"}}),
        json!({"ph":"M","name":"thread_name","pid":1,"tid":2,"args":{"name":"Graphics Queue"}}),
    ];
    for i in 0u64..4 {
        let time = i * 12_000_000;
        let duration = if i == 3 { 22_000_000 } else { 12_000_000 };
        let us = |ns: u64| ns as f64 / 1000.;
        events.push(json!({"ph":"X","pid":1,"tid":1,"name":"Frame","cat":"insights.frame","ts":us(time),"dur":us(duration),"args":{"frame_id":i,"domain":"cpu"}}));
        if i == 0 {
            events.push(json!({"ph":"i","s":"p","pid":1,"tid":1,"name":"Street","cat":"insights.checkpoint","ts":us(time)}));
        }
        events.push(json!({"ph":"X","pid":1,"tid":1,"name":"Draw","ts":us(time + 1000),"dur":us(1000),"args":{"domain":"cpu","pass_id":9,"frame_id":i}}));
        events.push(json!({"ph":"X","pid":1,"tid":1,"name":"QueueSubmit","ts":us(time + 3000),"dur":us(2000),"args":{"domain":"cpu","submit_id":i,"frame_id":i}}));
        if i == 3 {
            events.push(json!({"ph":"i","s":"p","pid":1,"tid":1,"name":"Create","cat":"insights.resource","ts":us(time + 7000),"args":{"resource_id":1,"bytes":1024,"created":true}}));
        }
        events.push(json!({"ph":"C","pid":1,"tid":1,"name":"DrawCalls","ts":us(time),"args":{"value":i as f64,"unit":"count"}}));
        events.push(json!({"ph":"X","pid":1,"tid":2,"cat":"gpu","name":"Draw","ts":us(time + 10000),"dur":us(duration - 15000),"args":{"domain":"gpu","pass_id":9,"frame_id":i,"submit_id":i}}));
    }
    let trace = json!({
        "insights": { "run_id": "first", "frame_source": "engine" },
        "traceEvents": events
    });
    fs::write(d.join("trace.json"), serde_json::to_vec(&trace).unwrap()).unwrap();

    let a = json_cmd(d, &["analyze", "trace.json"], 0);
    assert_eq!(a["scheduling"]["submit_count"], 4);
    assert_eq!(a["scheduling"]["submit_to_gpu_p95_ns"], 5000);
    assert_eq!(
        a["episodes"][0]["evidence"]["contributors"][0]["self_delta_ns"],
        10_000_000
    );
    assert_eq!(a["episodes"][0]["phase"], "Street");
    assert_eq!(a["resources"]["allocated_bytes"], 1024);
    let diff = json_cmd(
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
            "--domain",
            "all",
            "--marker",
            "Frame",
        ],
        0,
    );
    assert_eq!(
        json_cmd(d, &["links", "."], 0)[0]["binding"]["domain"],
        "cpu"
    );
    let before = fs::read(d.join("insights.manifest.json")).unwrap();
    for domain in ["gpu", "all"] {
        let out = invoke(
            d,
            &[
                "bind",
                "insights.manifest.json",
                "linked.rdc",
                "--frame",
                "3",
                "--marker",
                "CommandBuffer",
                "--marker",
                "Draw",
                "--event",
                "90",
                "--domain",
                domain,
            ],
            1,
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("exact marker path"));
        assert_eq!(fs::read(d.join("insights.manifest.json")).unwrap(), before);
    }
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
    let links = json_cmd(d, &["links", "."], 0);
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
    let c = json_cmd(d, &["compare", "base.csv", "head.csv"], 0);
    assert!(
        c["warnings"][0]
            .as_str()
            .unwrap()
            .contains("Different applications")
    );
    let c = json_cmd(d, &["compare", "base.json", "head.json"], 0);
    assert_eq!(c["markers"].as_array().unwrap().len(), 2);
    assert!(c["markers"][0]["head"].is_null() && c["markers"][1]["base"].is_null());
}

#[test]
fn direct_rdc_analyze_compare_and_replay_via_python_backend() {
    let Some(python) = std::env::var_os("PATH").and_then(|path_var| {
        let names: &[&str] = if cfg!(windows) {
            &["python.exe", "python3.exe"]
        } else {
            &["python3", "python"]
        };
        std::env::split_paths(&path_var).find_map(|dir| {
            names
                .iter()
                .map(|n| dir.join(n))
                .find(|p| p.is_absolute() && insights_tools::is_executable(p))
        })
    }) else {
        return;
    };

    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let cache_dir = d.join("cache");
    let fake_rd = r#"
from types import SimpleNamespace as Data
import os

ResultCode = Data(Succeeded=0)
GlobalEnvironment = ReplayOptions = Data
ActionFlags = Data(Drawcall=1, PushMarker=128)
GPUCounter = Data(EventGPUDuration=1)
CompType = Data(Float=1)

def InitialiseReplay(*args): pass
def ShutdownReplay(): pass

def _a(eid, name, flags, children=None, indices=0, instances=0):
    return Data(eventId=eid, children=children or [], GetName=lambda _: name,
                flags=flags, numIndices=indices, numInstances=instances)

class Controller:
    def __init__(self, dur):
        self.dur = dur
    def GetStructuredFile(self): return None
    def GetAPIProperties(self): return Data(pipelineType="GraphicsAPI.Vulkan", vendor="GPUVendor.AMD")
    def GetRootActions(self):
        return [_a(10, "ShadowPass", ActionFlags.PushMarker, [_a(11, "DrawShadow", ActionFlags.Drawcall, indices=120, instances=1)])]
    def EnumerateCounters(self): return [GPUCounter.EventGPUDuration]
    def DescribeCounter(self, cid): return Data(resultType=CompType.Float, resultByteWidth=8, unit="CounterUnit.Seconds")
    def FetchCounters(self, cids):
        return [Data(eventId=11, counter=GPUCounter.EventGPUDuration, value=Data(d=self.dur))]
    def Shutdown(self): pass

class OpenCaptureFile:
    def __init__(self):
        self.dur = 0.004
    def OpenFile(self, path, *args):
        if os.path.basename(path).startswith("head"):
            self.dur = 0.007
        return 0
    def LocalReplaySupport(self): return True
    def DriverName(self): return "Vulkan"
    def OpenCapture(self, *args): return 0, Controller(self.dur)
    def Shutdown(self): pass
"#;
    fs::write(d.join("renderdoc.py"), fake_rd).unwrap();
    for name in ["base.rdc", "head.rdc"] {
        let mut bytes = b"RDOC\0\0\0\0".to_vec();
        bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
        bytes.extend_from_slice(&32_u32.to_le_bytes());
        let mut version = [0_u8; 16];
        version[..5].copy_from_slice(b"v1.34");
        bytes.extend_from_slice(&version);
        fs::write(d.join(name), bytes).unwrap();
    }

    let run_json = |args: &[&str]| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_insights"))
            .current_dir(d)
            .env("PYTHONPATH", d)
            .env("INSIGHTS_RENDERDOC_PYTHON", &python)
            .env("INSIGHTS_RDC_CACHE_DIR", &cache_dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let analyzed = run_json(&["analyze", "base.rdc", "--format", "json"]);
    assert_eq!(analyzed["frames"]["count"], 1);
    assert_eq!(analyzed["frames"]["mean_ns"], 4_000_000.0);

    let compared = run_json(&[
        "compare", "base.rdc", "head.rdc", "--domain", "gpu", "--format", "json",
    ]);
    assert_eq!(compared["base_frames"]["mean_ns"], 4_000_000.0);
    assert_eq!(compared["head_frames"]["mean_ns"], 7_000_000.0);
    let pass = compared["markers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["path"][0] == "ShadowPass")
        .unwrap();
    assert_eq!(pass["mean_delta_ns"], 3_000_000.0);

    let replayed = run_json(&["replay", "base.rdc", "--event", "11"]);
    assert_eq!(replayed["actions"].as_array().unwrap().len(), 1);
    assert_eq!(replayed["actions"][0]["event"], 11);
    assert_eq!(replayed["actions"][0]["gpu_ns"], 4_000_000);
}

#[test]
fn markdown_escapes_marker_names_and_link_paths_once() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::write(
        d.join("trace.json"),
        r#"[
            {"ph":"X","name":"Frame","cat":"insights.frame","tid":1,"ts":0,"dur":10000,"args":{"frame_id":1}},
            {"ph":"X","name":"Pass<A&B>","cat":"gpu","tid":2,"ts":100,"dur":9000},
            {"ph":"X","name":"Frame","cat":"insights.frame","tid":1,"ts":10000,"dur":40000,"args":{"frame_id":2}},
            {"ph":"X","name":"Pass<A&B>","cat":"gpu","tid":2,"ts":10100,"dur":39000}
        ]"#,
    )
    .unwrap();
    fs::write(d.join("a&b.rdc"), b"RDOC").unwrap();
    fs::write(
        d.join("insights.manifest.json"),
        r#"{
            "schema_version": 1,
            "name": "escape-test",
            "assets": [
                {"kind": "chrome_trace", "path": "trace.json", "primary": true},
                {"kind": "rdc", "path": "a&b.rdc"}
            ]
        }"#,
    )
    .unwrap();

    let analysis = invoke(d, &["analyze", "trace.json"], 0);
    assert!(String::from_utf8_lossy(&analysis.stdout).contains("Pass&lt;A&amp;B&gt;"));
    let links = invoke(d, &["links", "insights.manifest.json"], 0);
    assert!(String::from_utf8_lossy(&links.stdout).contains("a&amp;b.rdc"));
}

#[test]
fn doctor_reports_new_tools_and_clears_decode_cache() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    invoke(d, &["doctor", "--all-users"], 1);
    let cache_root = d.join("xdg_cache");
    let app_cache = cache_root.join("echo-insights");
    fs::create_dir_all(app_cache.join("perfetto")).unwrap();
    fs::create_dir_all(app_cache.join("tools")).unwrap();
    fs::write(
        app_cache
            .join("perfetto")
            .join("v1-0123456789abcdef0123456789abcdef.sqlite"),
        b"cached-db",
    )
    .unwrap();
    fs::write(
        app_cache.join("tools").join("trace_processor_shell"),
        b"keep-me",
    )
    .unwrap();

    let run_doctor = |extra: &[&str]| -> Value {
        let mut args = vec!["doctor", "--format", "json"];
        args.extend_from_slice(extra);
        let mut command = Command::new(env!("CARGO_BIN_EXE_insights"));
        // --clear-cache must never reach an override inherited from the host.
        for (var, _) in std::env::vars_os() {
            if var
                .to_string_lossy()
                .to_ascii_uppercase()
                .ends_with("_CACHE_DIR")
            {
                command.env_remove(var);
            }
        }
        let out = command
            .env("INSIGHTS_PIX_CACHE_DIR", d.join("overrides"))
            .env("INSIGHTS_ETL_CACHE_DIR", d.join("overrides"))
            .current_dir(d)
            .env("XDG_CACHE_HOME", &cache_root)
            .env("XDG_CONFIG_HOME", d.join("cfg"))
            .env("LOCALAPPDATA", &cache_root)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let before = run_doctor(&[]);
    let tool_names: Vec<&str> = before["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"Perfetto Trace Processor"));
    assert!(tool_names.contains(&"Nsight GPU Trace CLI"));
    assert!(tool_names.contains(&"PIX CLI"));
    assert!(tool_names.contains(&"JDK Flight Recorder CLI"));
    assert!(tool_names.contains(&"JDK Mission Control"));
    assert_eq!(before["decode_cache"]["files"], 1);
    assert_eq!(before["decode_cache"]["bytes"], 9);

    let after = run_doctor(&["--clear-cache"]);
    assert_eq!(after["decode_cache"]["files"], 0);
    assert_eq!(after["decode_cache"]["bytes"], 0);
    assert!(
        app_cache
            .join("tools")
            .join("trace_processor_shell")
            .is_file(),
        "--clear-cache must preserve managed tool binaries"
    );

    // The desktop's storage preference is shared with doctor. The two PIX
    // formats and ETL may share one flat override without duplicate counts.
    let config = d.join("cfg/echo-insights");
    let chosen = d.join("custom decode");
    let overrides = d.join("overrides");
    for dir in [
        &config,
        &chosen.join("rdc"),
        &chosen.join("pix"),
        &overrides,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        config.join("storage.json"),
        json!({ "cache": chosen }).to_string(),
    )
    .unwrap();
    let key = "v2-0123456789abcdef0123456789abcdef";
    let active = [
        chosen.join(format!("rdc/{key}.json")),
        overrides.join(format!("{key}.csv")),
        overrides.join(format!("{key}.json")),
    ];
    let retained = [
        chosen.join(format!("pix/{key}.csv")),
        app_cache.join(format!("perfetto/{key}.sqlite")),
        overrides.join("other.csv"),
    ];
    for path in active.iter().chain(&retained) {
        fs::write(path, b"data").unwrap();
    }
    let report = run_doctor(&[]);
    assert_eq!(
        report["decode_cache"],
        json!({ "path": chosen, "files": 3, "bytes": 12 })
    );
    assert_eq!(run_doctor(&["--clear-cache"])["decode_cache"]["files"], 0);
    assert!(active.iter().all(|p| !p.exists()));
    assert!(retained.iter().all(|p| p.is_file()));
}

#[test]
fn missing_trace_processor_fails_cleanly_in_non_interactive_mode() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let trace = d.join("sample.pftrace");
    fs::write(&trace, b"dummy-pftrace").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_insights"))
        .current_dir(d)
        .env("INSIGHTS_TRACE_PROCESSOR", d.join("nonexistent-tp"))
        .env("INSIGHTS_AUTO_DOWNLOAD_TRACE_PROCESSOR", "0")
        .env("PATH", "")
        .env("HOME", d.join("empty-home"))
        .env("XDG_CACHE_HOME", d.join("empty-cache"))
        .env("LOCALAPPDATA", d.join("empty-cache"))
        .args(["analyze", "sample.pftrace"])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("trace_processor") || stderr.contains("Trace Processor"),
        "expected actionable Trace Processor error, got: {stderr}"
    );
}
