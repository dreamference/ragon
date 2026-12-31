#!/usr/bin/env bash
# Tracker #4828: Signal migration waits for an acknowledged answer over the binding.
# Stand-ins on loopback; no messenger account, model or GPU.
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
    printf 'RUN-RESULT issue=4828 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

if [[ -n ${RUN_ISSUE:-} && $RUN_ISSUE != 4828 ]]; then
    echo "Expected RUN_ISSUE=4828, got $RUN_ISSUE" >&2
    exit 1
fi
if [[ $source_head != "$head" || ! $head =~ ^[0-9a-f]{40}$ ]]; then
    echo "Expected source at $head, found $source_head" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4828.XXXXXX") || exit 1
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
    printf '[workspace]\nresolver = "2"\nmembers = ["signal"]\n' > "$work/source/ragon-rs/Cargo.toml" || exit 1
    cp "$work/source/codex-patches/Cargo.lock" "$work/source/ragon-rs/Cargo.lock" || exit 1
    # The build keeps the machine's temporary folder: a compiler cache server it starts outlives this run.
    if (
        cd "$work/source/ragon-rs" &&
        cargo test --no-run --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-signal --test migrate_command --test daemon &&
        TMPDIR="$work" cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-signal --test migrate_command &&
        TMPDIR="$work" cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-signal --test daemon -- --exact \
            a_bound_bridge_answers_with_its_key_and_falls_back_to_the_cookie_when_it_is_refused &&
        TMPDIR="$work" cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-signal --lib -- \
            sync_notices_use_an_in_memory_generation_and_wait_while_airgapped \
            dropped_notifications_are_told_to_the_owner_once_and_counted_in_the_status \
            a_later_text_part_proves_the_binding_when_the_first_is_refused \
            an_answer_attachment_proves_the_binding_when_the_preview_is_refused \
            an_approved_answer_file_proves_the_binding_only_when_taken \
            without_an_answer_the_cookie_stays_and_a_second_run_finishes
    ) > "$work/log" 2>&1 &&
        [[ $(awk '/^test result: ok\./ { passed += $4; ignored += $8 } END { print passed + 0, ignored + 0 }' "$work/log") == "14 0" ]]; then
        result=PASS
    fi
    if [[ -n ${RUN_EVIDENCE:-} ]]; then
        mkdir -p "$RUN_EVIDENCE" && cp "$work/log" "$RUN_EVIDENCE/4828.log" || result=FAIL
    fi
    tail -n 40 "$work/log" 2>/dev/null || true
fi
