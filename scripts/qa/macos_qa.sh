#!/usr/bin/env bash
# The light daily macOS QA run on the old 8 GB Mac mini (docs/dev/testing.md, "Daily QA on the idle
# machines"). Runs ON the Mac, fed on standard input by scripts/qa/run_desktop_qa.py --platform macos
# on the node, at background priority. The Mac is a person's machine with a browser open and stands
# for the low end (8 GB, macOS 12): nothing is built, nothing is compiled, everything happens in a
# throwaway HOME and is deleted at the end, and the real HOME's `ragon` and Ragon.app are never
# touched (their versions are compared before and after).
#
#   QA_LAN_HOST      the node's name on the LAN (its mDNS name)
#   QA_MODEL_PORT    the model server's port (8000)
#
# Every check prints one line `QA-RESULT {"name":…,"status":"pass|fail|skip","detail":…,"seconds":…}`;
# everything else on standard output is the log. The checks, in order:
#   1. install.sh of the release before the latest into a throwaway HOME (no app), `ragon --version`;
#   2. `ragon update` from it to the latest;
#   3. install.sh of the latest into a second throwaway HOME, with the desktop app's dmg installed
#      into a throwaway folder (RAGON_APP_DIR), `ragon --version`;
#   4. one `ragon exec` against the node over the LAN;
#   5. the installed app's first window: the audit's session (RAGON_APP_AUDIT: the window hidden,
#      its app-server started with the bundled ragon, quit after a few seconds) under a scratch
#      --user-data-dir; skipped while the Mac is short of memory;
#   6. `ragon uninstall --purge --yes`, removing the app folder, and a check that the real install
#      did not change.
#
# `macos_qa.sh --box-proofs DIR` is another run, for a project Mac with a Rust toolchain and never for
# the old one: from a checkout, it runs the launcher's ignored Mac tests by pinned name in the Codex
# export DIR (its codex-rs folder), does none of the checks above, and exits 1 unless each one ran
# and passed (scripts/qa/box_proofs.py). mac_nightly_launcher.sh starts it.
set -uo pipefail

if [[ "${1:-}" == "--box-proofs" ]]; then
    [[ -n "${2:-}" ]] || { echo "error: --box-proofs needs the export's codex-rs folder" >&2; exit 2; }
    exec python3 "$(dirname "$0")/box_proofs.py" mac --tree "$2"
fi

REPO="dreamference/ragon"
REPO_URL="https://github.com/$REPO"
LAN="${QA_LAN_HOST:-}"
MODEL_PORT="${QA_MODEL_PORT:-8000}"
WORK="$HOME/.cache/ragon-qa/run"
OLD_HOME="$WORK/home-old"
NEW_HOME="$WORK/home-new"
APPS="$WORK/Applications"

real_ragon="$HOME/.local/bin/ragon"
# A Mac with no ragon of its own says `absent`, both times: the shell's "no such file" names its line.
real_version() { if [[ -x "$real_ragon" ]]; then "$real_ragon" --version 2>&1 | tail -1; else echo absent; fi; }
real_before="$(real_version)"
real_app_before="$(stat -f '%m' "$HOME/Applications/Ragon.app" /Applications/Ragon.app 2>/dev/null | tr '\n' ' ')"

rm -rf "$WORK"
mkdir -p "$WORK" "$OLD_HOME" "$NEW_HOME" "$APPS"
cleanup() {
    [[ -n "${app_pid:-}" ]] && kill -0 "$app_pid" 2>/dev/null && kill "$app_pid" 2>/dev/null
    [[ -n "${stand_in_pid:-}" ]] && kill "$stand_in_pid" 2>/dev/null
    hdiutil info 2>/dev/null | awk -v w="$WORK" 'index($0, w) && /\/dev\/disk/ {print $1}' | while read -r d; do hdiutil detach "$d" -force -quiet 2>/dev/null; done
    rm -rf "$WORK"
}
trap cleanup EXIT

result() {
    python3 -c 'import json, sys; print("QA-RESULT " + json.dumps({"name": sys.argv[1], "status": sys.argv[2], "detail": sys.argv[3][-600:], "seconds": int(sys.argv[4])}))' \
        "$1" "$2" "$3" "$4"
}
# macOS has no timeout(1): perl's alarm ends the command.
tmo() { local secs="$1"; shift; perl -e 'alarm shift; exec @ARGV or die "exec: $!"' "$secs" "$@"; }
started() { date +%s; }
since() { echo $(($(date +%s) - $1)); }
log() { echo "== $*"; }
# shows_version LINE VERSION: whether `ragon --version`'s LINE names VERSION. A four-part release
# (0.9.8.1) built before the launcher printed it as such shows Cargo's stamp, `ragon 0.9.8+1`.
# A promoted candidate keeps its build suffix: `+g` and 12 hex digits.
shows_version() {
    local line="$1"
    [[ "$line" =~ \+g[0-9a-f]{12}$ ]] && line="${line%+g*}"
    [[ "$line" == *" $2" ]] && return 0
    [[ "$2" =~ ^([0-9]+\.[0-9]+\.[0-9]+)\.([0-9]+)$ ]] && [[ "$line" == *" ${BASH_REMATCH[1]}+${BASH_REMATCH[2]}" ]]
}

rate_limited() {
    grep -qi 'rate limit' <<< "$1" && return 0
    [[ "$(curl -s -m 20 https://api.github.com/rate_limit \
        | python3 -c 'import json, sys; print(json.load(sys.stdin)["rate"]["remaining"])' 2>/dev/null)" == "0" ]]
}

latest="$(curl -fsSI -m 30 -o /dev/null -w '%{redirect_url}' "$REPO_URL/releases/latest" | sed -E 's#.*/tag/v?##')"
log "latest release: ${latest:-unknown}; this Mac: macOS $(sw_vers -productVersion), $(($(sysctl -n hw.memsize) / 1073741824)) GB, real ragon: $real_before"

# previous_release LATEST: the release listed after LATEST on the releases page (standard input,
# newest first). Pre-releases are skipped: v0.9.9-rc.N sits above the latest release, and its tag
# cut at the '-' named a release that does not exist (0.9.9, 11-26). LATEST not on the page: the
# first release that is not LATEST.
previous_release() {
    grep -o '/releases/tag/v[^"?#/<]*' | sed -E 's#.*/tag/v##' | grep -E '^[0-9]+(\.[0-9]+)+$' | awk '!seen[$0]++' \
        | awk -v latest="${1:-none}" '$0 == latest {after = 1; next}
            after {print; done = 1; exit}
            first == "" {first = $0}
            END {if (!after && !done && first != "") print first}'
}

# The release before the latest: the redirect of /releases gives no list; the page's tag links do.
previous="$(curl -fsSL -m 30 "$REPO_URL/releases" | previous_release "$latest")"
log "previous release: ${previous:-unknown}"

curl -fsSL -m 120 -o "$WORK/install.sh" "$REPO_URL/releases/latest/download/install.sh" || echo "== could not download install.sh"

# install_into NAME HOME ARGS...: install.sh into HOME; sets $out and $code.
install_into() {
    local home="$1"
    shift
    for attempt in 1 2; do
        out="$(HOME="$home" tmo 900 bash "$WORK/install.sh" --role client "$@" 2>&1 < /dev/null)"
        code=$?
        [[ $code -eq 0 ]] && break
        echo "$out"
        echo "== install.sh attempt $attempt failed (exit $code)"
        rate_limited "$out" && break
        sleep 30
    done
    echo "$out"
}

# 1. The release before the latest, into the first throwaway HOME.
t=$(started)
old_ragon=""
if [[ -z "$previous" || ! -s "$WORK/install.sh" ]]; then
    result "install.sh of the previous release" skip "no previous release or no install.sh" "$(since "$t")"
else
    install_into "$OLD_HOME" --version "$previous" --no-app
    version="$(HOME="$OLD_HOME" "$OLD_HOME/.local/bin/ragon" --version 2>&1 | tail -1)"
    if [[ $code -eq 0 ]] && shows_version "$version" "$previous"; then
        old_ragon="$OLD_HOME/.local/bin/ragon"
        result "install.sh of the previous release" pass "$version" "$(since "$t")"
    elif rate_limited "$out"; then
        result "install.sh of the previous release" skip "GitHub's API rate limit for this network" "$(since "$t")"
    else
        result "install.sh of the previous release" fail "exit $code, '$version', wanted $previous: $(echo "$out" | tail -3)" "$(since "$t")"
    fi
fi

# 2. `ragon update` from the previous release to the latest.
t=$(started)
if [[ -n "$old_ragon" ]]; then
    out="$(HOME="$OLD_HOME" tmo 900 "$old_ragon" update 2>&1 < /dev/null)"
    code=$?
    echo "$out"
    after="$(HOME="$OLD_HOME" "$old_ragon" --version 2>&1 | tail -1)"
    if [[ $code -ne 0 ]] && rate_limited "$out"; then
        result "ragon update from the previous release" skip "GitHub's API rate limit for this network" "$(since "$t")"
    elif [[ $code -ne 0 ]]; then
        result "ragon update from the previous release" fail "exit $code: $(echo "$out" | tail -3)" "$(since "$t")"
    elif [[ -n "$latest" ]] && ! shows_version "$after" "$latest"; then
        result "ragon update from the previous release" fail "$previous -> '$after', latest is $latest" "$(since "$t")"
    else
        result "ragon update from the previous release" pass "$previous -> $after" "$(since "$t")"
    fi
else
    result "ragon update from the previous release" skip "no previous install" "$(since "$t")"
fi
rm -rf "$OLD_HOME"

# 3. The latest, with the app's dmg, into the second throwaway HOME and the throwaway app folder.
t=$(started)
ragon=""
if [[ -s "$WORK/install.sh" ]]; then
    RAGON_APP_DIR="$APPS" install_into "$NEW_HOME"
    if [[ $code -ne 0 ]] && grep -q 'has no tag' <<< "$out" && [[ -n "$latest" ]]; then
        # The release's own install.sh read the API's compact answer as having no tag (that parser
        # has been fixed on main). That is a real failure
        # of the released installer, recorded as one; the legs below go on with --version.
        result "install.sh of the latest release (no --version): the API's compact answer" fail "the release's install.sh found no tag in GitHub's answer: $(echo "$out" | tail -1)" "$(since "$t")"
        RAGON_APP_DIR="$APPS" install_into "$NEW_HOME" --version "$latest"
    fi
    version="$(HOME="$NEW_HOME" "$NEW_HOME/.local/bin/ragon" --version 2>&1 | tail -1)"
    if [[ $code -eq 0 && -x "$NEW_HOME/.local/bin/ragon" && -n "$latest" ]] && shows_version "$version" "$latest"; then
        ragon="$NEW_HOME/.local/bin/ragon"
        result "install.sh of the latest release, ragon --version" pass "$version" "$(since "$t")"
    elif rate_limited "$out"; then
        result "install.sh of the latest release, ragon --version" skip "GitHub's API rate limit for this network" "$(since "$t")"
    else
        # What the API answers, for the log: install.sh reads the tag from it.
        curl -s -m 20 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/$REPO/releases/latest" | head -c 300 | sed 's/^/   api: /'
        echo
        result "install.sh of the latest release, ragon --version" fail "exit $code, '$version', latest is ${latest:-unknown}: $(echo "$out" | tail -3)" "$(since "$t")"
    fi
else
    result "install.sh of the latest release, ragon --version" fail "could not download install.sh from the latest release" "$(since "$t")"
fi

t=$(started)
app="$APPS/Ragon.app"
if [[ -d "$app" && -x "$app/Contents/MacOS/Ragon" ]]; then
    result "desktop app: dmg install" pass "$(defaults read "$app/Contents/Info" CFBundleShortVersionString 2>/dev/null) in a throwaway folder, $(du -sh "$app" | cut -f1)" "$(since "$t")"
elif [[ -n "$ragon" ]]; then
    result "desktop app: dmg install" fail "install.sh left no Ragon.app in the throwaway folder: $(echo "$out" | grep -i 'app' | tail -2 | tr '\n' ' ')" "$(since "$t")"
else
    result "desktop app: dmg install" skip "no fresh install" "$(since "$t")"
fi

# 4. One `ragon exec` against the node over the LAN. A closed model gate (403) is a benchmark run.
t=$(started)
if [[ -z "$ragon" ]]; then
    result "ragon exec over the LAN" skip "no fresh install" "$(since "$t")"
elif [[ -z "$LAN" ]]; then
    result "ragon exec over the LAN" fail "no LAN name for the node was given" 0
else
    status="$(curl -s -m 20 -o /dev/null -w '%{http_code}' "http://$LAN:$MODEL_PORT/v1/models")"
    if [[ "$status" == "403" ]]; then
        result "ragon exec over the LAN" skip "the model gate is closed (a benchmark run holds the server)" "$(since "$t")"
    elif [[ "$status" != "200" ]]; then
        result "ragon exec over the LAN" fail "the model server did not answer /v1/models (HTTP $status)" "$(since "$t")"
    else
        dir="$WORK/exec"
        mkdir -p "$dir"
        out="$(cd "$dir" && HOME="$NEW_HOME" CODEX_HOME="$NEW_HOME/.ragon" DREAMFERENCE_RAGON_DOCS=0 \
            DREAMFERENCE_VLLM_HOST="http://$LAN:$MODEL_PORT" tmo 300 "$ragon" exec --skip-git-repo-check \
            --output-last-message "$dir/answer.txt" "Reply with exactly one word: pong" < /dev/null 2>&1)"
        code=$?
        answer="$(tr -d '[:space:][:punct:]' < "$dir/answer.txt" 2>/dev/null | tr '[:upper:]' '[:lower:]')"
        if [[ $code -eq 0 && "$answer" == *pong* ]]; then
            result "ragon exec over the LAN" pass "answered '$(head -c 80 "$dir/answer.txt")'" "$(since "$t")"
        elif [[ $code -ne 0 && "$out" == *"503"*"running a benchmark"* ]]; then
            result "ragon exec over the LAN" skip "model busy (benchmark)" "$(since "$t")"
        else
            result "ragon exec over the LAN" fail "exit $code, answer '$(head -c 80 "$dir/answer.txt" 2>/dev/null)': $(echo "$out" | tail -3)" "$(since "$t")"
        fi
    fi
fi

# 5. The app's first window: the audit's session, hidden, under scratch state. The Mac's owner may
# have a browser open: with under 15% of memory free, the launch is skipped, not forced.
t=$(started)
free_pct="$(memory_pressure 2>/dev/null | sed -nE 's/.*free percentage: ([0-9]+)%.*/\1/p' | head -1)"
if [[ ! -x "$app/Contents/MacOS/Ragon" ]]; then
    result "desktop app: first window (hidden audit session)" skip "no installed app" "$(since "$t")"
elif [[ -n "$free_pct" && "$free_pct" -lt 15 ]]; then
    result "desktop app: first window (hidden audit session)" skip "the Mac is short of memory (${free_pct}% free); not launching an app beside the owner's work" "$(since "$t")"
elif [[ "$(stat -f%Su /dev/console 2>/dev/null)" != "$(id -un)" ]]; then
    # At the login window, or with another account at the console, there is no window-server session
    # for this user: even a bare Electron app never reaches `ready`, so the app says nothing about itself.
    result "desktop app: first window (hidden audit session)" skip "this user is not logged in at the Mac's console: without that session Electron never reaches ready" "$(since "$t")"
else
    # `ragon app-server` answers the app only once its model server does. A node that does not (closed
    # for a benchmark, or down) is check 4's verdict: the window is then tried against the stand-in
    # run_desktop_qa.py sends with this script (scripts/audit_model_server.py).
    model_url="http://${LAN:-127.0.0.1}:$MODEL_PORT"
    served_by="the node's model server"
    status="$(curl -s -m 20 -o /dev/null -w '%{http_code}' "$model_url/v1/models")"
    if [[ "$status" != "200" ]]; then
        served_by="the stand-in model server (the node answered HTTP $status)"
        printf '%s\n' "${QA_STAND_IN:-}" > "$WORK/audit_model_server.py"
        python3 "$WORK/audit_model_server.py" "$WORK/model-port" &
        stand_in_pid=$!
        for _ in $(seq 1 600); do [[ -s "$WORK/model-port" ]] && break; sleep 0.1; done
        model_url=""
        [[ -s "$WORK/model-port" ]] && model_url="http://127.0.0.1:$(cat "$WORK/model-port")"
    fi
    if [[ -z "$model_url" ]]; then
        result "desktop app: first window (hidden audit session)" fail "the stand-in model server did not start within 60 s; the app was not launched" "$(since "$t")"
    else
        scratch="$WORK/app-state"
        # The home must exist: `ragon app-server` ends at once on a CODEX_HOME that does not.
        mkdir -p "$scratch" "$NEW_HOME/.ragon-app"
        HOME="$NEW_HOME" CODEX_HOME="$NEW_HOME/.ragon-app" RAGON_APP_AUDIT=8 ELECTRON_ENABLE_LOGGING=1 \
            DREAMFERENCE_VLLM_HOST="$model_url" \
            "$app/Contents/MacOS/Ragon" --use-mock-keychain --user-data-dir="$scratch/user-data" \
            > "$scratch/out.log" 2>&1 < /dev/null &
        app_pid=$!
        ragon_seen=false
        for _ in $(seq 1 90); do
            kill -0 "$app_pid" 2>/dev/null || break
            pgrep -f "$app/Contents/Resources/ragon" > /dev/null && ragon_seen=true
            sleep 1
        done
        if kill -0 "$app_pid" 2>/dev/null; then
            kill "$app_pid" 2>/dev/null
            sleep 2
            kill -9 "$app_pid" 2>/dev/null
            tail -20 "$scratch/out.log"
            result "desktop app: first window (hidden audit session)" fail "the app did not quit after its audit session (90 s); bundled ragon started: $ragon_seen" "$(since "$t")"
        else
            wait "$app_pid"
            code=$?
            app_pid=""
            tail -15 "$scratch/out.log"
            if [[ $code -eq 0 && $ragon_seen != true ]]; then
                result "desktop app: first window (hidden audit session)" fail "the app quit with status 0, but no bundled ragon ran during its session" "$(since "$t")"
            elif [[ $code -eq 0 ]]; then
                result "desktop app: first window (hidden audit session)" pass "started and quit cleanly against $served_by; bundled ragon started: $ragon_seen" "$(since "$t")"
            else
                result "desktop app: first window (hidden audit session)" fail "exit $code against $served_by: $(tail -3 "$scratch/out.log" | tr '\n' ' ')" "$(since "$t")"
            fi
        fi
    fi
    [[ -n "${stand_in_pid:-}" ]] && kill "$stand_in_pid" 2>/dev/null
    wait "${stand_in_pid:-}" 2>/dev/null
    stand_in_pid=""
fi

# 6. Uninstall, and the real install untouched.
t=$(started)
if [[ -n "$ragon" ]]; then
    out="$(HOME="$NEW_HOME" tmo 120 "$ragon" uninstall --purge --yes < /dev/null 2>&1)"
    code=$?
    echo "$out"
    rm -rf "$app"
    leftovers="$(ls "$NEW_HOME/.local/bin" 2>/dev/null | tr '\n' ' ')"
    if [[ $code -ne 0 ]]; then
        result "uninstall" fail "ragon uninstall exit $code: $(echo "$out" | tail -3)" "$(since "$t")"
    elif [[ -n "$leftovers" || -e "$app" ]]; then
        result "uninstall" fail "left behind: $leftovers" "$(since "$t")"
    else
        result "uninstall" pass "ragon uninstall --purge --yes, the app folder removed" "$(since "$t")"
    fi
else
    result "uninstall" skip "no fresh install" "$(since "$t")"
fi
t=$(started)
real_after="$(real_version)"
real_app_after="$(stat -f '%m' "$HOME/Applications/Ragon.app" /Applications/Ragon.app 2>/dev/null | tr '\n' ' ')"
if [[ "$real_before" == "$real_after" && "$real_app_before" == "$real_app_after" ]]; then
    result "the Mac's own install is untouched" pass "$real_after" "$(since "$t")"
else
    result "the Mac's own install is untouched" fail "ragon '$real_before' -> '$real_after'; app times '$real_app_before' -> '$real_app_after'" "$(since "$t")"
fi
