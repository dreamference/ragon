#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark scope=shared kit=none tools=cargo,bwrap
# covers: a discovered node with a private IPv4 and a global IPv6 address works as the sync hub, only its private addresses are dialled, and a node with public addresses alone, or a name that resolves to any public one, is refused.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5499 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/sync/src/client.rs" "$fixture/src/codex-rs/ragon/sync/src/client.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
client=(
    discovered_hub_uses_private_ipv4_when_global_ipv6_is_also_advertised
    discovered_hub_uses_private_ipv4_when_global_ipv6_is_advertised_first
    discovered_hub_with_only_public_addresses_is_refused
    public_literal_hub_is_refused_even_with_a_private_advertised_address
    discovered_hub_keeps_other_own_network_address_ranges
    empty_advertised_addresses_fall_back_to_resolving_the_host
)
dns=(
    dns_hub_resolving_only_to_public_addresses_is_refused
    dns_hub_resolving_to_both_private_and_public_addresses_is_refused
)
launcher=sync::tests::sync_accepts_a_discovered_dual_stack_hub
cargo test --release -p ragon-sync --lib -- --exact "${client[@]/#/client::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/client.log"
# The DNS guards get their names from a private hosts file, in a network namespace with no live DNS.
printf '%s\n' '127.0.0.1 localhost' '192.0.2.10 public-hub.test' '192.0.2.10 mixed-hub.test' \
    '192.168.50.10 mixed-hub.test' > "$fixture/hosts"
bwrap --unshare-net --dev-bind / / --ro-bind "$fixture/hosts" /etc/hosts \
    cargo test --offline --release -p ragon-sync --lib -- --ignored --exact "${dns[@]/#/client::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/dns.log"
cargo test --release -p ragon-launcher --lib -- --exact "$launcher" 2>&1 |
    tee "$RUN_EVIDENCE/launcher.log"
for name in "${client[@]}"; do
    grep -Fxq "test client::tests::$name ... ok" "$RUN_EVIDENCE/client.log"
done
for name in "${dns[@]}"; do
    grep -Fxq "test client::tests::$name ... ok" "$RUN_EVIDENCE/dns.log"
done
grep -Fxq "test $launcher ... ok" "$RUN_EVIDENCE/launcher.log"
finish_run
