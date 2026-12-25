#!/usr/bin/env bash
# Optional Linux checks with real, locally installed producers. No downloads.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  tracy)
    : "${TRACY_SRC:?Set TRACY_SRC to an absolute Tracy 0.11.1 source directory}"
    cargo build --locked -p insights-cli -p insights-sdk --no-default-features --features insights-cli/tracy
    c++ -O1 -std=c++20 -DTRACY_ENABLE -DTRACY_ONLY_LOCALHOST -DTRACY_NO_BROADCAST \
        -I "$TRACY_SRC/public" -I crates/insights-sdk/include crates/insights-sdk/examples/tracy.cpp \
        "$TRACY_SRC/public/TracyClient.cpp" -L target/debug -linsights_sdk \
        -Wl,-rpath,"$PWD/target/debug" -lpthread -ldl -o target/debug/tracy-sample
    ;;
  mangohud)
    cargo build --locked -p insights-cli --no-default-features
    ;;
  *) echo 'Expected tracy or mangohud' >&2; exit 1 ;;
esac
bin="$PWD/target/debug/insights"
session=$("$bin" capture "fixtures/$1.toml")
"$bin" summary "$session" --format json -o "$session/summary.json"
if [[ "$1" == tracy ]]; then
    "$bin" export "$session/trace.tracy" -o "$session/official.csv"
    "$bin" summary "$session/official.csv" --format json -o "$session/export.json"
fi
python3 - "$session" "$1" <<'PY'
from pathlib import Path
import csv, json, math, sys

run = Path(sys.argv[1])
m = json.loads((run / "summary.json").read_text())
if sys.argv[2] == "tracy":
    assert m["frames"]["count"] == 120
    other = json.loads((run / "export.json").read_text())
    assert len(m["markers"]) == len(other["markers"]) == 1
    direct, exported = m["markers"][0], other["markers"][0]
    assert direct["path"] == exported["path"] == ["Draw units"]
    assert direct["stats"]["call_count"] == 120
    assert direct["stats"] == exported["stats"]
    print("Tracy native and CSV marker statistics match for 120 zones")
else:
    with (run / "frames.csv").open(encoding="utf-8-sig") as f:
        for line in f:
            if line.startswith("fps,frametime,"):
                break
        records = csv.DictReader(f, fieldnames=line.strip().split(","))
        ns = sorted(int(float(row["frametime"]) * 1e6 + 0.5) for row in records)
    assert m["source"] == "mango_hud"
    assert len(ns) == m["frames"]["count"] and len(ns) > 0
    assert ns[math.ceil(.95*len(ns))-1] == m["frames"]["p95_ns"]
    print("MangoHud frame count and P95 match for", len(ns), "samples")
PY
