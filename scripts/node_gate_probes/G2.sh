#!/usr/bin/env bash
# Run on a separate LAN client via node_gate_evidence.sh record DIR G2.
set -euo pipefail

node="${NODE_GATE_G2_HOST:?Set NODE_GATE_G2_HOST to the mDNS hostname of the node}"
records=$("${AVAHI_BROWSE:-avahi-browse}" -rtplk _ragon-node._tcp)
if ! awk -F ';' -v node="${node%.}" '
    $1 == "=" && $5 == "_ragon-node._tcp" {
      host = $7
      sub(/\.$/, "", host)
      if (tolower(host) == tolower(node) &&
          $10 ~ /(^|[[:space:]])"platform=strix-halo-linux"([[:space:]]|$)/) found = 1
    }
    END { exit !found }
' <<< "$records"; then
    echo "The client did not resolve the node with platform=strix-halo-linux" >&2
    exit 1
fi
printf '%s\n' mdns_discovered=1 txt_platform=strix-halo-linux
