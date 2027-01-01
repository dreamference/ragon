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
  printf 'RUN-RESULT issue=5748 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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
  desktop/ui desktop/electron/src desktop/shared website/src/languages.json ragon-rs/web ragon-rs/tests/fixtures) > "$fixture/source.tar"
tar -xf "$fixture/source.tar" -C "$fixture"
cd "$fixture/desktop/ui"
npm ci --ignore-scripts --no-audit --no-fund > "$fixture/install.log" 2>&1 || { tail -n 25 "$fixture/install.log"; exit 1; }
NO_COLOR=1 npm test -- src/CommandMenu.test.tsx src/ProjectDialog.test.tsx \
  src/admin/palette/paletteKey.test.ts -t 'bug #5748' > "$fixture/check.log" 2>&1 || { tail -n 25 "$fixture/check.log"; exit 1; }
tail -n 15 "$fixture/check.log"
grep -Eq '^ *Tests +5 passed([[:space:]]|$)' "$fixture/check.log"
