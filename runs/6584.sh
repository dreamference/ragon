#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,windows scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6584 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$RUN_REPO/ragon-docs-rs"
if [[ $RUN_PLATFORM == windows ]]; then
    cargo test --release --locked --test index --no-run
else
    if [[ ! -d $(rustc --print target-libdir --target x86_64-pc-windows-gnu 2>/dev/null || true) ]]; then
        toolchain=
        for dir in "${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/*/lib/rustlib/x86_64-pc-windows-gnu; do
            if [[ -d $dir ]]; then
                toolchain=${dir%/lib/rustlib/x86_64-pc-windows-gnu}
                toolchain=${toolchain##*/}
                break
            fi
        done
        [[ -n $toolchain ]] || block_run 'the x86_64-pc-windows-gnu Rust target is unavailable'
        export RUSTUP_TOOLCHAIN="$toolchain"
    fi
    if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
        command -v cc >/dev/null 2>&1 && command -v ar >/dev/null 2>&1 ||
            block_run 'x86_64-w64-mingw32-gcc is unavailable'
        cat > "$fixture/mingw-cc" <<'SH'
#!/bin/sh
n=$#
while [ "$n" -gt 0 ]; do
    case "$1" in
        -m64|--target=*) ;;
        *) set -- "$@" "$1" ;;
    esac
    shift
    n=$((n - 1))
done
exec cc "$@"
SH
        chmod +x "$fixture/mingw-cc"
        export CC_x86_64_pc_windows_gnu="$fixture/mingw-cc" AR_x86_64_pc_windows_gnu=ar
    fi
    cargo check --release --locked --test index --target x86_64-pc-windows-gnu
fi
finish_run
