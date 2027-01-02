#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6992}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6992 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

codex="$RUN_REPO/codex"
pin=$(git -C "$RUN_REPO" rev-parse "$RUN_HEAD:codex")
ipc=codex-rs/tui/src/ide_context/ipc.rs
if ! git -C "$codex" cat-file -e "$pin:$ipc" 2>/dev/null; then
    codex="$fixture/pin"
    git init -q "$codex"
    url=$(git config -f "$RUN_REPO/.gitmodules" submodule.codex.url)
    git -C "$codex" fetch -q --depth 1 "$url" "$pin"
fi

# Compile the real IPC client and its data types without pulling in the terminal UI.
cd "$fixture"
mkdir -p "$(dirname "$ipc")" src/ide_context
git -C "$codex" show "$pin:$ipc" > "$ipc"
GIT_CEILING_DIRECTORIES=$(dirname "$fixture") git apply "$RUN_REPO/codex-tests/patches/0095-tests-ide-socket-fixtures.patch"
mv "$ipc" src/ide_context/ipc.rs
git -C "$codex" show "$pin:codex-rs/tui/src/ide_context.rs" |
    sed '/^mod prompt;$/d; /^pub(crate) use prompt::/d' > src/ide_context.rs
printf '%s\n' '#![allow(dead_code, unused_imports)]' 'mod ide_context;' > src/lib.rs
git -C "$codex" show "$pin:codex-rs/Cargo.lock" > pin.lock
"$RUN_PYTHON" - > Cargo.toml <<'PY'
import tomllib

with open("pin.lock", "rb") as lock:
    packages = tomllib.load(lock)["package"]

print('[package]\nname = "ide-ipc-proof"\nversion = "0.1.0"\nedition = "2024"\n\n[dependencies]')
required = {
    "libc": None,
    "serde": "derive",
    "serde_json": "preserve_order",
    "thiserror": None,
    "pretty_assertions": None,
    "tempfile": None,
    "uuid": "v4",
}
for name, feature in required.items():
    version = next(package["version"] for package in reversed(packages) if package["name"] == name)
    features = f', features = ["{feature}"]' if feature else ""
    print(f'{name} = {{ version = "={version}"{features} }}')
PY

# macOS allows 103 bytes in a socket path, and the fixture's TMPDIR leaves too few for the sockets.
short=$(mktemp -d /tmp/r6992.XXXXXX)
cleanup_run() { rm -rf -- "$short"; }
short=$(cd "$short" && pwd -P)
umask 002
ipc_test() {
    TMPDIR="$short" cargo test --lib -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" "$@"
}
# The umask test first and alone: without the fix another test of the module waits forever.
ipc_test ide_context::ipc::tests::fetch_ide_context_fixture_works_under_umask_002 -- --exact
ipc_test ide_context::ipc::tests 2>&1 | tee "$RUN_EVIDENCE/6992-ipc.log"
grep -Fxq 'test ide_context::ipc::tests::fetch_ide_context_fixture_works_under_umask_002 ... ok' \
    "$RUN_EVIDENCE/6992-ipc.log"
finish_run
