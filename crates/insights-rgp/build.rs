use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let rdf_dir = manifest_dir
        .join("../../third_party/libamdrdf/rdf")
        .canonicalize()
        .expect("vendored third_party/libamdrdf/rdf directory must exist");
    let zstd_include = PathBuf::from(
        env::var("DEP_INSIGHTS_ZSTD_INCLUDE")
            .expect("insights-zstd-sys must export DEP_INSIGHTS_ZSTD_INCLUDE"),
    );
    // upstream `amdrdf.cpp` includes `<zstd/zstd.h>`, which resolves via the parent of `zstd/`.
    let zstd_parent = zstd_include
        .parent()
        .expect("DEP_INSIGHTS_ZSTD_INCLUDE must have a parent directory");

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
        .include(zstd_parent)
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
