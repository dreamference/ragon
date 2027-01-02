#!/usr/bin/env bash
# Makes a fresh arm64 Ubuntu 24.04 machine one on which .github/workflows/release-check-suites.yml passes: all
# suites of scripts/release_check_suites.py and the packaged Admin step. No GPU, no model server, no fleet.
#
# Once, as root, from a checkout (idempotent; about 16 GB of memory and 60 GB of disk):
#   sudo bash .github/scripts/release_check_machine.sh setup [--user NAME] [--runner-dir DIR] [--recorded-search | --live-search]
#     packages, Docker, Node, NSIS, the pinned images, the reference Codex (checksum), an unprivileged user
#     (default ragon-check) and DIR/.env, the environment file the Actions runner reads from its own folder
#     (default: actions-runner in the user's home). --recorded-search serves searches from local
#     recordings. --live-search explicitly permits paced public searches. With neither, the legacy
#     opt-out remains available for the release that reports those searches as not run (0.9.11).
# Only on a machine made for this: setup, start, stop and admin refuse without /etc/ragon-release-check-machine, a
# file of root's that the creation of the virtual machine writes (cloud-init: write_files). This script never
# writes it. Do not make it by hand on a machine with any other use: setup changes packages, accounts and services.
# It registers no runner and asks for no token. The user is in the docker group, which equals root: use a
# disposable machine that holds no keys, sign-ins or backups.
#
# By the workflow, as that user, for each run:
#   check machine   names every missing tool and variable the machine itself owes, then fails
#   start           the candidate's node on this machine: the stub on port 8000, the four sidecars, `ragon web`
#   check           the same as `check machine`, and what the workflow's own steps must have set
#   admin CASE      one packaged Admin case (restart, cli, company, local) against its own fresh primary
#                   exit 0: passed; 10: it came to its last check and failed there, nowhere else; any other
#                   exit: it did not run (release_check_admin_verdict.py reads that from the test's report)
#   stop            ends what start began
#
# Not made here: the real ragon-engine and the seeded Admin node of the web-candidate step (RAGON_ASK_ENGINE_PORT,
# RAGON_ASK_CONF_ARGS in DIR/.env). Without them that step fails, and the release with it.
#
# Every secret is made here, for one run: the sidecars' own, and each primary's admin password.
# An Admin primary lives in a bubblewrap namespace with its own loopback, host name, /tmp and CA bundle, so its
# ports (8000, 3100, 18000, 18100) never meet the stub's, the sidecar node's or another case's.
set -euo pipefail

SELF=$(readlink -f "${BASH_SOURCE[0]}")
ROOT=$(cd "$(dirname "$SELF")/../.." && pwd)
HELPER=$ROOT/.github/scripts/release_check_primary.py
VERDICT=$ROOT/.github/scripts/release_check_admin_verdict.py

NODE=v24.19.0
NODE_SHA=01443c1e1a29e531ccad5a46fefa6df490d2189c49f7955904aecdbb0fe86fdc
CODEX=rust-v0.158.0
CODEX_FILE=codex-aarch64-unknown-linux-musl
CODEX_SHA=91e3fafe5ff845a8f685a05d04919146fb30fdc9245af1a42a2f7f239959e90c
OPT=/opt/ragon-release-check
MARKER=/etc/ragon-release-check-machine
TOOLS=(docker node npm npx git curl openssl strace bwrap xvfb-run xauth certutil makensis dpkg-deb)

say() { echo "release-check-machine: $*"; }
die() { echo "::error::release-check-machine: $*" >&2; exit 1; }

# Whether this machine was created for the release check: root's own plain file, writable by nobody else.
provisioned() {
    local owner mode
    [[ -f $MARKER && ! -L $MARKER ]] || return 1
    read -r owner mode < <(stat -c '%u %a' "$MARKER") || return 1
    # an Admin case's namespace knows only its own user: root's files belong to the overflow user there
    [[ $owner == 0 || (${1:-} == admin-inside && $owner == "$(cat /proc/sys/kernel/overflowuid)") ]] || return 1
    ((!(8#$mode & 8#022)))
}

# The images the suites and sidecars use, read from the files that pin them.
images() {
    python3 - "$ROOT" <<'PY'
import re, sys
from pathlib import Path

root = Path(sys.argv[1])
files = {
    "tests/test_accounts_enterprise_keycloak.py": "IMAGE",
    "dreamference/forge/forge_settings.py": r"\w*IMAGE",
    "dreamference/chat/speech_sidecar.py": "STT_IMAGE",
    "dreamference/chat/searxng_sidecar.py": "SEARXNG_IMAGE",
    "dreamference/chat/image_search_sidecar.py": "IMAGE_SEARCH_SERVICE_IMAGE",
}
for name, constant in files.items():
    text = (root / name).read_text(encoding="utf-8")
    found = re.search(rf'^\s*{constant}\b[^=\n]*=\s*((?:\(\s*)?(?:"[^"\n]*"\s*)+)', text, re.M)
    if not found:
        sys.exit(f"no pinned image in {name}")
    print("".join(re.findall(r'"([^"\n]*)"', found[1])))
PY
}

# fetch URL SHA256 FILE: a download that is not the pinned file is an error.
fetch() {
    curl -fsSL --retry 3 --proto '=https' --proto-redir '=https' -o "$3" "$1"
    echo "$2  $3" | sha256sum -c --quiet - || die "checksum of $1 differs"
}

setup() {
    local user=ragon-check runner="" live=0 home uid work image
    while (($#)); do
        case "$1" in
            --user) user=$2; shift ;;
            --runner-dir) runner=$2; shift ;;
            --live-search) [[ $live == 0 ]] || die "choose one search mode"; live=1 ;;
            --recorded-search) [[ $live == 0 ]] || die "choose one search mode"; live=recorded ;;
            *) die "setup: unknown argument $1" ;;
        esac
        shift
    done
    ((EUID == 0)) || die "setup runs as root"
    [[ $(uname -m) == aarch64 ]] || die "arm64 only: the pinned programs are arm64"
    # shellcheck source=/dev/null
    [[ $(. /etc/os-release && echo "$ID $VERSION_ID") == "ubuntu 24.04" ]] || die "Ubuntu 24.04 only"
    [[ $user =~ ^[a-z][a-z0-9-]{0,30}$ && $user != root ]] || die "not a user name for this: $user"
    work=$(mktemp -d)
    # shellcheck disable=SC2064
    trap "rm -rf '$work'" EXIT

    say "packages"
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
        apparmor bubblewrap ca-certificates curl dbus-user-session docker.io git iproute2 iptables \
        libnss3-tools libpam-systemd nsis openssl procps python3 python3-pip python3-venv strace systemd \
        xauth xvfb xz-utils zstd >/dev/null
    # what the desktop app's .deb depends on: the workflow unpacks that .deb and does not install it
    apt-get install -y -qq --no-install-recommends \
        libasound2t64 libdrm2 libgbm1 libgtk-3-0t64 libnotify4 libnss3 libxss1 libxtst6 xdg-utils >/dev/null

    say "Node $NODE and the reference Codex $CODEX"
    mkdir -p "$OPT"
    if [[ $("$OPT/node/bin/node" --version 2>/dev/null) != "$NODE" ]]; then
        fetch "https://nodejs.org/dist/$NODE/node-$NODE-linux-arm64.tar.xz" "$NODE_SHA" "$work/node.tar.xz"
        rm -rf "$OPT/node" && mkdir "$OPT/node"
        tar -xJf "$work/node.tar.xz" -C "$OPT/node" --strip-components=1 --no-same-owner
    fi
    ln -sf "$OPT"/node/bin/{node,npm,npx} /usr/local/bin/
    if [[ $(cat "$OPT/codex.sha256" 2>/dev/null) != "$CODEX_SHA" ]]; then
        fetch "https://github.com/openai/codex/releases/download/$CODEX/$CODEX_FILE.tar.gz" "$CODEX_SHA" "$work/codex.tar.gz"
        tar -xzf "$work/codex.tar.gz" -C "$OPT" --no-same-owner "$CODEX_FILE"
        echo "$CODEX_SHA" >"$OPT/codex.sha256"
    fi
    "$OPT/$CODEX_FILE" --version

    say "the browser's system libraries"
    # the checked-out app's own test runner, so the list fits the browser the workflow installs: `npm ci` takes only
    # what the lockfile names, each package by its checksum, and runs none of their scripts
    mkdir "$work/runner" && cp "$ROOT"/desktop/electron/package{,-lock}.json "$work/runner/"
    (cd "$work/runner" && npm ci --ignore-scripts --no-audit --no-fund &&
        node_modules/.bin/playwright install-deps chromium) >"$work/deps.log" 2>&1 ||
        { tail -n 20 "$work/deps.log"; die "browser libraries"; }

    say "user $user"
    id "$user" >/dev/null 2>&1 || useradd --create-home --shell /bin/bash "$user"
    usermod -aG docker "$user"
    home=$(getent passwd "$user" | cut -d: -f6) uid=$(id -u "$user")
    runner=${runner:-$home/actions-runner}
    # the sidecars' units are the user's own services: they need a user manager without a sign-in
    mkdir -p /var/lib/systemd/linger && : >"/var/lib/systemd/linger/$user"
    systemctl start "user@$uid.service"

    # Ubuntu 24.04 refuses bwrap a user namespace without a profile: the one `ragon-admin host setup` writes.
    if ! runuser -u "$user" -- bwrap --ro-bind / / --dev /dev --proc /proc --unshare-net true 2>/dev/null; then
        say "AppArmor profile for bwrap"
        printf '%s\n' 'abi <abi/4.0>,' 'include <tunables/global>' \
            'profile ragon-bwrap /usr/bin/bwrap flags=(unconfined) {' '  userns,' '}' >/etc/apparmor.d/ragon-bwrap
        apparmor_parser -r /etc/apparmor.d/ragon-bwrap
        runuser -u "$user" -- bwrap --ro-bind / / --dev /dev --proc /proc --unshare-net true || die "bwrap cannot make a namespace"
    fi

    say "images"
    systemctl enable --now docker.service >/dev/null 2>&1 || systemctl start docker.service
    images >"$work/images"
    local pids=() pid
    while read -r image; do
        { docker image inspect "$image" >/dev/null 2>&1 || docker pull -q "$image"; } &
        pids+=($!)
    done <"$work/images"
    for pid in "${pids[@]}"; do wait "$pid" || die "an image could not be pulled"; done

    say "environment file $runner/.env"
    [[ -d $runner ]] || install -d -o "$user" -g "$user" "$runner"
    {
        echo "XDG_RUNTIME_DIR=/run/user/$uid"
        echo "RAGON_CONFORM_CODEX=$OPT/$CODEX_FILE"
        echo "RAGON_CONFORM_HERMETIC_PRIMARY=1"
        echo "RAGON_TEST_MAKENSIS=$(command -v makensis)"
        echo "RAGON_SIDECAR_LIVE=linux"
        echo "RAGON_SIDECAR_ON_NODE=1"
        echo "RAGON_SIDECAR_WEB_URL=http://127.0.0.1:3100"
        echo "RAGON_SIDECAR_FORGE_SSH=2222"
        echo "RAGON_SIDECAR_LIVE_SEARCH_OK=$live"
        true
    } >"$work/env"
    install -m 644 -o "$user" -g "$user" "$work/env" "$runner/.env"
    say "ready. Search mode: $live (0=off, 1=live, recorded=local)"
}

# Names everything that is missing at once. `check machine` leaves out what the workflow's steps set.
check() {
    local missing=() tool
    case "${RAGON_SIDECAR_LIVE_SEARCH_OK:-}" in
        0|1|recorded) ;;
        *) missing+=("RAGON_SIDECAR_LIVE_SEARCH_OK (0, 1, or recorded)") ;;
    esac
    provisioned || missing+=("$MARKER (a machine created for the release check)")
    for tool in "${TOOLS[@]}"; do command -v "$tool" >/dev/null || missing+=("tool $tool"); done
    docker info >/dev/null 2>&1 || missing+=("a Docker daemon this user can reach")
    local image
    while read -r image; do
        docker image inspect "$image" >/dev/null 2>&1 || missing+=("image ${image%%@*}")
    done < <(images)
    bwrap --ro-bind / / --dev /dev --proc /proc --unshare-net true 2>/dev/null || missing+=("a namespace for bwrap")
    [[ -d ${XDG_RUNTIME_DIR:-/nonexistent} ]] || missing+=("XDG_RUNTIME_DIR (this user's service manager)")
    local names
    names=$(python3 - "$ROOT" "${1:-all}" <<'PY'
import os, sys
from pathlib import Path

sys.path.insert(0, str(Path(sys.argv[1]) / "scripts"))
import release_check_suites as rcs

by_workflow = {
    "RAGON_CONFORM_RAGON", "RAGON_T9_BINARY", "RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR",
    "RAGON_IMAGE_SECRET", "RAGON_SIDECAR_PIDS", "RAGON_REMOTE_REACHABILITY_BIN_DIR",
}  # fmt: skip
wanted = [suite for suite in rcs.SUITES if not suite.explicit_only]
found = {key: suite.name for suite in wanted for key in rcs.unarmed(suite, dict(os.environ))}
if sys.argv[2] == "machine":
    found = {key: name for key, name in found.items() if key not in by_workflow}
else:
    for key in ("RAGON_CANDIDATE_VERSION", "RAGON_GATE_APP", "PLAYWRIGHT_BROWSERS_PATH"):
        if not os.environ.get(key):
            found[key] = "every candidate suite" if key == "RAGON_CANDIDATE_VERSION" else "the Admin step"
    if found.get("RAGON_GATE_APP") is None and not os.access(os.environ["RAGON_GATE_APP"], os.X_OK):
        found["RAGON_GATE_APP"] = "the Admin step"
for key, name in sorted(found.items()):
    print(f"variable {key} ({name})")
PY
    ) || missing+=("the suites' own list (scripts/release_check_suites.py does not load)")
    if [[ -n $names ]]; then
        while read -r tool; do missing+=("$tool"); done <<<"$names"
    fi
    if [[ ${1:-all} != machine ]]; then
        [[ -d $ROOT/codex/codex-rs ]] || missing+=("the Codex submodule (desktop-parity)")
        while read -r tool; do missing+=("library $tool (the packaged app)"); done \
            < <(ldd "${RAGON_GATE_APP:-/bin/true}" 2>/dev/null | awk '/not found/ {print $1}' | sort -u)
        curl -fsS -m 5 -o /dev/null http://127.0.0.1:8000/ragon/v1/info 2>/dev/null || missing+=("the stub on 127.0.0.1:8000")
    fi
    if ((${#missing[@]})); then
        for tool in "${missing[@]}"; do echo "::error::missing on this machine: $tool"; done
        return 1
    fi
    say "nothing is missing"
}

# What the runs of one job share: the candidate's programs, a folder for logs and state.
job_env() {
    : "${RUNNER_TEMP:?the job folder}" "${RAGON_E2E_RAGON:?the candidate ragon}"
    BIN=$(dirname "$RAGON_E2E_RAGON")
    STATE=$RUNNER_TEMP/release-check
    mkdir -p "$STATE/log"
}

# part NAME COMMAND...: one step of start, its output in a log that is shown only when it fails.
part() {
    local name=$1 began=$SECONDS rc=0
    shift
    "$@" >"$STATE/log/$name.log" 2>&1 </dev/null || rc=$?
    say "$name: exit $rc after $((SECONDS - began)) s"
    ((rc == 0)) || tail -n 30 "$STATE/log/$name.log"
    return "$rc"
}

# until_ok SECONDS COMMAND...: waits for a service to answer.
until_ok() {
    local end=$((SECONDS + $1))
    shift
    until "$@" >/dev/null 2>&1; do
        ((SECONDS < end)) || return 1
        sleep 1
    done
}

proxy_pid() { pgrep -fo -- "docker-proxy .*-host-ip 127\.0\.0\.1 -host-port $1 "; }
speech_model() { curl -fsS -m 5 http://127.0.0.1:8100/v1/models | grep -q '"id"'; }

# Start the candidate's usual SearXNG image with local engines in its own container.
start_search() {
    case "${RAGON_SIDECAR_LIVE_SEARCH_OK:-}" in
        0|1) ragon-admin searxng start ;;
        recorded)
            local image network
            image=$(python3 -c 'from dreamference.chat.searxng_sidecar import SEARXNG_IMAGE; print(SEARXNG_IMAGE)') || return
            network=$(python3 -c 'from dreamference.chat.sidecar_network import SIDECAR_NETWORK, SidecarNetwork; print(SIDECAR_NETWORK) if SidecarNetwork.ensure() else exit(1)') || return
            docker run -d --pull=never --name dreamference-searxng --network "$network" \
                -p 127.0.0.1:8888:8080 \
                --mount "type=bind,src=$ROOT/scripts/search_standin.py,dst=/recorded-search.py,readonly" \
                --entrypoint /usr/local/searxng/.venv/bin/python "$image" \
                /recorded-search.py node --settings /etc/searxng/settings.yml -- \
                /usr/local/searxng/entrypoint.sh
            ;;
        *) die "RAGON_SIDECAR_LIVE_SEARCH_OK must be 0, 1, or recorded" ;;
    esac
}

start() {
    case "${RAGON_SIDECAR_LIVE_SEARCH_OK:-}" in
        0|1|recorded) ;;
        *) die "RAGON_SIDECAR_LIVE_SEARCH_OK must be 0, 1, or recorded" ;;
    esac
    job_env
    : "${GITHUB_ENV:?}" "${GITHUB_PATH:?}"
    local venv=$RUNNER_TEMP/venv programs=$HOME/.local/share/dreamference/ragon/bin pid pids=() url secret
    mkdir -p "$programs"
    install -m 755 "$BIN"/* "$programs/"
    export PATH=$venv/bin:$programs:$PATH VIRTUAL_ENV=$venv
    [[ -x $venv/bin/python3 ]] || part venv python3 -m venv "$venv"
    part install "$venv/bin/python3" -m pip install -q -e "$ROOT[dev,sdk]"

    setsid nohup python3 "$HELPER" stub 8000 >"$STATE/log/stub.log" 2>&1 </dev/null &
    echo $! >"$STATE/stub.pid"
    part voice ragon-admin voice start & pids+=($!)
    part images ragon-admin images start & pids+=($!)
    part forge ragon-admin forge on & pids+=($!)
    part search start_search & pids+=($!)
    for pid in "${pids[@]}"; do wait "$pid" || die "a sidecar did not start"; done
    part web ragon web start --port 3100

    # image search installs a package at its first boot, speech fetches its model: both take minutes once
    for url in 8000/ragon/v1/info 8888/healthz 8768/health 8100/health 3200/api/healthz; do
        until_ok 300 curl -fsS -m 5 "http://127.0.0.1:$url" || die "no healthy answer on port ${url%%/*}"
    done
    until_ok 60 curl -sS -m 5 http://127.0.0.1:3100/ || die "no answer from ragon web on port 3100"
    until_ok 900 speech_model || die "the speech server has no model"

    secret=$(python3 -c 'from dreamference.chat.image_search_sidecar import ImageSearchSidecar as I; print(I.secret())')
    [[ ${GITHUB_ACTIONS:-} == true ]] && echo "::add-mask::$secret"
    local search image speech forge
    search=$(proxy_pid 8888) && image=$(proxy_pid 8768) && speech=$(proxy_pid 8100) && forge=$(proxy_pid 3200) ||
        die "a sidecar's port is not published by Docker"
    {
        echo "VIRTUAL_ENV=$venv"
        echo "RAGON_IMAGE_SECRET=$secret"
        echo "RAGON_SIDECAR_PIDS={\"search\":$search,\"image\":$image,\"speech\":$speech,\"forge\":$forge}"
    } >>"$GITHUB_ENV"
    printf '%s\n' "$programs" "$venv/bin" >>"$GITHUB_PATH"
    say "the node is up"
}

stop() {
    # nothing was started when the job failed before it had a candidate
    [[ -n ${RAGON_E2E_RAGON:-} ]] || return 0
    job_env
    local venv=$RUNNER_TEMP/venv
    export PATH=$venv/bin:$HOME/.local/share/dreamference/ragon/bin:$PATH
    part web-stop ragon web stop || true
    part search-stop docker rm -f dreamference-searxng || true # `ragon-admin searxng` has no stop
    part images-stop ragon-admin images stop || true
    part voice-stop ragon-admin voice stop || true
    part forge-stop ragon-admin forge off || true
    [[ ! -f $STATE/stub.pid ]] || kill "$(cat "$STATE/stub.pid")" 2>/dev/null || true
}

admin() {
    job_env
    local entry=$1 kind=accounts base home=/tmp/primary rc=0
    case "$entry" in restart | cli | company) ;; local) kind=local ;; *) die "unknown Admin case $entry" ;; esac
    : "${RAGON_GATE_APP:?candidate packaged app}" "${RAGON_GATE_VERSION:?version under test}" "${PLAYWRIGHT_BROWSERS_PATH:?}"
    base=$STATE/admin-$entry
    rm -rf "$base" && mkdir -p "$base/primary"
    printf '127.0.0.1 localhost gatebox gatebox.local\n::1 localhost\n' >"$base/hosts"
    echo gatebox >"$base/hostname"
    cat /etc/ssl/certs/ca-certificates.crt >"$base/ca-bundle.crt"
    timeout -k 10 400 bwrap --die-with-parent --dev-bind / / --unshare-net --unshare-uts --hostname gatebox \
        --unshare-pid --unshare-ipc --proc /proc --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user \
        --ro-bind /dev/null "$(readlink -f /var/run/docker.sock)" \
        --ro-bind "$base/hosts" "$(readlink -f /etc/hosts)" --ro-bind "$base/hostname" "$(readlink -f /etc/hostname)" \
        --bind "$base/ca-bundle.crt" /etc/ssl/certs/ca-certificates.crt \
        --bind "$base/primary" "$home" \
        bash "$SELF" admin-inside "$entry" "$kind" "$base" "$home" || rc=$?
    # the test's own report is the verdict: any other end, whatever its exit code, is a case that did not run
    python3 -I "$VERDICT" "$entry" "$rc" "$base/report.json"
}

# Inside the namespace: the short home keeps the door socket within Linux's path limit.
# The test's report goes to BASE/report.json.
admin_inside() {
    local entry=$1 kind=$2 base=$3 home=$4 client=$3/client gate ca web up=0 log=$3/case.log rc=0
    local python=$RUNNER_TEMP/venv/bin/python3
    job_env
    mkdir -p "$home/.ragon" "$home/.local/bin" "$client/.pki/nssdb" "$base/bin"
    primary() { env -u CODEX_HOME -u RAGON_NODE HOME="$home" PYTHONPATH="$ROOT" "$python" "$@"; }
    primary "$HELPER" "$kind" "$base/creds" || return 3
    [[ $kind == local || ${GITHUB_ACTIONS:-} != true ]] || echo "::add-mask::$(cat "$base/creds/pass")"
    ln -s "$BIN"/* "$RUNNER_TEMP/venv/bin/ragon-admin" "$home/.local/bin/"

    gate=$home/.local/state/dreamference/model-gate
    primary "$HELPER" stub 18000 >"$base/stub.log" 2>&1 &
    [[ $kind == local ]] || primary -m dreamference.accounts.accounts_service --primary-name gatebox >"$base/accounts.log" 2>&1 &
    env HOME="$home" /usr/bin/python3 -I "$gate/model_gate_service.py" --listen 0.0.0.0:8000 --upstream 127.0.0.1:18000 \
        --state "$gate" >"$base/gate.log" 2>&1 &
    env -i HOME="$home" CODEX_HOME="$home/.ragon" PATH="$home/.local/bin:/usr/bin:/bin" LANG=C.UTF-8 \
        DREAMFERENCE_VLLM_HOST=http://127.0.0.1:8000 "$BIN/ragon" web serve --lan >"$base/web.log" 2>&1 &
    ca=$home/.local/share/dreamference/tls/ca.pem web=https://gatebox.local:3100
    until_ok 60 curl -fsS -m 5 --cacert "$ca" https://gatebox.local:8000/ragon/v1/info &&
        until_ok 60 curl -sS -m 5 --cacert "$ca" "$web/" && [[ -f $home/.ragon/web/server.json ]] && up=1
    if ((!up)); then
        say "the $kind primary did not come up"
        tail -n 15 "$base"/{gate,web}.log
        return 3
    fi

    # trust in this namespace only: its copy of the CA bundle (the launcher) and the client's store (the browser)
    cat "$ca" >>/etc/ssl/certs/ca-certificates.crt
    certutil -N -d "sql:$client/.pki/nssdb" --empty-password
    certutil -A -d "sql:$client/.pki/nssdb" -n gatebox-ca -t C,, -i "$ca"
    # the company case approves in its own browser: the app must not open one
    printf '#!/bin/sh\nexit 0\n' >"$base/bin/xdg-open" && chmod 755 "$base/bin/xdg-open"

    unset RAGON_API_KEY OPENAI_API_KEY RAGON_NODE
    # /tmp keeps the browser's socket path under its limit of 107 characters
    export HOME=$client TMPDIR=/tmp PATH=$base/bin:$PATH NO_AT_BRIDGE=1 DBUS_SESSION_BUS_ADDRESS=disabled:
    export RAGON_GATE_ADMIN_CASE=$entry RAGON_GATE_NODE_ID RAGON_GATE_WEB=$web RAGON_GATE_ADMIN_DIR=$base/creds
    RAGON_GATE_NODE_ID=$(cat "$home/.config/dreamference/node-id")
    if [[ $kind == local ]]; then
        export RAGON_GATE_NODE=http://127.0.0.1:8000 RAGON_GATE_LOCAL_HOME=$home
    else
        export RAGON_GATE_NODE=https://gatebox.local:8000
    fi
    cd "$ROOT/desktop/electron"
    PLAYWRIGHT_JSON_OUTPUT_NAME=$base/report.json xvfb-run -a -e "$base/xvfb.log" -s '-screen 0 1400x900x24' \
        npx playwright test -c e2e/playwright.config.ts --reporter=list,json --output "$base/results" admin-entry >"$log" 2>&1 || rc=$?
    ((rc == 0)) || grep -v '^ *$' "$log" | head -n 40 | cut -c1-240
    return "$rc"
}

command=${1:-}
(($#)) && shift
case "$command" in
    setup | start | stop | admin | admin-inside)
        provisioned "$command" ||
            die "$command refused: no $MARKER of root's, so this machine was not created for the release check" ;;
esac
case "$command" in
    setup) setup "$@" ;;
    check) check "$@" ;;
    start) start ;;
    stop) stop ;;
    admin) admin "${1:?a case}" ;;
    admin-inside) admin_inside "$@" ;;
    *) sed -n '2,32s/^# \{0,1\}//p' "$SELF"; exit 2 ;;
esac
