#!/usr/bin/env bash
# Package #4954: desktop wording, translations and first run (copy buttons, the update banner, the browser's
# first-run card and chip, Plugins import, right-to-left frame, the pet's card, the .deb description).
# Needs Node with npm, a display (or xvfb-run) for the Electron part, and for the launcher part Python with this checkout installed (ragon-admin), Rust and
# the pinned codex/ submodule; no model, no GPU. The launcher part builds in a home of its own.
# est_minutes=60
set -u
cd "$(dirname "$0")/.." || exit 1
root=$PWD result=PASS
python=${RAGON_TEST_PYTHON:-python3}
home=$(mktemp -d) || exit 1
trap 'rm -rf -- "$home"' EXIT

step() { echo "== $1"; shift; "$@" || { echo "FAILED: $*"; result=FAIL; }; }
packages() { [ -d "$1/node_modules" ] || (cd "$1" && ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund); }
in_ui() { (cd "$root/desktop/ui" && "$@"); }
in_electron() { (cd "$root/desktop/electron" && "$@"); }
preview() {
    local screen=()
    if [ "$(uname -s)" = Linux ] && [ -z "${DISPLAY:-}" ]; then
        command -v xvfb-run >/dev/null || { echo "no display and no xvfb-run"; return 1; }
        screen=(xvfb-run -a)
    fi
    in_electron npm run package &&
        in_electron env ELECTRON_DISABLE_SANDBOX=1 ${screen[@]+"${screen[@]}"} npm run e2e -- settings-page -g "Clear empties"
}
launcher() {
    export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
    HOME="$home" "${RAGON_ADMIN:-ragon-admin}" codex build --no-audit || return 1
    HOME="$home" "$python" - "$home/.cache/dreamference/ragon-codex" "$root" <<'PY'
import os
import subprocess
import sys
from pathlib import Path
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES
cache, checkout = map(Path, sys.argv[1:])
export = cache / "src"
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
if not v8:
    sys.exit("V8 verification failed")
os.environ.update(v8, **RELEASE_PROFILE_OVERRIDES, RAGON_WEB_UI_DIST=str(checkout / "desktop/ui/dist"))
command = ["cargo", "test", "--release", "-p", "ragon-launcher", "--target-dir", str(cache / "target"),
           "-j", "2", "browser"]
subprocess.run(command, cwd=export / "codex-rs", check=True)
PY
}

step "packages of desktop/ui" packages desktop/ui
step "packages of desktop/electron" packages desktop/electron
step "page types" in_ui npm run typecheck
step "main process types" in_electron npm run typecheck
step "page tests" in_ui npx vitest run src/AppDesktopWords.test.tsx src/AppDesktopWordsWeb.test.tsx \
    src/desktopWords.test.tsx src/output.test.ts src/composer.test.ts src/settingsLanguage.test.tsx src/PetView.test.tsx
step "package description" in_electron npx vitest run src/deb-maker.test.ts
step "preview data is cleared (Electron)" preview
step "launcher tests" launcher

echo "RUN-RESULT issue=4954 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
[ "$result" = PASS ]
