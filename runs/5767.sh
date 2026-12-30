#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5767 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

source_repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$source_repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fi
ragon=${RUN_RAGON:-$(command -v ragon || true)}
if [ ! -x "$ragon" ]; then echo "no built ragon: set RUN_RAGON to the launcher built at RUN_HEAD" >&2; exit 1; fi
fixture=$(mktemp -d)
fixture=$(cd "$fixture" && pwd -P)
export HOME="$fixture/home" CODEX_HOME="$fixture/home/.ragon"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share"
archive="$CODEX_HOME/night/archive/tasks"
mkdir -p "$archive" "$CODEX_HOME/night/tasks"
git init -q "$fixture/repo"
cd "$fixture/repo"
repo=$(pwd -P)
git -c user.email=fixture@example.invalid -c user.name=fixture commit -qm base --allow-empty
base=$(git rev-parse HEAD)
id=20260101-1200-abc
branch="night/$id"
git checkout -qb "$branch"
printf '%s\n' 'kept change' > result.txt
git add result.txt
git -c user.email=fixture@example.invalid -c user.name=fixture commit -qm result
git checkout -q --detach "$base"
printf '{"id":"%s","repo":"%s","base":"%s","status":"done","result":{"branch":"%s"}}\n' \
    "$id" "$repo" "$base" "$branch" > "$archive/$id.json"
"$ragon" night show "$id" | grep -Fx "$id  done"
"$ragon" night apply "$id" | grep -F "Applied $branch to"
grep -Fx 'kept change' result.txt
grep -q '"applied":' "$archive/$id.json"
test ! -e "$CODEX_HOME/night/tasks/$id.json"
