#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared
set -eu

platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6070 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d)
editor=${VSCODE_BIN:-}
if [ -z "$editor" ]; then
    case "$(uname -m)" in
        x86_64) arch=x64 ;;
        aarch64) arch=arm64 ;;
        *) exit 1 ;;
    esac
    mkdir "$fixture/editor"
    curl --fail --silent --show-error --location --retry 2 --max-time 120 \
        "https://update.code.visualstudio.com/1.96.0/linux-$arch/stable" -o "$fixture/editor.tar.gz"
    tar -xf "$fixture/editor.tar.gz" --strip-components=1 -C "$fixture/editor"
    editor="$fixture/editor/code"
fi

tar --exclude=node_modules --exclude=dist --exclude='*.vsix' -C "$repo" -cf "$fixture/source.tar" \
    desktop ide/vscode ragon-rs/web ragon-rs/tests/fixtures
tar -xf "$fixture/source.tar" -C "$fixture"
(cd "$fixture/desktop/ui" && npm ci --ignore-scripts --no-audit --no-fund)
cd "$fixture/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/context.test.ts -t '#6070'
# The installed extension reads long selections from the editor's own documents.
npm run build
node -p 'require("./package.json").version' > dist/release-version.txt
npx --no-install vsce package --out "$fixture/ragon.vsix" --no-dependencies --skip-license --allow-missing-repository
xvfb-run -a node test/ide-link/run.cjs "$editor" --vsix "$fixture/ragon.vsix"
