use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rdf_dir = dunce::canonicalize(manifest_dir.join("../../third_party/libamdrdf/rdf"))
        .expect("vendored third_party/libamdrdf/rdf directory must exist");
    let zstd_include =
        PathBuf::from(env::var("DEP_ZSTD_INCLUDE").expect("zstd-sys must export DEP_ZSTD_INCLUDE"));
    // Upstream `amdrdf.cpp` includes `<zstd/zstd.h>`; provide a tiny shim header
    // forwarding to the `zstd.h` exported by `zstd-sys` (portable across GCC/Clang/MSVC).
    let zstd_shim_root = out_dir.join("zstd_shim");
    let zstd_shim_dir = zstd_shim_root.join("zstd");
    fs::create_dir_all(&zstd_shim_dir).expect("create zstd shim include dir");
    let zstd_header = zstd_include
        .join("zstd.h")
        .to_string_lossy()
        .replace('\\', "/");
    fs::write(
        zstd_shim_dir.join("zstd.h"),
        format!("#include \"{zstd_header}\"\n"),
    )
    .expect("write zstd shim header");

    let amdrdf_cpp = rdf_dir.join("src/amdrdf.cpp");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=ffi/rgp_bridge.hpp");
    println!("cargo:rerun-if-changed=ffi/rgp_bridge.cpp");
    println!("cargo:rerun-if-changed={}", amdrdf_cpp.display());

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .define("RDF_BUILD_LIBRARY", None)
        .define("RDF_BUILD_STATIC", "1")
        .define("RDF_CXX_BINDINGS", "1")
        .include(rdf_dir.join("inc"))
        .include(manifest_dir.join("ffi"))
        .include(&zstd_shim_root)
        .include(&zstd_include)
        .warnings(false);

    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        build.define("RDF_PLATFORM_WINDOWS", "1");
    } else {
        build.define("RDF_PLATFORM_UNIX", "1");
    }

    build.file(amdrdf_cpp);
    build.file(manifest_dir.join("ffi/rgp_bridge.cpp"));
    build.compile("insights_rgp_bridge");
}
