#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=bwrap,cargo,getent,git,jq,tar
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6589 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux

pin=$(git -C "$RUN_REPO" rev-parse HEAD:codex)
git -c core.autocrlf=false -C "$RUN_REPO/codex" archive "$pin" codex-rs | tar -xf - -C "$fixture"
cd "$fixture"
git apply "$RUN_REPO/codex-tests/patches/0071-tests-network-proxy-dns-fixtures.patch"
cd codex-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cargo test --release -p codex-network-proxy --lib --no-run --message-format=json > "$fixture/build.json"
binary=$(jq -er 'select(.reason == "compiler-artifact" and .profile.test and .executable != null) | .executable' "$fixture/build.json")

mkdir -p "$fixture/home"
getent ahostsv4 localhost | awk 'NR == 1 {print $1, "localhost api.github.com"}' > "$fixture/hosts"
test -s "$fixture/hosts"
tests=(
    http_proxy::tests::http_connect_accept_blocks_hooked_host_in_full_mode_without_mitm_state
    mitm::tests::mitm_policy_allows_matching_hooked_write_in_full_mode
    mitm::tests::mitm_policy_blocks_matching_hooked_write_in_limited_mode
    mitm::tests::mitm_policy_blocks_hook_miss_for_hooked_host_and_records_telemetry_in_full_mode
    socks5::tests::handle_socks5_tcp_uses_mitm_for_hooked_host_in_full_mode
    socks5::tests::handle_socks5_tcp_blocks_hooked_non_https_host_in_full_mode
)
sandbox=(bwrap --unshare-net --ro-bind / / --dev /dev --proc /proc
    --bind "$fixture" "$fixture" --ro-bind "$fixture/hosts" /etc/hosts
    env HOME="$fixture/home")
"${sandbox[@]}" "$binary" --list --exact "${tests[@]}" > "$fixture/tests"
test "$(grep -c ': test$' "$fixture/tests")" -eq "${#tests[@]}"
"${sandbox[@]}" "$binary" --exact "${tests[@]}"
finish_run
