# Vendored components

Echo Insights includes selected files for its optional native readers. Each component keeps its upstream license. The [project license](../README.md#license) applies to Echo Insights' own code.

| Directory | Upstream revision | License | Used by |
| --- | --- | --- | --- |
| [tracy](tracy/) | [Tracy v0.11.1](https://github.com/wolfpld/tracy/tree/v0.11.1) | [BSD-3-Clause](tracy/LICENSE) | `insights-tracy` reads Tracy captures with TracyWorker, TracyFileRead and the bundled compression code. |
| [tracy/zstd](tracy/zstd/) | [Zstandard 1.5.6](https://github.com/facebook/zstd/tree/v1.5.6), bundled with Tracy | [BSD-3-Clause](tracy/zstd/LICENSE) | `insights-zstd-sys` builds the compression library used by the native readers. |
| [libamdrdf](libamdrdf/) | [GPUOpen libamdrdf at 1f13ba8](https://github.com/GPUOpen-Drivers/libamdrdf/tree/1f13ba88fa0753d908d5fba82fe4483406267b80) | [MIT](libamdrdf/LICENSE) | `insights-rgp` reads RDF chunks. |

Tracy also bundles [LZ4](tracy/public/common/tracy_lz4.cpp), [xxHash](tracy/server/tracy_xxhash.h), [pdqsort](tracy/server/tracy_pdqsort.h) and [robin-hood-hashing](tracy/server/tracy_robin_hood.h). Their files include separate license notices. Keep those notices with the files.

Files under `third_party/` are kept unmodified; build-time safety patches (such as `crates/insights-tracy/patches/tracy_worker_bounds.patch`) are applied to temporary copies inside Cargo's `OUT_DIR`.
