#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
  local status=$? result=FAIL
  if [ -n "$fixture" ]; then rm -rf "$fixture" || status=1; fi
  if [ "$status" -eq 0 ]; then result=PASS; fi
  printf 'RUN-RESULT issue=5766 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
  if [ "$status" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
  case "$(uname -s)" in
    Linux) platform=linux ;;
    Darwin) platform=mac ;;
    *) exit 1 ;;
  esac
fi

fixture=$(mktemp -d)
(cd "$repo" && tar --exclude=node_modules --exclude=dist -cf - \
  ide/vscode desktop/ui desktop/electron/src desktop/shared website/src/languages.json ragon-rs/web) > "$fixture/source.tar"
tar -xf "$fixture/source.tar" -C "$fixture"
cd "$fixture/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund > "$fixture/install.log" 2>&1 || { tail -n 25 "$fixture/install.log"; exit 1; }
NO_COLOR=1 npm test -- src/extension.test.ts -t 'bug #5766' > "$fixture/check.log" 2>&1 || { tail -n 25 "$fixture/check.log"; exit 1; }
tail -n 15 "$fixture/check.log"
grep -Eq '^ *Tests +1 passed([[:space:]]|$)' "$fixture/check.log"
