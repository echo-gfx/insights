#!/usr/bin/env bash
# Cross the C ABI, compare independent captures and inspect a selected pass.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked -p insights-sdk -p insights-cli --no-default-features
sdk=crates/insights-sdk
bin="$PWD/target/debug/insights"
c++ -std=c++17 -Wall -Wextra -Werror -I "$sdk/include" "$sdk/examples/engine.cpp" \
    -L target/debug -linsights_sdk -Wl,-rpath,"$PWD/target/debug" -o target/debug/engine-sample
mkdir -p target/engine-check
base=$("$bin" capture fixtures/capture.toml)
head=$("$bin" capture fixtures/capture.toml --frame 70)
"$bin" compare "$base" "$head" -o target/engine-check/comparison.md
"$bin" compare "$base" "$head" --format json -o target/engine-check/comparison.json
"$bin" analyze "$head" --format json -o target/engine-check/analysis.json
"$bin" links "$head" --format json -o target/engine-check/links.json
"$bin" report "$head" --base "$base" -o target/engine-check/report.html
python3 - <<'PY'
from pathlib import Path
import json
def load(name):
    return json.loads((Path('target/engine-check') / (name + '.json')).read_text())
c, a = load('comparison'), load('analysis')
assert 'status' not in c and c['base_frames']['count'] == c['head_frames']['count'] == 160
assert c['base_frames']['p95_ns'] == c['head_frames']['p95_ns']
assert a['frames']['over_budget'] == 3
assert a['resources']['allocated_bytes'] == 3 * 1048576
assert a['scheduling']['submit_count'] == 160
assert [e['worst_frame'] for e in a['episodes']] == [70, 110, 150]
assert all(e['kind'] == 'periodic' for e in a['episodes'])
assert all(e['evidence']['contributors'][0]['self_delta_ns'] == 19000000 for e in a['episodes'])
assert a["scheduling"]["submit_to_gpu_p95_ns"] == 200000
assert any(v["path"] == ["GBuffer"] and v["domain"] == "gpu"
           and v["head"]["call_count"] == 160 and v["mean_delta_ns"] == 0 for v in c["markers"])
assert load("links") == []  # The primary file is never its own attachment.
PY
python3 scripts/check-replay.py "$bin"
cat target/engine-check/comparison.md
