#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export INSIGHTS_SAMPLE_DIR="$PWD/target/real-traces"
mkdir -p "$INSIGHTS_SAMPLE_DIR"
verify_sample() {
    local file="$INSIGHTS_SAMPLE_DIR/$1"
    if [[ ! -f "$file" ]]; then
        curl -fsSL --retry 2 "$2" -o "$file"
    fi
    printf '%s  %s\n' "$3" "$file" | sha256sum --check
}
pfsum=9bde094387222bf3e3ceba59e7c3fc6506e768d211410ca0c3e175109e173563
verify_sample gpu_render_stages.pftrace "https://storage.googleapis.com/perfetto/test_data/gpu_render_stages.pftrace-$pfsum" "$pfsum"
rgp=https://raw.githubusercontent.com/FireBurn/OpenRGP/HEAD/test/data
verify_sample radv_gfx12_decode.rgp "$rgp/radv_gfx12_decode.rgp" a3604822c5d71090b6e4d2d02298f3f9882d097b309167a92e57d01b45bd5edd
verify_sample radv_rdna2_vkcube.rgp "$rgp/radv_rdna2_vkcube.rgp" d8d582a5b44df27bd2cd978562c54b5b6f84ca2bdca0d11cdbe06a17af985e0d
pm=https://raw.githubusercontent.com/GameTechDev/PresentMon/02aa0982242107ff8241bf05e814ffea397663be/Tests/Gold
verify_sample pm.csv "$pm/test_case_0.csv" 0036a3c35caa7fc06b13604484fcd1758bf1912ee53aa8416812b020f95d8993
verify_sample pm_v1.csv "$pm/test_case_0_v1.csv" c44407ee31bf829f241a8e64d5e8f5e5209d042b312c46f2da0bd26e330a979f
verify_sample pm_v2.csv "$pm/test_case_0_v2.csv" 46a596f04065f76364f37eaf9b5edc064132a71daa8e7650c29cf2ef537041af
if [[ -z "${INSIGHTS_TRACE_PROCESSOR:-}" ]] && ! command -v trace_processor_shell >/dev/null 2>&1; then
    cargo run --locked -p insights-cli --no-default-features -- doctor --download-trace-processor >/dev/null
fi
cargo test --locked -p insights-query --test public_traces -- --ignored --nocapture
