#!/usr/bin/env bash
# est_minutes=6
# needs=none
# platform=linux
# scope=shared
# kit=none
# Runs the named tests of the advisor's hook crate for one issue, without names all of the crate's; each must pass.
# Usage: source runs/advisor-crate.bash ISSUE [TEST...]   (by the run scripts of the issues, which set `receipt`)
# Needs python 3.11, cargo, git and the pinned codex checkout, or CODEX_MANIFEST naming its codex-rs/Cargo.toml.
set -uo pipefail
issue=${1:-unknown} head=unknown fixture='' result=FAIL
# Every end has a receipt, also one before the tests; only tests that all passed make it a PASS.
finish() {
    trap 'result=FAIL' HUP INT TERM
    trap - EXIT
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || result=FAIL; fi
    trap '' HUP INT TERM
    printf "$receipt\n" "$issue" "$result" "${RUN_PLATFORM:-linux}" "$head"
    # Without a number, exit in a trap repeats the status from before it.
    if [[ $result == PASS ]]; then exit 0; fi
    exit 1
}
trap finish EXIT
trap 'result=FAIL; exit 1' HUP INT TERM
[[ $# -ge 1 ]] || { echo "Usage: source runs/advisor-crate.bash ISSUE [TEST...]" >&2; exit 1; }
shift
cd "${RUN_REPO:-$(dirname "$0")/..}" || exit 1
head=${RUN_HEAD:-$(git rev-parse HEAD)} || { head=unknown; exit 1; }
fixture=$(mktemp -d) || { fixture=''; exit 1; }

crate_part() {
    local log=$fixture/rust.log crates=$fixture/tree/ragon-rs name
    mkdir "$fixture/tree" && git archive HEAD ragon-rs | tar -x -m -C "$fixture/tree" || return 1
    cp codex-patches/Cargo.lock "$crates/Cargo.lock" || return 1
    # The crate needs its neighbours and the versions of the Codex workspace, not the launcher.
    python3 - "$crates" "${CODEX_MANIFEST:-codex/codex-rs/Cargo.toml}" > "$fixture/Cargo.toml" <<'PY' || return 1
import json
import sys
import tomllib
from pathlib import Path

crates = Path(sys.argv[1])
versions = tomllib.loads(Path(sys.argv[2]).read_text())["workspace"]["dependencies"]
others = sorted(each.parent.name for each in crates.glob("*/Cargo.toml") if each.parent.name != "advise")
print(f'[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = {json.dumps(others)}\n[workspace.dependencies]')
for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
    given = versions[name] if isinstance(versions[name], dict) else {"version": versions[name]}
    print(f"{name} = {{ " + ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items()) + " }")
PY
    mv "$fixture/Cargo.toml" "$crates/Cargo.toml" || return 1
    (cd "$crates" || exit 1
        export CARGO_TARGET_DIR="${ADVISOR_TARGET:-$fixture/target}" CARGO_INCREMENTAL=0
        if declare -F advisor_check >/dev/null; then
            advisor_check "$@"
        else
            cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --no-fail-fast -- "$@"
        fi
    ) > "$log" 2>&1
    local rc=$?
    grep -E '^(error|test .*FAILED|test result)|panicked at' "$log" | head -n 60
    [[ $rc == 0 ]] || { tail -n 15 "$log"; return 1; }
    for name in "$@"; do
        grep -Eq "^test (.*::)?$name \.\.\. ok$" "$log" || { echo "did not pass: $name"; return 1; }
    done
}

if crate_part "$@"; then result=PASS; fi
