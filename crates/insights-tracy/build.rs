use std::env;
use std::path::PathBuf;

const TRACY_SOURCES: &[&str] = &[
    "public/common/tracy_lz4.cpp",
    "public/common/tracy_lz4hc.cpp",
    "public/common/TracySocket.cpp",
    "public/common/TracyStackFrames.cpp",
    "public/common/TracySystem.cpp",
    "server/TracyMemory.cpp",
    "server/TracyMmap.cpp",
    "server/TracyPrint.cpp",
    "server/TracySysUtil.cpp",
    "server/TracyTaskDispatch.cpp",
    "server/TracyTextureCompression.cpp",
    "server/TracyThreadCompress.cpp",
    "server/TracyWorker.cpp",
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let tracy_dir = manifest_dir
        .join("../../third_party/tracy")
        .canonicalize()
        .expect("vendored third_party/tracy directory must exist");
    let zstd_include = PathBuf::from(
        env::var("DEP_INSIGHTS_ZSTD_INCLUDE")
            .expect("insights-zstd-sys must export DEP_INSIGHTS_ZSTD_INCLUDE"),
    );

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=ffi/capstone_stub/capstone.h");
    println!("cargo:rerun-if-changed=ffi/tracy_bridge.hpp");
    println!("cargo:rerun-if-changed=ffi/tracy_bridge.cpp");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .define("NO_PARALLEL_SORT", None)
        .define("TRACY_NO_STATISTICS", None)
        .include(manifest_dir.join("ffi/capstone_stub"))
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

    build.file(manifest_dir.join("ffi/tracy_bridge.cpp"));
    build.compile("insights_tracy_bridge");
}
