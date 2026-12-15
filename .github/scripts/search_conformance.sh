#!/usr/bin/env bash
# Web search conformance (NODE_SIDECARS SC11, C1) on a Windows runner: the recorded search cases
# against the stand-in node, then against the native search service once ragon-rs/websearch
# exists (built, started on 127.0.0.1:8888, `--bind` its one argument, `/healthz` its readiness).
# Until then the live cases are skipped with a notice. Usage: search_conformance.sh <python>
set -euo pipefail
py="$1"
crate=ragon-rs/websearch
url=http://127.0.0.1:8888
"$py" -m pytest tests/test_sidecar_conformance.py -k search -q -rfE -p no:cacheprovider
if [ ! -f "$crate/Cargo.toml" ]; then
  echo "::notice::the native search service is not built yet ($crate absent): live search cases skipped"
  "$py" -m pytest tests/test_sidecar_search_conformance.py -q -rfEs -p no:cacheprovider
  exit 0
fi
target="${RUNNER_TEMP:-/tmp}/websearch-target"
cargo build --release --manifest-path "$crate/Cargo.toml" --target-dir "$target"
"$target/release/ragon-websearch" --bind 127.0.0.1:8888 > "$target/service.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2> /dev/null || true; tail -n 40 "$target/service.log"' EXIT
for _ in $(seq 60); do
  curl -sf "$url/healthz" > /dev/null && break
  sleep 1
done
RAGON_SIDECAR_SEARCH_URL="$url" "$py" -m pytest tests/test_sidecar_search_conformance.py -q -rfEs -p no:cacheprovider
