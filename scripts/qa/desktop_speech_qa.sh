#!/usr/bin/env bash
# Run from a checkout with the package installed in the supplied Python. Requires Docker and Node 24.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
config="$("$1" - <<'PY'
from ipaddress import ip_address

from dreamference.chat.speech_sidecar import STT_IMAGE, STT_MODEL, SpeechSidecar
from dreamference.config.container_log_options import ContainerLogOptions

command = SpeechSidecar.run_command()
host, _, port = command[command.index("-p") + 1].split(":")
if not ip_address(host).is_loopback:
    raise SystemExit("Speech sidecar port must bind to loopback")
print(STT_IMAGE, STT_MODEL, host, port, *ContainerLogOptions.args("qa-desktop-speech"), sep="\n")
PY
)"
mapfile -t config_lines <<< "$config"
image="${config_lines[0]}"
model="${config_lines[1]}"
host="${config_lines[2]}"
port="${config_lines[3]}"

scratch="$(mktemp -d)"
# Use the local daemon and an empty CLI config. The test only removes its own container.
docker_local=(env -u DOCKER_HOST -u DOCKER_CONTEXT docker --config "$scratch")
cleanup() {
    if [[ -s "$scratch/cid" ]]; then
        timeout 30 "${docker_local[@]}" rm -f -v "$(cat "$scratch/cid")" >/dev/null || true
    fi
    rm -rf "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

timeout 300 "${docker_local[@]}" run -d --rm --cidfile "$scratch/cid" "${config_lines[@]:4}" \
    --cpus=1 --cpu-shares=2 --memory=2g --memory-swap=2g -p "$host::$port" "$image" >/dev/null
binding="$(timeout 10 "${docker_local[@]}" port "$(cat "$scratch/cid")" "$port/tcp")"
[[ "${binding%:*}" == "$host" && "${binding##*:}" =~ ^[0-9]+$ ]]
origin="http://$binding"
curl_local=(curl --disable --noproxy '*' --fail --silent --show-error)
if ! "${curl_local[@]}" --retry-all-errors --retry 45 --retry-delay 1 --max-time 3 \
    --retry-max-time 60 "$origin/health" >/dev/null 2>"$scratch/health-error"; then
    echo "Speech sidecar did not become ready" >&2
    cat "$scratch/health-error" >&2
    exit 1
fi

# Install the sidecar's configured model before calling the Electron transport.
"${curl_local[@]}" --max-time 300 -X POST "$origin/v1/models/$model" >/dev/null
node scripts/qa/desktop_speech_qa.mjs "$origin"
