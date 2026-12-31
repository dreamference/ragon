#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5672 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_KIT:-} ]]; then
    require_kit
    RAGON_ASK_FACTS_BIN=$(linux_launcher)
fi
test -x "${RAGON_ASK_FACTS_BIN:?built launcher required}"
ragon=$(realpath "$RAGON_ASK_FACTS_BIN")
test "$(git -C "$RUN_REPO" rev-parse HEAD)" = "$RUN_HEAD"

mkdir -p "$fixture/home/.config/dreamference" "$fixture/codex"
settings="$fixture/home/.config/dreamference/config.toml"
cd "$fixture"
compose() {
    env -i PATH="$PATH" HOME="$fixture/home" CODEX_HOME="$fixture/codex" \
        DREAMFERENCE_RAGON_AIRGAPPED=on DREAMFERENCE_VLLM_HOST=http://127.0.0.1:1 \
        "$ragon" prompt show ask --composed
}
compose > "$RUN_EVIDENCE/unset.txt"
printf '[labs]\nask_release_facts = false\n' > "$settings"
compose > "$RUN_EVIDENCE/off.txt"
printf '[labs]\nask_release_facts = true\n' > "$settings"
compose > "$RUN_EVIDENCE/on.txt"

"${RUN_PYTHON:-python3}" - "$RUN_REPO" "$RUN_EVIDENCE" <<'PY'
import runpy
import sys
from pathlib import Path

repo, evidence = map(Path, sys.argv[1:])
runpy.run_path(str(repo / "tests/test_ask_release_facts.py"))[
    "test_ask_release_facts_match_the_release_docs"
]()
off = (evidence / "off.txt").read_bytes()
assert (evidence / "unset.txt").read_bytes() == off
heading = b"\n\n# Ragon capabilities in this release\n"
assert heading not in off
on = (evidence / "on.txt").read_bytes()
assert on.startswith(off + heading)
sheet = on[len(off):]
assert len(sheet) <= 2048
rows = (repo / "ragon-rs/prompts/ask-facts.tsv").read_bytes().splitlines()
expected = [b"- " + fact for scope, _, fact in (row.split(b"\t") for row in rows)
            if scope in {b"all", b"linux"}]
assert [line for line in sheet.splitlines() if line.startswith(b"- ")] == expected
PY
finish_run
