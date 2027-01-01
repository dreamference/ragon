#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared
set -eu

platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-unknown}
receipt() {
    local rc=$? result=PASS
    if [ "$rc" -ne 0 ]; then result=FAIL; fi
    printf 'RUN-RESULT issue=4574 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [ "$result" = PASS ] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo/ragon-docs-rs"
# The test runs the real PDF test in a child with the release gate set and PDFium unset.
cargo test --locked --test index -- --exact --include-ignored the_release_gate_rejects_missing_pdfium
