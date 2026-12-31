#!/usr/bin/env bash
# The daily x86-64 Linux QA run on a client desktop (docs/dev/testing.md, "Daily QA on the idle
# machines"). Runs ON the desktop, fed on standard input by scripts/qa/run_desktop_qa.py on the
# node, inside the memory- and CPU-bounded scope that script opens. It names no machine: the node
# under test comes in the environment, computed by the node at run time.
#
#   QA_LAN_HOST      the node's name on the LAN (its mDNS name)
#   QA_OVERLAY_HOST  the node's name in the remote-access overlay (empty: no overlay leg)
#   QA_MODEL_PORT    the model server's port (8000)
#   QA_WEB_PORT      `ragon web`'s port (3100)
#
# Every check prints one line `QA-RESULT {"name":…,"status":"pass|fail|skip","detail":…,"seconds":…}`;
# everything else on standard output is the log. What it does, as a user of this desktop would:
# `ragon update` on the desktop's own release install; install.sh from the latest release into a
# throwaway HOME; `ragon --version`; one `ragon exec` against the node over the LAN and over the
# overlay; `ragon web` answering on both; and from a fresh clone of main, the Python package's wheel
# and its test suite in a virtualenv, plus WAV dictation against the CPU speech sidecar. The
# throwaway HOME, the clone and the virtualenv are deleted at the end; the pip cache stays
# (~/.cache/ragon-qa/pip). Where `soffice --version` fails here, the suite leaves out desk check's
# three office cases and says why; run_desktop_qa.py runs them on a guest (desk_office_guest.sh).
set -uo pipefail

REPO_URL="https://github.com/dreamference/ragon"
LAN="${QA_LAN_HOST:-}"
OVERLAY="${QA_OVERLAY_HOST:-}"
MODEL_PORT="${QA_MODEL_PORT:-8000}"
WEB_PORT="${QA_WEB_PORT:-3100}"
CACHE="$HOME/.cache/ragon-qa"
WORK="$CACHE/run"
SCRATCH_HOME="$WORK/home"
REAL_HOME="$HOME"

cleanup_qa() {
    rm -rf "$WORK"
    # If install.sh moved /etc/apparmor.d/ragon-unpacked to $SCRATCH_HOME via passwordless sudo,
    # restore the desktop's own unpacked profile before exiting.
    local own_profile_script="$REAL_HOME/.local/share/dreamference/ragon/app/install-sandbox-profile.sh"
    if [[ -x "$own_profile_script" ]] && command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
        "$own_profile_script" >/dev/null 2>&1 || true
    fi
}

rm -rf "$WORK"
mkdir -p "$WORK" "$CACHE/pip"
trap cleanup_qa EXIT

# result NAME STATUS DETAIL SECONDS: one machine-readable line.
result() {
    python3 -c 'import json, sys; print("QA-RESULT " + json.dumps({"name": sys.argv[1], "status": sys.argv[2], "detail": sys.argv[3][-600:], "seconds": int(sys.argv[4])}))' \
        "$1" "$2" "$3" "$4"
}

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

# The latest release, from the web page's redirect rather than the API: unauthenticated API calls
# share 60 an hour with every other machine behind the same public address, and `ragon update` and
# install.sh need theirs.
# release_tag URL: the tag a `/releases/latest` redirect points at, empty when there is none (with no
# published release the page redirects to `/releases`, which has no `/tag/` part).
release_tag() {
    [[ "$1" == */tag/* ]] && sed -E 's#.*/tag/v?##' <<< "$1"
    return 0
}
latest="$(release_tag "$(curl -fsSI -m 30 -o /dev/null -w '%{redirect_url}' "$REPO_URL/releases/latest")")"
log "latest release: ${latest:-unknown}"

# A check that met GitHub's rate limit for unauthenticated calls proves nothing about Ragon: it
# is skipped with that reason rather than failed.
# install.sh's curl says only "403", so the budget itself is asked too (that call is free).
rate_limited() {
    grep -qi 'rate limit' <<< "$1" && return 0
    [[ "$(curl -s -m 20 https://api.github.com/rate_limit \
        | python3 -c 'import json, sys; print(json.load(sys.stdin)["rate"]["remaining"])' 2>/dev/null)" == "0" ]]
}

# 1. `ragon update` on the desktop's own release install, as its user runs it.
t=$(started)
real="$HOME/.local/bin/ragon"
if [[ -x "$real" ]]; then
    before="$("$real" --version 2>&1 | tail -1)"
    out="$(timeout 600 "$real" update 2>&1)"
    code=$?
    after="$("$real" --version 2>&1 | tail -1)"
    echo "$out"
    if [[ $code -ne 0 ]] && rate_limited "$out"; then
        result "ragon update (the desktop's install)" skip "GitHub's API rate limit for this network" "$(since "$t")"
    elif [[ $code -ne 0 ]]; then
        result "ragon update (the desktop's install)" fail "exit $code: $(echo "$out" | tail -3)" "$(since "$t")"
    elif [[ -n "$latest" ]] && ! shows_version "$after" "$latest"; then
        result "ragon update (the desktop's install)" fail "$before -> $after, latest is $latest" "$(since "$t")"
    else
        result "ragon update (the desktop's install)" pass "$before -> $after" "$(since "$t")"
    fi
else
    result "ragon update (the desktop's install)" skip "no release install at ~/.local/bin/ragon" "$(since "$t")"
fi

# 2. install.sh from the latest release into a throwaway HOME: a fresh client install.
t=$(started)
mkdir -p "$SCRATCH_HOME"
ragon=""
if [[ -z "$latest" ]] && curl -fsSI -m 30 -o /dev/null "$REPO_URL/releases" 2>/dev/null; then
    # The releases page answers but names no latest tag: nothing is published, so nothing to install.
    result "install.sh into a throwaway HOME" skip "no published release at $REPO_URL/releases yet" "$(since "$t")"
elif curl -fsSL -m 120 -o "$WORK/install.sh" "$REPO_URL/releases/latest/download/install.sh"; then
    # Standard input is the script bash is reading: the installer gets none. One retry:
    # the API answered once in compact JSON (install.sh reads the tag from a pretty-printed line:
    # "has no tag") and in pretty JSON a minute later.
    for attempt in 1 2; do
        out="$(HOME="$SCRATCH_HOME" timeout 900 bash "$WORK/install.sh" --role client 2>&1 < /dev/null)"
        code=$?
        [[ $code -eq 0 ]] && break
        echo "$out"
        echo "== install.sh attempt $attempt failed (exit $code)"
        rate_limited "$out" && break
        sleep 30
    done
    echo "$out"
    if [[ $code -eq 0 && -x "$SCRATCH_HOME/.local/bin/ragon" ]]; then
        ragon="$SCRATCH_HOME/.local/bin/ragon"
        result "install.sh into a throwaway HOME" pass "$(echo "$out" | grep -m1 -i 'done\|installed' || true)" "$(since "$t")"
    elif rate_limited "$out"; then
        result "install.sh into a throwaway HOME" skip "GitHub's API rate limit for this network" "$(since "$t")"
    else
        # What the API answered, for the log: install.sh reads the tag from it line by line.
        curl -s -m 20 -H "Accept: application/vnd.github+json" https://api.github.com/repos/dreamference/ragon/releases/latest \
            | head -c 300 | head -3 | sed 's/^/   api: /'
        echo  # head -c leaves no final newline, and a result line must start its own line
        result "install.sh into a throwaway HOME" fail "exit $code: $(echo "$out" | tail -3)" "$(since "$t")"
    fi
else
    result "install.sh into a throwaway HOME" fail "could not download install.sh from the latest release" "$(since "$t")"
fi

# 3. `ragon --version` of the fresh install.
t=$(started)
if [[ -n "$ragon" ]]; then
    version="$(HOME="$SCRATCH_HOME" "$ragon" --version 2>&1 | tail -1)"
    if [[ -n "$latest" ]] && shows_version "$version" "$latest"; then
        result "ragon --version" pass "$version" "$(since "$t")"
    else
        result "ragon --version" fail "'$version', latest release is ${latest:-unknown}" "$(since "$t")"
    fi
else
    result "ragon --version" skip "no fresh install" "$(since "$t")"
fi

# Without a fresh install, the legs below use the desktop's own `ragon` (with the same throwaway HOME
# and CODEX_HOME), so one failed install does not hide the rest.
which_ragon="the fresh install"
if [[ -z "$ragon" && -x "$real" ]]; then
    ragon="$real"
    which_ragon="the desktop's own ragon, $("$real" --version 2>&1 | tail -1)"
fi

# 4. One `ragon exec` per leg. A model gate answering 403 is a benchmark run holding the server: the
# leg is skipped, not failed. The session's CODEX_HOME is its own, under the throwaway HOME, and the
# launcher's file index stays off (DREAMFERENCE_RAGON_DOCS=0, docs/dev/testing.md).
# The LAN leg finds the node as a fresh user's client does: by its mDNS advertisement, confirmed once
# by name (`ragon login --primary`), so the session uses the address the advertisement gives. Naming the
# model server by its .local name instead made the check depend on this desktop's resolver: here a
# .local lookup takes 10 s (the unicast SOA query for "local" goes unanswered), the launcher's
# one-second probe never got an answer, and every run waited out the timeout (11-10 to 11-28). The
# overlay leg names its host: the overlay has no mDNS advertisement.
# Makes $1 the primary of the profile $2, as a user who says yes to its name and fingerprint. Prints
# why not and fails. A refusal is in the launcher's JSON line; its exit code is 0 all the same.
confirm_primary() {
    local name="$1" codex="$2" said certificate attempt
    login() {
        env -u DREAMFERENCE_VLLM_HOST HOME="$SCRATCH_HOME" CODEX_HOME="$codex" \
            timeout 60 "$ragon" login --primary "$name" "$@" --json < /dev/null 2>&1 | tail -n 1
    }
    # Over Wi-Fi with many advertised nodes, one 4.5 s mDNS browse can miss the node's multicast packet.
    for attempt in 1 2 3 4; do
        said="$(login --look)"
        certificate="$(python3 -c 'import json, sys; d = json.loads(sys.argv[1]); print("" if d.get("error") else d.get("certificate") or "")' "$said" 2>/dev/null)"
        [[ -n "$certificate" ]] && break
        [[ $attempt -lt 4 ]] && sleep "${QA_BROWSE_RETRY_SLEEP:-2}"
    done
    if [[ -n "$certificate" ]]; then
        said="$(login --fingerprint "$certificate")"
        python3 -c 'import json, sys; sys.exit(json.loads(sys.argv[1]).get("ok") is not True)' "$said" 2>/dev/null && return 0
    fi
    echo "$said"
    return 1
}

exec_leg() {
    local leg="$1" host="$2" t code status answer lookup
    t=$(started)
    local name="ragon exec over the $leg"
    if [[ -z "$ragon" ]]; then
        result "$name" skip "no ragon to run" "$(since "$t")"
        return
    fi
    read -r status lookup < <(curl -s -m 20 -o /dev/null -w '%{http_code} %{time_namelookup}' \
        "http://$host:$MODEL_PORT/v1/models")
    if [[ "$status" == "403" ]]; then
        result "$name" skip "the model gate is closed (a benchmark run holds the server)" "$(since "$t")"
        return
    fi
    if [[ "$status" != "200" ]]; then
        result "$name" fail "the model server did not answer /v1/models (HTTP $status)" "$(since "$t")"
        return
    fi
    local dir="$WORK/exec-$leg"
    mkdir -p "$dir" "$SCRATCH_HOME/.ragon-$leg"
    local -a target=(DREAMFERENCE_VLLM_HOST="http://$host:$MODEL_PORT")
    if [[ "$leg" == LAN ]]; then
        target=()
        if ! out="$(confirm_primary "${host%.local}" "$SCRATCH_HOME/.ragon-$leg")"; then
            result "$name" fail "${host%.local} was not confirmed as the primary: $out" "$(since "$t")"
            return
        fi
    fi
    rm -f "$dir/answer.txt"
    out="$(cd "$dir" && env -u DREAMFERENCE_VLLM_HOST HOME="$SCRATCH_HOME" \
        CODEX_HOME="$SCRATCH_HOME/.ragon-$leg" DREAMFERENCE_RAGON_DOCS=0 "${target[@]}" \
        timeout 300 "$ragon" exec --skip-git-repo-check --output-last-message "$dir/answer.txt" \
        "Reply with exactly one word: pong" < /dev/null 2>&1)"
    code=$?
    answer=""
    [[ -f "$dir/answer.txt" ]] && answer="$(tr -d '[:space:][:punct:]' < "$dir/answer.txt" | tr '[:upper:]' '[:lower:]')"
    if [[ $code -eq 0 && "$answer" == "pong" ]]; then
        result "$name" pass "answered pong ($which_ragon)" "$(since "$t")"
    elif [[ $code -eq 0 && "$answer" == *pong* ]]; then
        result "$name" pass "answered '$(head -c 80 "$dir/answer.txt")'" "$(since "$t")"
    elif [[ $code -ne 0 && "$out" == *"503"*"running a benchmark"* ]]; then
        result "$name" skip "model busy (benchmark)" "$(since "$t")"
    else
        local err_line tail_out raw_answer=""
        [[ -f "$dir/answer.txt" ]] && raw_answer="$(head -c 80 "$dir/answer.txt")"
        err_line="$(grep -m1 '^Error:' <<< "$out" || true)"
        tail_out="$(echo "$out" | tail -3)"
        [[ -n "$err_line" && "$tail_out" != *"$err_line"* ]] && tail_out="$err_line"$'\n'"$tail_out"
        result "$name" fail "exit $code, answer '$raw_answer' ($which_ragon, ${target[*]:-found by name}, $host resolved in ${lookup:-?}s here): $tail_out" "$(since "$t")"
    fi
}

web_leg() {
    local leg="$1" host="$2" t status
    t=$(started)
    status="$(curl -s -m 20 -o /dev/null -w '%{http_code}' "http://$host:$WEB_PORT/")"
    case "$status" in
        200 | 301 | 302 | 401) result "ragon web over the $leg" pass "HTTP $status" "$(since "$t")" ;;
        *) result "ragon web over the $leg" fail "HTTP $status from port $WEB_PORT" "$(since "$t")" ;;
    esac
}

if [[ -n "$LAN" ]]; then
    exec_leg LAN "$LAN"
    web_leg LAN "$LAN"
else
    result "ragon exec over the LAN" fail "no LAN name for the node was given" 0
fi

# The overlay leg only while this desktop's overlay client is connected and resolves the name.
overlay_up=""
if [[ -n "$OVERLAY" ]] && command -v netbird > /dev/null 2>&1 \
    && netbird status 2>/dev/null | grep -q '^Management: Connected' \
    && getent hosts "$OVERLAY" > /dev/null 2>&1; then
    overlay_up=1
fi
if [[ -n "$overlay_up" ]]; then
    exec_leg overlay "$OVERLAY"
    web_leg overlay "$OVERLAY"
else
    result "ragon exec over the overlay" skip "the overlay is not connected here, or the node has no overlay name" 0
fi

# Desk check's office cases need a LibreOffice that starts. Where `soffice --version` fails, they are
# deselected (DESK_DESELECT) and reported as skipped here, with the reason; the node runs them on a
# guest. The PDF case and every other test stay.
office_skip() {
    DESK_DESELECT=()
    local out code file
    local test="tests/test_desk_check_real_tools.py::test_desk_check_opens_a_reference_output_with_the_real_tools"
    out="$(timeout 60 soffice --version 2>&1)"
    code=$?
    [[ $code -eq 0 ]] && return 0
    for file in lease_renewal_letter.docx sales_totals.xlsx ops_meeting.pptx; do
        DESK_DESELECT+=(--deselect "$test[$file]")
    done
    result "Desk check: office files on this desktop" skip \
        "docx, xlsx and pptx not run here: soffice --version failed (exit $code): $(tail -2 <<< "$out" | tr '\n' ' ')" 0
}

# 5. The Python package from a fresh clone of main: its wheel, and its test suite in a virtualenv.
# PyTorch (sentence-transformers') comes from its CPU index: CUDA's wheels are gigabytes this
# desktop does not need, and the suite never uses a GPU.
t=$(started)
export PIP_CACHE_DIR="$CACHE/pip" PIP_DISABLE_PIP_VERSION_CHECK=1
src="$WORK/src"
if ! git clone -q --depth 1 "$REPO_URL" "$src" 2>&1; then
    result "Python package: wheel" fail "git clone of main failed" "$(since "$t")"
    result "Python package: test suite" skip "no clone" 0
    result "Desktop dictation: speech sidecar" skip "no clone" 0
else
    printf 'QA-SOURCE-HEAD %s\n' "$(git -C "$src" rev-parse HEAD)"
    log "main at $(git -C "$src" log --oneline -1)"
    python3 -m venv "$WORK/venv"
    py="$WORK/venv/bin/python"
    if "$py" -m pip install -q torch --index-url https://download.pytorch.org/whl/cpu \
        && "$py" -m pip install -q -e "$src[dev]" pytest build; then
        if out="$(cd "$src" && "$py" -m build --wheel -o "$WORK/dist" . 2>&1)"; then
            result "Python package: wheel" pass "$(ls "$WORK/dist")" "$(since "$t")"
        else
            echo "$out"
            result "Python package: wheel" fail "$(echo "$out" | tail -3)" "$(since "$t")"
        fi
        office_skip
        t=$(started)
        out="$(cd "$src" && "$py" -m pytest tests/ -q -p no:cacheprovider "${DESK_DESELECT[@]}" 2>&1)"
        code=$?
        echo "$out" | tail -40
        summary="$(echo "$out" | tail -1)"
        if [[ $code -eq 0 ]]; then
            result "Python package: test suite" pass "$summary" "$(since "$t")"
        else
            result "Python package: test suite" fail "$(echo "$out" | grep -E '^(FAILED|ERROR) ' | head -8 | tr '\n' ' ') $summary" "$(since "$t")"
        fi
        t=$(started)
        if out="$(bash "$src/scripts/qa/desktop_speech_qa.sh" "$py" 2>&1)"; then
            result "Desktop dictation: speech sidecar" pass "$(tail -1 <<< "$out")" "$(since "$t")"
        else
            echo "$out" | tail -20
            result "Desktop dictation: speech sidecar" fail "$(echo "$out" | tail -8)" "$(since "$t")"
        fi
    else
        result "Python package: wheel" fail "pip install of the package failed" "$(since "$t")"
        result "Python package: test suite" skip "the package did not install" 0
        result "Desktop dictation: speech sidecar" skip "the package did not install" 0
    fi
fi

# 6. The packaged Linux .deb `ragon-app`: launch under `xvfb-run` without `--no-sandbox` over CDP,
# asserting `.composer` renders and the bundled `ragon app-server` initializes inside the AppArmor
# user-namespace sandbox (`scripts/ci/linux_deb_app_smoke.py`).
app_covered() {
    local candidate="$1" target sysctl="${QA_USERNS_SYSCTL:-/proc/sys/kernel/apparmor_restrict_unprivileged_userns}"
    local profiles="${QA_APPARMOR_DIR:-/etc/apparmor.d}"
    [[ -x "$candidate" ]] || return 1
    [[ "$(cat "$sysctl" 2>/dev/null)" == "1" ]] || return 0
    target="$(readlink -f "$candidate" 2>/dev/null || echo "$candidate")"
    if [[ ! -x "$(dirname "$target")/resources/ragon" && -f "$target" ]]; then
        local wrapped
        wrapped="$(sed -nE 's/^[[:space:]]*exec[[:space:]]+"?([^"[:space:]]+)"?.*/\1/p' "$target" | head -1)"
        [[ -n "$wrapped" && -f "$wrapped" ]] && target="$(readlink -f "$wrapped" 2>/dev/null || echo "$wrapped")"
    fi
    grep -F -l -s -- "\"$target\"" "$profiles"/* 2>/dev/null \
        | xargs -r -d '\n' grep -E -l -s -- '^[[:space:]]*userns[[:space:]]*,' 2>/dev/null \
        | grep -q .
}

app_leg() {
    local smoke="${1:-}" t name="ragon-app (.deb startup, CDP composer & AppArmor sandbox)"
    t=$(started)
    local app_bin="" app_which=""
    local fresh_app="$SCRATCH_HOME/.local/bin/ragon-app"
    local system_app="${QA_SYSTEM_RAGON_APP:-/usr/bin/ragon-app}"
    local desktop_app="${REAL_HOME:-$HOME}/.local/bin/ragon-app"
    if app_covered "$fresh_app"; then
        app_bin="$fresh_app"
        app_which="the fresh install"
    elif app_covered "$system_app"; then
        app_bin="$system_app"
        app_which="the system .deb install ($system_app)"
    elif app_covered "$desktop_app"; then
        app_bin="$desktop_app"
        app_which="the desktop's own install ($desktop_app)"
    elif [[ -x "$fresh_app" ]]; then
        app_bin="$fresh_app"
        app_which="the fresh install (unprofiled)"
    elif [[ -x "$system_app" ]]; then
        app_bin="$system_app"
        app_which="the system .deb install ($system_app, unprofiled)"
    elif [[ -x "$desktop_app" ]]; then
        app_bin="$desktop_app"
        app_which="the desktop's own install ($desktop_app, unprofiled)"
    fi
    if [[ -z "$app_bin" ]]; then
        result "$name" skip "no packaged ragon-app installed" "$(since "$t")"
        return
    fi
    if [[ -z "$smoke" || ! -f "$smoke" ]]; then
        result "$name" fail "missing smoke verifier script (${smoke:-unset})" "$(since "$t")"
        return
    fi
    local -a smoke_args=("$app_bin")
    if [[ "$(cat "${QA_USERNS_SYSCTL:-/proc/sys/kernel/apparmor_restrict_unprivileged_userns}" 2>/dev/null)" == "1" ]]; then
        smoke_args=(--require-apparmor "$app_bin")
    fi
    local out code
    out="$(python3 "$smoke" "${smoke_args[@]}" 2>&1)"
    code=$?
    echo "$out"
    if [[ $code -eq 0 ]]; then
        result "$name" pass "$(echo "$out" | tail -1) ($app_which)" "$(since "$t")"
    else
        result "$name" fail "exit $code ($app_which): $(echo "$out" | tail -4 | tr '\n' ' ')" "$(since "$t")"
    fi
}

smoke_script="${QA_SMOKE_SCRIPT:-}"
if [[ -z "$smoke_script" && -n "${BASH_SOURCE[0]:-}" && -f "$(dirname "${BASH_SOURCE[0]}")/../ci/linux_deb_app_smoke.py" ]]; then
    smoke_script="$(cd "$(dirname "${BASH_SOURCE[0]}")/../ci" && pwd)/linux_deb_app_smoke.py"
fi
if [[ -z "$smoke_script" && -f "$src/scripts/ci/linux_deb_app_smoke.py" ]]; then
    smoke_script="$src/scripts/ci/linux_deb_app_smoke.py"
fi
app_leg "$smoke_script"
