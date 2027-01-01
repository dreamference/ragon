#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared
# Send acts only on the chat or folder on screen; the window's tests drive the real page and the real git code.
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4951 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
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

# The source may be read-only. Install and run in a copy that is thrown away. The page and its tests also read the
# policy, the styles and the account texts of the launcher's tree.
fixture=$(mktemp -d)
(cd "$repo" && tar --exclude=node_modules --exclude=target -cf - \
    desktop ragon-rs/web ragon-rs/tests/fixtures) > "$fixture/source.tar"
tar -xf "$fixture/source.tar" -C "$fixture"
chmod -R u+w "$fixture/desktop" "$fixture/ragon-rs"
export ELECTRON_SKIP_BINARY_DOWNLOAD=1
(cd "$fixture/desktop/electron" && npm ci --ignore-scripts --no-audit --no-fund)
(cd "$fixture/desktop/ui" && npm ci --ignore-scripts --no-audit --no-fund)
# All are run whatever the first one says, and any failing fails this.
rc=0
# Run the named regressions and the standalone-chat guard from the large file.
picked='#3949|#4122|#4036|a message sent while the permanent worktree is being made|a permanent worktree clicked with a chat open'
picked="$picked|header clicked with a chat open|leaves the named project|never knew an account|refused late are back|a listed message is hidden while|discards a side chat that opens after an account change"
(cd "$fixture/desktop/ui" && NO_COLOR=1 npx vitest run src/appWorktrees.test.tsx -t "$picked" > "$fixture/window.log" 2>&1) || rc=1
tail -n 40 "$fixture/window.log"
grep -Eq '^ *Tests +1[0-9] passed' "$fixture/window.log" || rc=1
(cd "$fixture/desktop/ui" && npx vitest run src/appSignedOut.test.tsx src/AppChatNavigation.test.tsx \
    src/destination.test.ts src/drafts.test.ts src/account.test.ts src/selection.test.ts) || rc=1
(cd "$fixture/desktop/electron" && npx vitest run src/worktree.test.ts src/userfs.test.ts) || rc=1
[ "$rc" -eq 0 ]
