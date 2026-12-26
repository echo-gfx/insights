use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const TRACY_SOURCES: &[&str] = &[
    "public/common/tracy_lz4.cpp",
    "public/common/tracy_lz4hc.cpp",
    "public/common/TracySocket.cpp",
    "public/common/TracyStackFrames.cpp",
    "public/common/TracySystem.cpp",
    "server/TracyBroadcast.cpp",
    "server/TracyLocks.cpp",
    "server/TracyMemory.cpp",
    "server/TracyMmap.cpp",
    "server/TracyPrint.cpp",
    "server/TracySysUtil.cpp",
    "server/TracyTaskDispatch.cpp",
    "server/TracyTextureCompression.cpp",
    "server/TracyThreadCompress.cpp",
];

/// Applies a strict unified diff (`@@ -old_start,old_len +new_start,new_len @@`)
/// in pure Rust without requiring external `patch` or `git` binaries.
fn apply_unified_patch(source: &str, patch: &str) -> String {
    let trailing_newline = source.ends_with('\n');
    let src_lines: Vec<&str> = source.lines().collect();
    let patch_lines: Vec<&str> = patch.lines().collect();
    let mut out: Vec<&str> = Vec::with_capacity(src_lines.len() + 16);
    let mut src_idx = 0usize;
    let mut p_idx = 0usize;

    while p_idx < patch_lines.len() {
        let line = patch_lines[p_idx];
        if !line.starts_with("@@ ") {
            p_idx += 1;
            continue;
        }
        let header = line
            .strip_prefix("@@ -")
            .and_then(|rest| rest.split_once(" +"))
            .expect("valid unified diff hunk header");
        let old_start: usize = header
            .0
            .split(',')
            .next()
            .expect("hunk old start")
            .parse()
            .expect("numeric hunk old start");
        let target_idx = old_start.saturating_sub(1);
        assert!(
            target_idx >= src_idx && target_idx <= src_lines.len(),
            "patch hunk out of bounds at line {old_start}"
        );
        out.extend_from_slice(&src_lines[src_idx..target_idx]);
        src_idx = target_idx;
        p_idx += 1;

        while p_idx < patch_lines.len() && !patch_lines[p_idx].starts_with("@@ ") {
            let hline = patch_lines[p_idx];
            if let Some(ctx) = hline.strip_prefix(' ') {
                assert_eq!(
                    src_lines.get(src_idx).copied(),
                    Some(ctx),
                    "patch context mismatch at line {}",
                    src_idx + 1
                );
                out.push(src_lines[src_idx]);
                src_idx += 1;
            } else if let Some(removed) = hline.strip_prefix('-') {
                assert_eq!(
                    src_lines.get(src_idx).copied(),
                    Some(removed),
                    "patch removal mismatch at line {}",
                    src_idx + 1
                );
                src_idx += 1;
            } else if let Some(added) = hline.strip_prefix('+') {
                out.push(added);
            } else {
                panic!("unexpected patch line: {hline:?}");
            }
            p_idx += 1;
        }
    }

    out.extend_from_slice(&src_lines[src_idx..]);
    let mut result = out.join("\n");
    if trailing_newline {
        result.push('\n');
    }
    result
}

fn prepare_patched_worker(tracy_dir: &Path, patch_path: &Path, out_dir: &Path) -> PathBuf {
    let worker_src = tracy_dir.join("server/TracyWorker.cpp");
    println!("cargo:rerun-if-changed={}", worker_src.display());
    println!("cargo:rerun-if-changed={}", patch_path.display());

    let source = fs::read_to_string(&worker_src).expect("read vendored TracyWorker.cpp");
    let patch = fs::read_to_string(patch_path).expect("read tracy_worker_bounds.patch");
    let patched = apply_unified_patch(&source, &patch);
    let out_path = out_dir.join("TracyWorker.cpp");
    fs::write(&out_path, patched).expect("write patched TracyWorker.cpp");
    out_path
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let tracy_dir = dunce::canonicalize(manifest_dir.join("../../third_party/tracy"))
        .expect("vendored third_party/tracy directory must exist");
    let zstd_include =
        PathBuf::from(env::var("DEP_ZSTD_INCLUDE").expect("zstd-sys must export DEP_ZSTD_INCLUDE"));

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // TracySystem.cpp calls GetUserNameA (advapi32); Rust std only pre-links kernel32 et al.
        println!("cargo:rustc-link-lib=advapi32");
    }

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=ffi/capstone_stub/capstone.h");
    println!("cargo:rerun-if-changed=ffi/ppqsort_stub/ppqsort.h");
    println!("cargo:rerun-if-changed=ffi/tracy_bridge.hpp");
    println!("cargo:rerun-if-changed=ffi/tracy_bridge.cpp");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .define("NO_PARALLEL_SORT", None)
        .define("TRACY_NO_STATISTICS", None)
        .include(manifest_dir.join("ffi/capstone_stub"))
        .include(manifest_dir.join("ffi/ppqsort_stub"))
        .include(manifest_dir.join("ffi"))
        .include(&zstd_include)
        .include(tracy_dir.join("public/common"))
        .include(tracy_dir.join("server"))
        .warnings(false);

    for rel in TRACY_SOURCES {
        let src = tracy_dir.join(rel);
        println!("cargo:rerun-if-changed={}", src.display());
        build.file(src);
    }

    let patched_worker = prepare_patched_worker(
        &tracy_dir,
        &manifest_dir.join("patches/tracy_worker_bounds.patch"),
        &out_dir,
    );
    build.file(patched_worker);

    build.file(manifest_dir.join("ffi/tracy_bridge.cpp"));
    build.compile("insights_tracy_bridge");
}
