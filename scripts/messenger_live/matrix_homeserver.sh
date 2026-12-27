#!/usr/bin/env bash
# Run only on a disposable Linux VM with Docker and a working systemd user manager.
set -euo pipefail

fail() { echo "Matrix lifecycle: $*" >&2; exit 1; }
# systemd refuses a unit that was started too often in a short time, and this script restarts
# Docker twice within seconds: the count is cleared first (#2567).
restart_docker() {
    sudo -n systemctl reset-failed docker.service docker.socket || true
    if ! sudo -n systemctl restart docker.service; then
        sudo -n systemctl status --no-pager docker.service docker.socket >&2 || true
        sudo -n journalctl --no-pager -n 50 -u docker.service >&2 || true
        fail "docker.service did not start again"
    fi
}

[[ ${RAGON_MATRIX_DISPOSABLE:-} == 1 ]] || fail "requires a disposable runner"
unset DOCKER_CONTEXT
export DOCKER_HOST=unix:///var/run/docker.sock

container=dreamference-matrix
volume=dreamference-matrix-data
network=dreamference-matrix
proxy_socket=ragon-matrix-proxy.socket
proxy_service=ragon-matrix-proxy.service
node_id="$HOME/.config/dreamference/node-id"
unit_dir="$HOME/.config/systemd/user"

docker info >/dev/null
systemctl --user show-environment >/dev/null
[[ ! -e "$node_id" && ! -e "$unit_dir/$proxy_socket" && ! -e "$unit_dir/$proxy_service" ]] ||
    fail "Matrix or node configuration already exists"
if docker container inspect "$container" >/dev/null 2>&1 ||
   docker volume inspect "$volume" >/dev/null 2>&1 ||
   docker network inspect "$network" >/dev/null 2>&1; then
    fail "Matrix Docker resources already exist"
fi

fixture=$(mktemp -d)
cleanup() {
    systemctl --user disable --now "$proxy_socket" >/dev/null 2>&1 || true
    systemctl --user stop "$proxy_service" >/dev/null 2>&1 || true
    docker container rm -f "$container" >/dev/null 2>&1 || true
    docker volume rm "$volume" >/dev/null 2>&1 || true
    docker network rm "$network" >/dev/null 2>&1 || true
    rm -f -- "$node_id" "$unit_dir/$proxy_socket" "$unit_dir/$proxy_service"
    rm -rf -- "$fixture"
    systemctl --user daemon-reload || true
}
trap cleanup EXIT

# Stub only the tailnet identity and HTTPS offer. Docker, the loopback socket proxy and Matrix
# registration and login all run for real. No tailnet account or overlay is needed.
mkdir -p "$fixture/bin" "$(dirname "$node_id")"
python -c 'import uuid; print(uuid.uuid4())' > "$node_id"
cat > "$fixture/bin/tailscale" <<'STUB'
#!/usr/bin/env bash
case "$*" in
    "status --json")
        echo '{"BackendState":"Running","Self":{"DNSName":"matrix-ci.invalid."}}'
        ;;
    "serve --bg --https=443 "*|"serve --https=443 off") exit 0 ;;
    *) exit 2 ;;
esac
STUB
chmod +x "$fixture/bin/tailscale"
export PATH="$fixture/bin:$PATH"
export CODEX_HOME="$fixture/ragon"

url=$(python -c 'from dreamference.chat.matrix_homeserver import PROXY_URL; print(PROXY_URL)')
versions="$url/_matrix/client/versions"
wait_for_matrix() {
    curl --noproxy '*' --fail --silent --show-error --max-time 2 \
        --retry 30 --retry-all-errors --retry-delay 1 --retry-max-time 40 \
        --output /dev/null "$versions"
}
expect_status() {
    local status
    status=$(ragon-admin matrix status)
    [[ $status == *"$1"* ]] || fail "expected status: $1"
}
login() {
    local user_id
    # Keep both the password and returned access token out of argv and the log.
    user_id=$(
        jq -n --rawfile password "$fixture/password" '{
            type: "m.login.password",
            identifier: {type: "m.id.user", user: "fixture"},
            password: ($password | rtrimstr("\n"))
        }' |
            curl --noproxy '*' --fail --silent --show-error --max-time 10 \
                -H 'Content-Type: application/json' --data-binary @- "$url/_matrix/client/v3/login" |
            jq -er 'select(.access_token | type == "string" and length > 0) | .user_id'
    ) || fail "password login failed"
    [[ $user_id == '@fixture:matrix-ci.invalid' ]] || fail "login returned the wrong user"
}

ragon-admin matrix start --network tailscale
expect_status "Container:   running"
[[ $(systemctl --user is-enabled "$proxy_socket" || true) == enabled ]] ||
    fail "loopback socket is not enabled for the next boot"
[[ $(docker container inspect -f '{{.Config.Image}}' "$container") == *@sha256:* ]] ||
    fail "homeserver image is not pinned"
[[ $(docker network inspect -f '{{.Internal}}' "$network") == true ]] ||
    fail "homeserver network is not internal"
wait_for_matrix
if ! ragon-admin matrix add-user fixture > "$fixture/add-user" 2>&1; then
    fail "matrix add-user failed"
fi
sed -nE 's/^    (([[:alnum:]]{5}-){3}[[:alnum:]]{5})$/\1/p' "$fixture/add-user" > "$fixture/password"
[[ $(wc -l < "$fixture/password") == 1 ]] || fail "matrix add-user did not return a password"
rm -- "$fixture/add-user"
login
echo "Matrix lifecycle: private start and password login passed"

# Restart the daemon without docker start or docker restart. Only Docker's restart policy can
# bring the existing container back. A changed StartedAt rules out live-restore.
container_id=$(docker container inspect -f '{{.Id}}' "$container")
started_at=$(docker container inspect -f '{{.State.StartedAt}}' "$container")
restart_docker
policy=$(docker container inspect -f '{{.HostConfig.RestartPolicy.Name}}' "$container")
[[ $policy == unless-stopped ]] || fail "expected Docker restart policy unless-stopped (got $policy)"
wait_for_matrix
[[ $(docker container inspect -f '{{.Id}}' "$container") == "$container_id" ]] ||
    fail "Docker did not restart the same container"
[[ $(docker container inspect -f '{{.State.StartedAt}}' "$container") != "$started_at" ]] ||
    fail "homeserver did not restart with Docker"
expect_status "Container:   running"
login
echo "Matrix lifecycle: Docker restart and persisted password login passed"

ragon-admin matrix stop
expect_status "Container:   stopped"
if systemctl --user is-active --quiet "$proxy_socket"; then
    fail "loopback socket stayed active after stop"
fi
[[ $(systemctl --user is-enabled "$proxy_socket" || true) == disabled ]] ||
    fail "loopback socket stayed enabled after stop"
restart_docker
[[ $(docker container inspect -f '{{.State.Running}}' "$container") == false ]] ||
    fail "stopped homeserver came back with Docker"
echo "Matrix lifecycle: explicit stop survived Docker restart"

ragon-admin matrix start --network tailscale
expect_status "Container:   running"
[[ $(docker container inspect -f '{{.Id}}' "$container") == "$container_id" ]] ||
    fail "start did not reuse the stopped container"
login
echo "Matrix lifecycle: explicit start reused the stopped container and its account"

ragon-admin matrix remove --yes
expect_status "Matrix: not set up"
docker info >/dev/null
if docker container inspect "$container" >/dev/null 2>&1 ||
   docker volume inspect "$volume" >/dev/null 2>&1 ||
   docker network inspect "$network" >/dev/null 2>&1; then
    fail "matrix remove left Docker resources behind"
fi
[[ ! -e "$CODEX_HOME/chat/matrix.json" && ! -e "$CODEX_HOME/chat/matrix-admin.json" &&
   ! -e "$unit_dir/$proxy_socket" && ! -e "$unit_dir/$proxy_service" ]] ||
    fail "matrix remove left configuration behind"
echo "Matrix lifecycle: removal passed"
