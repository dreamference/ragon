#!/usr/bin/env bash
# Tracker #5507: a stopped bridge takes and marks nothing, and delivers it once paired again.
# The named test against stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
set -uo pipefail

result=FAIL
work=
repo=${RUN_REPO:-}
if [[ -z $repo ]]; then
    repo=$(cd "$(dirname "$0")/.." 2>/dev/null && pwd -P) || repo=.
fi
platform=${RUN_PLATFORM:-}
if [[ -z $platform ]]; then
    case $(uname -s 2>/dev/null) in
        Darwin) platform=mac ;;
        *) platform=linux ;;
    esac
fi
source_head=$(git -C "$repo" rev-parse HEAD 2>/dev/null || cat "$repo/.ragon-commit" 2>/dev/null || echo "${RUN_HEAD:-unknown}")
head=${RUN_HEAD:-$source_head}

finish() {
    local rc=1
    trap - EXIT
    if [[ -n $work && -d $work ]]; then
        chmod -R u+rwX "$work" 2>/dev/null || true
        rm -rf -- "$work" 2>/dev/null || true
    fi
    if [[ $result == PASS ]]; then
        rc=0
    fi
    printf 'RUN-RESULT issue=5507 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

if [[ -n ${RUN_ISSUE:-} && $RUN_ISSUE != 5507 ]]; then
    echo "Expected RUN_ISSUE=5507, got $RUN_ISSUE" >&2
    exit 1
fi
if [[ $source_head != "$head" || ! $head =~ ^[0-9a-f]{40}$ ]]; then
    echo "Expected source at $head, found $source_head" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-5507.XXXXXX") || exit 1
work=$(cd "$work" && pwd -P) || exit 1
export CI=1 GIT_TERMINAL_PROMPT=0 CARGO_INCREMENTAL=0
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin"
mkdir -p "$work/source" || exit 1

if (cd "$repo" && tar --exclude=target -cf - ragon-rs tests/fixtures codex-patches/Cargo.lock) |
    tar -xf - -C "$work/source" &&
    chmod -R u+rwX "$work/source"; then
    # As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
    for manifest in "$work"/source/ragon-rs/*/Cargo.toml; do
        sed '/^\[workspace\]$/d' "$manifest" > "$work/manifest" && cat "$work/manifest" > "$manifest" || exit 1
    done
    printf '[workspace]\nresolver = "2"\nmembers = ["chat"]\n' > "$work/source/ragon-rs/Cargo.toml" || exit 1
    cp "$work/source/codex-patches/Cargo.lock" "$work/source/ragon-rs/Cargo.lock" || exit 1
    # The build keeps the machine's temporary folder: a compiler cache server it starts outlives this run.
    if (
        cd "$work/source/ragon-rs" &&
        cargo test --no-run --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-chat --test accounts &&
        TMPDIR="$work" cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-chat --test accounts -- \
            a_stopped_bridge_does_not_consume_reports_before_re_pairing poll_interrupted_by_sign_in
    ) > "$work/log" 2>&1 &&
        [[ $(awk '/^test result: ok\./ { passed += $4; ignored += $8 } END { print passed + 0, ignored + 0 }' "$work/log") == "6 0" ]]; then
        result=PASS
    fi
    if [[ -n ${RUN_EVIDENCE:-} ]]; then
        mkdir -p "$RUN_EVIDENCE" && cp "$work/log" "$RUN_EVIDENCE/5507.log" || result=FAIL
    fi
    tail -n 40 "$work/log" 2>/dev/null || true
fi
