# Verify one nextest run, including the number of actual passes per group.
run_codex_proof() {
    local group expected filterset groups combined= result=0
    groups="$fixture/groups.tsv"
    cat > "$groups"
    while IFS=$'\t' read -r group expected filterset; do
        combined="${combined:+$combined | }($filterset)"
    done < "$groups"

    cd "$RUN_REPO"
    export NEXTEST_STATUS_LEVEL=pass CARGO_TERM_COLOR=never
    local log="$RUN_EVIDENCE/codex-test.log"
    # The runner takes its own private test tempdir under /tmp.
    env -u TMPDIR PYTHONPATH="$RUN_REPO" PYTHONDONTWRITEBYTECODE=1 \
        ragon-admin codex test --jobs 4 --test-threads 1 --memory-max 22G \
        -E "$combined" > "$log" 2>&1 || result=$?
    python3 - "$groups" "$log" <<'PY'
from pathlib import Path
import re
import sys

groups, log = map(Path, sys.argv[1:])
output = log.read_text(errors="replace")
passes = re.findall(r"^\s*PASS\s+\[[^\]\n]+\]\s+(\S+)\s+(\S+)\s*$", output, re.M)
expected_total = 0
all_passed = True
for row in groups.read_text().splitlines():
    group, expected, expression = row.split("\t")
    expected = int(expected)
    expected_total += expected
    selectors = re.findall(r"binary_id\(([^()]+)\)(?: & test\(=([^()]+)\))?", expression)
    count = sum(
        any(binary == target and (not name or name == test) for target, name in selectors)
        for binary, test in passes
    )
    print(f"{group}: {count}/{expected} passed")
    all_passed &= count == expected

summaries = re.findall(r"\b(\d+) tests? run: (\d+) passed", output)
for line in output.splitlines():
    if " tests run:" in line or " test run:" in line:
        print(line)
totals = tuple(sum(int(pair[index]) for pair in summaries) for index in (0, 1))
if not all_passed or totals != (expected_total, expected_total):
    print(f"Expected {expected_total} actual passes. See {log}.", file=sys.stderr)
    sys.exit(1)
PY
    return "$result"
}
