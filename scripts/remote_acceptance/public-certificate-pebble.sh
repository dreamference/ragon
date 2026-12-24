#!/usr/bin/env bash
# Run from a checkout with the development dependencies installed:
#   bash scripts/remote_acceptance/public-certificate-pebble.sh [path/to/python]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
python=${1:-.venv/bin/python}
fixture=$(mktemp -d)
name="ragon-pebble-${fixture##*.}"
dns="$name-dns"
ca="$name-ca"

local_docker() {
    env -u DOCKER_HOST -u DOCKER_CONTEXT docker --context default "$@"
}

cleanup() {
    local_docker rm -f "$ca" "$dns" >/dev/null 2>&1 || true
    local_docker network rm "$name" >/dev/null 2>&1 || true
    rm -rf -- "$fixture"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Docker requires a numeric bind address. Refuse a non-loopback hosts entry.
loopback=$(getent ahostsv4 localhost | awk 'NR == 1 {print $1}')
[[ "$loopback" == 127.* ]]
local_docker network create "$name" >/dev/null
# Pebble shares the DNS container's network namespace. The only host endpoints
# are ephemeral loopback ports for the ACME client and the DNS fixture.
local_docker run -d --name "$dns" --network "$name" --memory 128m     -p "$loopback::8053/udp" -p "$loopback::8055"     -p "$loopback::14000" -p "$loopback::15000"     ghcr.io/letsencrypt/pebble-challtestsrv@sha256:0152c8cb506e2ecba2900ed47d23932e27e3e6575a7d2c8ef93c7719ee3dea4c     -http01 '' -https01 '' -tlsalpn01 '' >/dev/null
local_docker run -d --name "$ca" --network "container:$dns" --memory 128m     -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 -e PEBBLE_AUTHZREUSE=0     ghcr.io/letsencrypt/pebble@sha256:0c81f05db371f436c97fb894bd6d2ab8fc9c8e2ce40f8bef8a8e15941bcd75ef     -config /test/config/pebble-config.json -strict -dnsserver localhost:8053 >/dev/null
local_docker cp "$ca:/test/certs/pebble.minica.pem" "$fixture/api-ca.pem"

port() {
    local endpoint
    endpoint=$(local_docker port "$dns" "$1")
    printf '%s\n' "${endpoint##*:}"
}

export RAGON_PEBBLE_FIXTURE="$fixture"
export RAGON_PEBBLE_ACME_PORT RAGON_PEBBLE_DNS_RESOLVER RAGON_PEBBLE_DNS_API_PORT
RAGON_PEBBLE_ACME_PORT=$(port 14000/tcp)
RAGON_PEBBLE_DNS_RESOLVER="$loopback:$(port 8053/udp)"
RAGON_PEBBLE_DNS_API_PORT=$(port 8055/tcp)
management_port=$(port 15000/tcp)
curl --fail --silent --show-error --noproxy '*' --cacert "$fixture/api-ca.pem"     --retry 8 --retry-connrefused --retry-max-time 20 --max-time 5     "https://localhost:$management_port/roots/0" -o "$fixture/issued-ca.pem"

# Use the release's pinned and checksum-verified lego with a disposable HOME.
HOME="$fixture" "$python" -c '
from pathlib import Path
from dreamference.remote import RemotePublicCertificate

lego = RemotePublicCertificate.lego()
if lego is None:
    raise SystemExit("Could not provision pinned lego")
lego.rename(Path.home() / "lego")
'
"$python" -m pytest -q \
    tests/test_remote_public_certificate.py::test_pebble_certificate_issue_and_renew_serve_the_verified_chain
