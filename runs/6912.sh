#!/usr/bin/env bash
# Tracker #6912: a chat refused while nobody was signed in is served by the first message after its account signs in.
# The named tests against stand-ins on loopback; no messenger account, model or GPU.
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
    printf 'RUN-RESULT issue=6912 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

if [[ -n ${RUN_ISSUE:-} && $RUN_ISSUE != 6912 ]]; then
    echo "Expected RUN_ISSUE=6912, got $RUN_ISSUE" >&2
    exit 1
fi
if [[ $source_head != "$head" || ! $head =~ ^[0-9a-f]{40}$ ]]; then
    echo "Expected source at $head, found $source_head" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6912.XXXXXX") || exit 1
work=$(cd "$work" && pwd -P) || exit 1
export CI=1 GIT_TERMINAL_PROMPT=0 CARGO_INCREMENTAL=0
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin"
mkdir -p "$work/source" || exit 1
tests=(
    a_refused_chat_is_answered_once_its_account_signs_in
    a_sign_in_before_the_hub_hears_of_the_refusal_still_serves_the_chat
    a_message_ahead_of_the_word_of_the_refusal_is_served_after_the_sign_in
    a_served_account_known_by_its_id_alone_serves_the_refused_chat
    a_sign_in_that_cannot_be_read_is_no_reason_to_ask_again
    an_account_that_signed_out_during_the_request_is_served_again_after_its_sign_in
    a_state_folder_whose_name_is_not_utf8_serves_the_refused_chat
)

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
            -p ragon-chat --test link &&
        TMPDIR="$work" cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
            --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
            -p ragon-chat --test link -- --exact "${tests[@]}"
    ) > "$work/log" 2>&1 &&
        [[ $(awk '/^test result: ok\./ { passed += $4; ignored += $8 } END { print passed + 0, ignored + 0 }' "$work/log") == "${#tests[@]} 0" ]]; then
        result=PASS
    fi
    if [[ -n ${RUN_EVIDENCE:-} ]]; then
        mkdir -p "$RUN_EVIDENCE" && cp "$work/log" "$RUN_EVIDENCE/6912.log" || result=FAIL
    fi
    tail -n 40 "$work/log" 2>/dev/null || true
fi
