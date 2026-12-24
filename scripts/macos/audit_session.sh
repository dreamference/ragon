#!/usr/bin/env bash
# Start a packaged Ragon.app for its short audit session and report how it ended.
#
#   scripts/macos/audit_session.sh <Ragon.app>
#
# The session (desktop/electron/src/audit.ts): one hidden window, `ragon app-server` started from the
# bundle, quit after a few seconds. The app exits 0 only when its page mounted and reached the server.
# With BUNDLED=true a session in which no bundled ragon ran fails too. A scratch CODEX_HOME and a
# stand-in model server keep it off the network; the mock keychain keeps macOS from asking.
set -uo pipefail

app="$(cd "${1:?Usage: audit_session.sh <Ragon.app>}" && pwd -P)" || exit 2
root="$(cd "$(dirname "$0")/../.." && pwd -P)"
scratch="$(mktemp -d)"
# macOS names its temporary folder with and without /private.
bundled="${app#/private}/Contents/Resources/ragon"

# `ragon app-server` answers the app only once its model server does: a stand-in one.
python3 "$root/scripts/audit_model_server.py" "$scratch/model-port" &
model=$!
trap 'kill "$model" 2>/dev/null; rm -rf "$scratch"' EXIT
for _ in $(seq 1 600); do [[ -s "$scratch/model-port" ]] && break; sleep 0.1; done
if [[ ! -s "$scratch/model-port" ]]; then
    echo "::error::the stand-in model server did not start; the app was not launched"
    exit 2
fi
CODEX_HOME="$scratch/codex-home" RAGON_APP_AUDIT=8 ELECTRON_ENABLE_LOGGING=1 \
    DREAMFERENCE_VLLM_HOST="http://127.0.0.1:$(cat "$scratch/model-port")" \
    "$app/Contents/MacOS/Ragon" --use-mock-keychain > "$scratch/out.log" 2>&1 &
pid=$!
ragon_seen=false
for _ in $(seq 1 90); do
    kill -0 "$pid" 2>/dev/null || break
    if pids="$(pgrep -f "$bundled")"; then
        [[ "$ragon_seen" == true ]] || ps -o pid,ppid,command -p "$(echo "$pids" | paste -sd, -)"
        ragon_seen=true
    fi
    sleep 1
done
if kill -0 "$pid" 2>/dev/null; then
    ps -ax -o pid,ppid,stat,command | grep -i ragon | grep -v grep
    sample "$pid" 2 -mayDie 2>&1 | sed -n 1,120p
    kill -9 "$pid"
    sleep 1
    cat "$scratch/out.log"
    echo "the app did not quit; the bundled ragon ran: $ragon_seen"
    echo "::error::the app did not quit after its audit session"
    exit 1
fi
wait "$pid"
status=$?
cat "$scratch/out.log"
echo "exit status $status; the bundled ragon ran: $ragon_seen"
if [[ "$status" -eq 0 && "${BUNDLED:-}" == true && "$ragon_seen" != true ]]; then
    echo "::error::no bundled ragon process was seen during the session"
    exit 1
fi
exit "$status"
