#!/usr/bin/env bash
# Tracker #6668: ragon-log names every windows-sys feature it uses, so the crate compiles for Windows
# on its own. The fixture is a copy of the crate and its shared vectors outside the checkout, where no
# other crate turns a feature on; the real cargo checks it. No model, GPU or person.
# A Linux or Mac host needs the Windows target's standard library (rustup target add x86_64-pc-windows-msvc).
# est_minutes=5 needs=none platform=windows,linux,mac scope=platform-specific:windows
set -uo pipefail

result=FAIL
work=
target=x86_64-pc-windows-msvc
repo=${RUN_REPO:-}
[[ -n $repo ]] || repo=$(cd "$(dirname "$0")/.." 2>/dev/null && pwd -P) || repo=.
platform=${RUN_PLATFORM:-}
if [[ -z $platform ]]; then
    case $(uname -s 2>/dev/null) in
        Darwin) platform=mac ;;
        MINGW* | MSYS* | CYGWIN*) platform=windows ;;
        *) platform=linux ;;
    esac
fi
head=${RUN_HEAD:-}
[[ -n $head ]] || head=$(git -C "$repo" rev-parse HEAD 2>/dev/null || cat "$repo/.ragon-commit" 2>/dev/null || echo unknown)

finish() {
    local rc=1
    trap - EXIT
    [[ -n $work && -d $work ]] && rm -rf "$work"
    [[ $result == PASS ]] && rc=0
    echo "RUN-RESULT issue=6668 result=$result platform=$platform head=$head needs=none"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' INT TERM

work=$(mktemp -d) || exit
cp -R "$repo/ragon-rs/log" "$work/log" && cp -R "$repo/ragon-rs/vectors" "$work/vectors" || exit
rm -rf "$work/log/target"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}
cd "$work/log" || exit
# The library alone first: its tests' crates must not be what turns a feature on.
cargo check --target "$target" --lib && cargo check --target "$target" --all-targets || exit
result=PASS
