#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none
# Tracker #4791: prove an unreadable chat-repos/index.json is never overwritten by
# /api/repos/open, /api/repos/main, or record_app_thread.
set -euo pipefail

script_repo=$(cd "$(dirname "$0")/.." && pwd -P) || exit 1
RUN_REPO=${RUN_REPO:-$script_repo}
issue=${RUN_ISSUE:-4791}
if [[ -z "${RUN_PLATFORM:-}" ]]; then
    case "$(uname -s)" in
        Darwin) platform=mac ;;
        Linux) platform=linux ;;
        *) platform=$(uname -s | tr '[:upper:]' '[:lower:]') ;;
    esac
else
    platform=$RUN_PLATFORM
fi
if [[ -z "${RUN_HEAD:-}" ]]; then
    head=$(git -C "$RUN_REPO" rev-parse HEAD) || exit 1
else
    head=$RUN_HEAD
fi

result=FAIL
done_flag=0
work=""
own_evidence=0
evidence_dir=${RUN_EVIDENCE:-}

finish() {
    local rc=$?
    trap - EXIT TERM HUP INT
    if [[ -n "$work" && -d "$work" ]]; then
        chmod -R u+w "$work" 2>/dev/null || true
        rm -rf -- "$work" || rc=1
    fi
    if [[ "$own_evidence" -eq 1 && -n "$evidence_dir" && -d "$evidence_dir" ]]; then
        rm -rf -- "$evidence_dir" || true
    fi
    if [[ "$rc" -ne 0 || "$done_flag" -ne 1 || "$result" != "PASS" ]]; then
        result=FAIL
        rc=1
    fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' \
        "$issue" "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'result=FAIL; done_flag=0; exit 1' TERM HUP INT

[[ "$issue" == "4791" ]] || exit 1
[[ "$head" =~ ^[0-9a-f]{40}$ ]] || exit 1
[[ -d "$RUN_REPO/ragon-rs/web" ]] || exit 1

if [[ -n "$evidence_dir" ]]; then
    mkdir -p "$evidence_dir" || exit 1
    evidence_dir=$(cd "$evidence_dir" && pwd -P) || exit 1
else
    own_evidence=1
    evidence_dir=$(mktemp -d "${TMPDIR:-/tmp}/ragon-evidence-4791.XXXXXX") || exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4791.XXXXXX") || exit 1
work=$(cd "$work" && pwd -P) || exit 1
mkdir -p "$work/repo" "$work/home" || exit 1

# Stage the standalone crate and its sibling path dependencies out of read-only RUN_REPO
# without ragon-rs/Cargo.toml, which belongs to the Codex workspace export.
(cd "$RUN_REPO" && tar -cf - ragon-rs tests/fixtures) | (cd "$work/repo" && tar -xf -) || exit 1
chmod -R u+w "$work/repo" || exit 1
rm -f "$work/repo/ragon-rs/Cargo.toml" || exit 1

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
command -v cargo >/dev/null 2>&1 || { echo "cargo not found on PATH" >&2; exit 1; }
command -v git >/dev/null 2>&1 || { echo "git not found on PATH" >&2; exit 1; }

log="$evidence_dir/cargo-test-4791.log"
(
    cd "$work/repo/ragon-rs/web" || exit 1
    HOME="$work/home" \
    CARGO_TARGET_DIR="$work/target" \
    CARGO_INCREMENTAL=0 \
    CARGO_TERM_COLOR=never \
    cargo test --lib chat_repos::tests::an_unreadable_index_is_never_saved_over -- --exact --nocapture
) >"$log" 2>&1 || {
    tail -n 60 "$log" >&2 || true
    exit 1
}

grep -q '^test chat_repos::tests::an_unreadable_index_is_never_saved_over \.\.\. ok$' "$log" || {
    echo "expected test pass line missing from cargo output" >&2
    tail -n 40 "$log" >&2 || true
    exit 1
}
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured;' "$log" || {
    echo "unexpected test counts in cargo output" >&2
    tail -n 40 "$log" >&2 || true
    exit 1
}

result=PASS
done_flag=1
