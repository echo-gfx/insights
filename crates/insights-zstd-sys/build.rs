use std::env;
use std::path::PathBuf;

const ZSTD_SOURCES: &[&str] = &[
    "common/debug.c",
    "common/entropy_common.c",
    "common/error_private.c",
    "common/fse_decompress.c",
    "common/pool.c",
    "common/threading.c",
    "common/xxhash.c",
    "common/zstd_common.c",
    "compress/fse_compress.c",
    "compress/hist.c",
    "compress/huf_compress.c",
    "compress/zstd_compress.c",
    "compress/zstd_compress_literals.c",
    "compress/zstd_compress_sequences.c",
    "compress/zstd_compress_superblock.c",
    "compress/zstd_double_fast.c",
    "compress/zstd_fast.c",
    "compress/zstd_lazy.c",
    "compress/zstd_ldm.c",
    "compress/zstd_opt.c",
    "compress/zstdmt_compress.c",
    "decompress/huf_decompress.c",
    "decompress/zstd_ddict.c",
    "decompress/zstd_decompress.c",
    "decompress/zstd_decompress_block.c",
    "dictBuilder/cover.c",
    "dictBuilder/divsufsort.c",
    "dictBuilder/fastcover.c",
    "dictBuilder/zdict.c",
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let zstd_dir = manifest_dir
        .join("../../third_party/tracy/zstd")
        .canonicalize()
        .expect("vendored third_party/tracy/zstd directory must exist");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:include={}", zstd_dir.display());

    let mut build = cc::Build::new();
    build
        .include(&zstd_dir)
        .include(zstd_dir.join("common"))
        .include(zstd_dir.join("compress"))
        .include(zstd_dir.join("decompress"))
        .include(zstd_dir.join("dictBuilder"))
        .define("ZSTD_DISABLE_ASM", "1")
        .define("XXH_NAMESPACE", "ZSTD_")
        .warnings(false);

    for rel in ZSTD_SOURCES {
        let src = zstd_dir.join(rel);
        println!("cargo:rerun-if-changed={}", src.display());
        build.file(src);
    }

    build.compile("insights_zstd");
}
