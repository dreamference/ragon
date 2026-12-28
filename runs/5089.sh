#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# Tracker #5089, part codex-tests: cargo-nextest lists every test program of the workspace before it runs one,
# and a program with a main of its own that does not answer the listing ends the run for all of them (exit 104).
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
for program in ragon-delegate:programs ragon-safegit:programs ragon-node-locator:programs ragon-image-search:launcher; do
    package=${program%:*} log=$RUN_EVIDENCE/${program%:*}
    for step in list run; do
        args=()
        if [[ $step == list ]]; then args=(--list --format terse); fi
        cargo test -j4 -p "$package" --test "${program#*:}" -- "${args[@]}" > "$log-$step.log" 2> "$log-$step.err" || {
            tail -n 40 "$log-$step.err" "$log-$step.log"
            exit 1
        }
    done
    # The rule of cargo-nextest: a line of the listing ends in ": test", and there is at least one.
    if [[ ! -s $log-list.log ]] || grep -v ': test$' "$log-list.log"; then
        printf '%s\n' "$package does not answer the listing"
        exit 1
    fi
    while IFS= read -r line; do
        grep -Fxq "test ${line%: test} ... ok" "$log-run.log" || { printf 'Not run: %s\n' "$line"; exit 1; }
    done < "$log-list.log"
done
finish_run
