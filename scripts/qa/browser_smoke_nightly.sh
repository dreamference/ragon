#!/usr/bin/env bash
# The nightly browser smoke: the deployed model reads three loopback pages with the browser tools.
# docs/dev/testing.md, "Daily QA on the idle machines". runs/7156.sh runs it against a release kit.
#
#   DREAMFERENCE_VLLM_HOST=URL browser_smoke_nightly.sh --ragon FILE --chromium FILE [--out DIR] [--notify]
#
# Needs Python 3.11 with Pillow (RUN_PYTHON, else python3). --notify alerts the owner on a failure.
# Exit: 0 passed, 1 failed, 75 not run because a benchmark holds the model server (HTTP 403).
# A node's user timer, from a checkout of the release (transient: start it again after a reboot):
#   systemd-run --user --unit=ragon-browser-smoke --on-calendar='*-*-* 08:15:00 UTC' \
#       --setenv=DREAMFERENCE_VLLM_HOST=URL "$PWD/scripts/qa/browser_smoke_nightly.sh" \
#       --notify --ragon FILE --chromium FILE --out DIR
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
notifier="$HOME/.local/bin/owner-notify"
python=${RUN_PYTHON:-python3}
ragon='' chromium='' out='' notify=0 profile=''

finish() {
    local rc=$?
    trap - EXIT
    [[ -z $profile ]] || rm -rf -- "$profile"
    if [[ $rc != 0 && $rc != 75 ]]; then
        rc=1
        [[ $notify == 0 || ! -x $notifier ]] ||
            "$notifier" "The nightly browser smoke failed; its output is in the timer's journal." > /dev/null 2>&1 || true
    fi
    exit "$rc"
}
trap finish EXIT

while (($#)); do
    case "$1" in
        --notify) notify=1; shift; continue ;;
        --ragon) ragon=${2:?} ;;
        --chromium) chromium=${2:?} ;;
        --out) out=${2:?} ;;
        *) printf 'Unknown option: %s\n' "$1" >&2; exit 1 ;;
    esac
    shift 2
done
for file in "$ragon" "$chromium"; do
    [[ $file == /* && -x $file ]] || { printf 'Not an absolute path to a program: %s\n' "$file" >&2; exit 1; }
done

status=$(curl -s -o /dev/null -m 20 -w '%{http_code}' "${DREAMFERENCE_VLLM_HOST:?name the model endpoint}/v1/models" || true)
if [[ $status == 403 ]]; then
    echo 'SKIPPED: a benchmark holds the model server'
    exit 75
fi
[[ $status == 200 ]] || { printf 'The model server answered %s\n' "$status" >&2; exit 1; }

profile=$(mktemp -d)
out=${out:-$profile/out}
mkdir -p "$out"
unset DISPLAY WAYLAND_DISPLAY
smoke_home="$profile/home"
codex_home="$smoke_home/.ragon"
mkdir -p -m 700 "$codex_home"
# Exec does not auto-declare desktop browser tools. Register the product's read-only MCP
# server in this disposable profile so it cannot use the user's browser or mutate a site.
"$python" - "$ragon" "$chromium" > "$codex_home/config.toml" <<'PYTHON'
import json
import sys

print("[features]\nbrowser_use = true\nbridge_browser = true")
print("[mcp_servers.ragon_browser]")
print(f"command = {json.dumps(sys.argv[1])}")
print('args = ["browser", "serve"]')
print('env_vars = ["HOME", "CODEX_HOME"]')
print("[mcp_servers.ragon_browser.env]")
print('RAGON_BROWSER_UNATTENDED_LOG = "1"')
print(f"RAGON_BROWSER_EXECUTABLE = {json.dumps(sys.argv[2])}")
PYTHON
HOME="$smoke_home" CODEX_HOME="$codex_home" \
    "$python" "$repo/scripts/browser_eval.py" --nightly-smoke --ragon-bin "$ragon" --timeout 90 \
    --out "$out/browser-smoke.json" 2>&1 | tee "$out/browser-smoke.log"
