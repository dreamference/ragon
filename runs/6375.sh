#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac scope=shared kit=none
# Drive the real messenger bridge code against stand-in transports on loopback.
set -euo pipefail

result=FAIL
work=
head=unknown
platform=${RUN_PLATFORM:-}
if [[ -z "$platform" ]]; then
    case "$(uname -s)" in
        Darwin) platform=mac ;;
        *) platform=linux ;;
    esac
fi

finish() {
    if [[ -n "$work" ]]; then
        rm -rf -- "$work" || result=FAIL
    fi
    printf 'RUN-RESULT issue=6375 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-6375}" == 6375 && "${RUN_HEAD:-$head}" == "$head" ]]
work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6375.XXXXXX")
work=$(cd "$work" && pwd)
git -C "$repo" archive "$head" ragon-rs tests/fixtures codex-patches/Cargo.lock | tar -xmf - -C "$work"

# The same bridge crates can be built without the launcher in a scratch workspace.
cd "$work/ragon-rs"
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$manifest.tmp"
    mv "$manifest.tmp" "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal", "web"]\n' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock

export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export PATH="$PATH:$CARGO_HOME/bin" CARGO_INCREMENTAL=0
export HOME="$work/home" TMPDIR="$work/tmp"
mkdir -p "$HOME" "$TMPDIR"

run_tests() {
    local expected=$1
    shift
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" "$@" 2>&1 | tee "$work/results"
    grep -Fq "test result: ok. $expected passed; 0 failed; 0 ignored;" "$work/results"
}
run_tests 1 -p ragon-chat --test telegram a_refused_part_of
run_tests 1 -p ragon-chat --test discord a_refused_part_of
run_tests 1 -p ragon-chat --test matrix a_refused_part_of
run_tests 1 -p ragon-signal --lib a_refused_part_of
result=PASS
