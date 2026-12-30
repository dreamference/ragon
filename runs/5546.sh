#!/usr/bin/env bash
# est_minutes=20 needs=clean-install platform=linux,spark
# Inventory the source pin and run the selected environmental tests from a prebuilt nextest archive.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5546 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
[[ -n ${RUN_BUILD_REPO:-} && -n ${RUN_CODEX_GIT:-} ]] ||
    block_run 'stage the release checkout and a local Git repository containing its Codex pin'
[[ $(git -C "$RUN_BUILD_REPO" rev-parse --verify HEAD) == "$RUN_HEAD" ]] ||
    { echo 'The release checkout does not match RUN_HEAD'; exit 1; }
pin=$(git -C "$RUN_BUILD_REPO" rev-parse "$RUN_HEAD:codex")
command -v python3 >/dev/null || block_run 'Python 3.11 or newer is required'
git -C "$RUN_CODEX_GIT" cat-file -e "$pin^{commit}" 2>/dev/null ||
    block_run 'the Codex Git repository lacks the release pin'
git -C "$RUN_BUILD_REPO" show "$RUN_HEAD:codex-tests/ragon-skips.toml" > "$fixture/skips.toml"
git -C "$RUN_BUILD_REPO" grep -nE 'ragon-admin codex test|codex-windows-sandbox' "$RUN_HEAD" -- .github/workflows \
    > "$RUN_EVIDENCE/ragon-workflows.txt" || [[ $? == 1 ]]
python3 "$RUN_REPO/runs/5546.py" "$RUN_CODEX_GIT" "$pin" "$fixture/skips.toml" "$RUN_EVIDENCE"

require_throwaway_vm || block_run 'environment cases need a clean throwaway Linux guest'
[[ -n ${RUN_KIT:-} && -f $RUN_KIT/manifest.json ]] || block_run 'stage the matching prebuilt nextest kit'
require_kit
archive=$RUN_KIT/codex-proof.tar.zst
[[ -s $archive ]] || block_run 'the prebuilt nextest archive is unavailable'
workspace=$RUN_KIT/codex-export/codex-rs
[[ -f $workspace/Cargo.toml ]] || block_run 'stage the archive workspace export beside the binaries'
command -v cargo-nextest >/dev/null || block_run 'cargo-nextest is unavailable'
if [[ ! -s $RUN_EVIDENCE/env-filter.txt ]]; then
    block_run 'the release skip list has no environment selectors to exercise'
fi
mkdir "$fixture/home" "$fixture/extract"
export HOME="$fixture/home" CARGO_TERM_COLOR=never
# Run the pinned test programs from the supplied archive without compiling the product.
cargo-nextest nextest run --archive-file "$archive" --extract-to "$fixture/extract" \
    --workspace-remap "$workspace" --status-level pass --test-threads 1 --no-tests fail \
    -E "$(cat "$RUN_EVIDENCE/env-filter.txt")" > "$RUN_EVIDENCE/nextest.log" 2>&1 ||
    { tail -n 20 "$RUN_EVIDENCE/nextest.log"; exit 1; }
python3 - "$RUN_EVIDENCE/env-cases.txt" "$RUN_EVIDENCE/nextest.log" <<'PY'
from pathlib import Path
import re
import sys

expected, log = map(Path, sys.argv[1:])
passed = re.findall(r"^\s*PASS\s+\[[^\]\n]+\]\s+(\S+)\s+(\S+)\s*$",
                    log.read_text(encoding="utf-8"), re.MULTILINE)
if sorted(f"{target} {test}" for target, test in passed) != sorted(expected.read_text().splitlines()):
    sys.exit("The nextest passes do not match every environment selector")
print(f"{len(passed)} environment cases passed")
PY
finish_run
