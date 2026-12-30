#!/usr/bin/env bash
# needs=two-nodes,model platform=spark est_minutes=60 kit=none tools=python3.11,git,curl,jq,systemd-detect-virt
# A placement supplies a disposable CA8 pair and a control executable. That
# executable changes only the fixture's policy, using off/on/restore; the
# credentials, origins and engine metric forwards are inputs to this run.
set -euo pipefail
umask 077
blocked() { printf 'BLOCKED %s\n' "$1"; exit 75; }
for name in RUN_REPO RUN_HEAD RAGON_NATIVE_BOOKING CA8_FIXTURE_CONTROL CA8_BUILD_RECEIPT \
    CA8_USAGE_LEFT CA8_USAGE_RIGHT CA8_USAGE_DISCONNECT LAN_HTTPS OVERLAY_HTTPS PUBLIC_HTTPS NODE_CA CA8_MODEL \
    CA8_KEY_FILE CA8_TOKEN_FILE CA8_PUBLIC_COOKIE_JAR PRIMARY_METRICS SECONDARY_METRICS; do
    [[ -n ${!name:-} ]] || blocked "set $name"
done
[[ ${RUN_PLATFORM:-} == spark ]] || blocked 'book two disposable Sparks and their client'
if [[ ${RAGON_THROWAWAY_GUEST:-} != "$RAGON_NATIVE_BOOKING" ]] || ! systemd-detect-virt --quiet --vm; then
    blocked 'the control must target the disposable fixture named by the booking'
fi
[[ -x $CA8_FIXTURE_CONTROL && -r $CA8_BUILD_RECEIPT ]] ||
    blocked 'stage the fixture control and build receipt'
for tool in jq curl git timeout "${RUN_PYTHON:-python3}"; do command -v "$tool" >/dev/null || blocked "install $tool"; done
head=$RUN_HEAD
[[ $head =~ ^[0-9a-f]{40}$ ]] || blocked 'provide a full candidate commit'
result=FAIL
scratch=
started=0
finish() {
    local rc=$?
    trap - EXIT
    if ((started)); then
        timeout 300 "$CA8_FIXTURE_CONTROL" restore >/dev/null 2>&1 || rc=1
        timeout 300 "$CA8_FIXTURE_CONTROL" cleanup >/dev/null 2>&1 || rc=1
    fi
    if [[ -n $scratch ]]; then rm -rf -- "$scratch" || rc=1; fi
    if ((rc)); then result=FAIL; fi
    printf 'RUN-RESULT issue=4900 result=%s platform=spark head=%s needs=two-nodes,model\n' "$result" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT
trap 'exit 1' HUP TERM INT
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$head" ]]
[[ -z $(git -C "$RUN_REPO" status --porcelain --untracked-files=no --ignore-submodules=all) ]]
pin=$(git -C "$RUN_REPO" rev-parse HEAD:ragon-engine)
jq -e --arg head "$head" --arg pin "$pin" '
    .primary.node == $head and .secondary.node == $head
    and .primary.engine == $pin and .secondary.engine == $pin
    and (.routes | sort) == ["lan","netbird"]
' "$CA8_BUILD_RECEIPT" >/dev/null
: "${LAN_HTTPS:?Supply the primary LAN HTTPS origin}"
: "${OVERLAY_HTTPS:?Supply the same primary NetBird HTTPS origin}"
: "${PUBLIC_HTTPS:?Supply the disposable public web listener HTTPS origin}"
: "${NODE_CA:?Supply the fixture node CA file}"
: "${CA8_MODEL:?Supply the served model}"
: "${CA8_KEY_FILE:?Supply a private file containing only the disposable API key}"
: "${CA8_TOKEN_FILE:?Supply a private file containing only the disposable login token}"
[[ $LAN_HTTPS == https://* && $OVERLAY_HTTPS == https://* && $PUBLIC_HTTPS == https://* ]]
[[ $LAN_HTTPS != "$OVERLAY_HTTPS" && $LAN_HTTPS != "$PUBLIC_HTTPS" && $OVERLAY_HTTPS != "$PUBLIC_HTTPS" ]]
umask 077
scratch=$(mktemp -d)
for credential in "$CA8_KEY_FILE" "$CA8_TOKEN_FILE"; do
    [[ -f $credential && -O $credential && $(stat -c '%a' "$credential") == 600 ]]
done
key=$(<"$CA8_KEY_FILE")
token=$(<"$CA8_TOKEN_FILE")
[[ $key =~ ^sk-ragon-[A-Za-z0-9_-]+$ && $token =~ ^[A-Za-z0-9_.-]+$ && $key != "$token" ]]
printf 'x-api-key: %s\n' "$key" > "$scratch/key-header"
printf 'Authorization: Bearer %s\n' "$key" > "$scratch/key-bearer"
printf 'x-api-key: %s\n' "$token" > "$scratch/token-header"
printf 'Authorization: Bearer %s\n' "$token" > "$scratch/token-bearer"
unset key token


probe() {
    local label=$1 origin=$2 path=$3 auth=$4 expected=$5 actual
    local -a headers request
    if [[ $auth == public ]]; then
        headers=(--cookie "$CA8_PUBLIC_COOKIE_JAR")
    else
        headers=(-H "@$scratch/$auth" --cacert "$NODE_CA")
    fi
    request=(--data-binary "@$scratch/request")
    if [[ $expected == public_session ]]; then request=(); fi
    actual=$(curl -q -sS --noproxy '*' --proto '=https' --max-time 120 \
        -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' \
        "${headers[@]}" "${request[@]}" -o "$scratch/response" \
        -w '%{http_code}' "${origin%/}$path")
    case "$expected" in
        message) [[ $actual == 200 ]] && jq -e '.type == "message" and (.usage.output_tokens | type == "number")' "$scratch/response" >/dev/null ;;
        count) [[ $actual == 200 ]] && jq -e '.input_tokens | type == "number" and . > 0' "$scratch/response" >/dev/null ;;
        airgap) [[ $actual == 403 ]] && jq -e '
            .type == "error" and .error.type == "permission_error"
            and (.error.message | contains("/airgapped on"))
            and (has("model") | not) and (has("usage") | not)
        ' "$scratch/response" >/dev/null ;;
        authentication) [[ $actual == 401 ]] && jq -e '.type == "error" and .error.type == "authentication_error"' "$scratch/response" >/dev/null ;;
        public_session) [[ $actual == 200 ]] && jq -e '.csrf | type == "string" and length > 0' "$scratch/response" >/dev/null ;;
        absent) [[ $actual == 404 || $actual == 405 ]] ;;
    esac || { printf 'FAIL %s %s HTTP %s, expected %s\n' "$label" "$path" "$actual" "$expected" >&2; exit 1; }
    printf 'PASS %s %s HTTP %s (%s)\n' "$label" "$path" "$actual" "$expected"
}

engine_totals() {
    local url primary=${PRIMARY_METRICS:?Supply the primary loopback metrics forward} \
        secondary=${SECONDARY_METRICS:?Supply the secondary loopback metrics forward}
    [[ $primary != "$secondary" ]] || return 1
    for url in "$primary" "$secondary"; do
        [[ $url =~ ^http://127\.0\.0\.1:[0-9]+/metrics$ ]] || return 1
        curl -q -fsS --noproxy '*' --proto '=http' --max-time 10 "$url" |
            awk '
                /^sglang:prompt_tokens_total[{ \t]/ { prompt += $2; have_prompt = 1 }
                /^sglang:generation_tokens_total[{ \t]/ { generated += $2; have_generated = 1 }
                /^sglang:e2e_request_latency_seconds_count[{ \t]/ { requests += $2; have_requests = 1 }
                END {
                    if (!have_prompt || !have_generated || !have_requests) exit 1
                    printf "%.0f %.0f %.0f\n", prompt, generated, requests
                }
            ' || return 1
    done
}

phase_probes() {
local phase=$1
jq -cn --arg model "$CA8_MODEL" --arg phase "$phase" \
    '{model:$model,max_tokens:24,messages:[{role:"user",content:("CA8 "+$phase+". Reply with OK.")}]}' > "$scratch/request"
case "$phase" in
    off)
        printf 'x-api-key: invalid-fixture-credential\n' > "$scratch/bad"
        probe 'invalid credential' "$LAN_HTTPS" /v1/messages bad authentication
        for auth in key-header key-bearer token-header token-bearer; do
            probe "LAN $auth" "$LAN_HTTPS" /v1/messages "$auth" message
        done
        probe 'overlay control' "$OVERLAY_HTTPS" /v1/messages key-header message
        probe 'overlay control' "$OVERLAY_HTTPS" /v1/messages/count_tokens key-header count
        : "${CA8_PUBLIC_COOKIE_JAR:?Supply the disposable signed-in public web session cookie jar}"
        [[ -f $CA8_PUBLIC_COOKIE_JAR && -O $CA8_PUBLIC_COOKIE_JAR && $(stat -c '%a' "$CA8_PUBLIC_COOKIE_JAR") == 600 ]]
        probe 'public listener session control' "$PUBLIC_HTTPS" /auth/csrf public public_session
        probe 'public listener' "$PUBLIC_HTTPS" /v1/messages public absent
        probe 'public listener' "$PUBLIC_HTTPS" /v1/messages/count_tokens public absent
        ;;
    on)
        before=$(engine_totals)
        probe 'overlay air gap' "$OVERLAY_HTTPS" /v1/messages key-header airgap
        probe 'overlay air gap' "$OVERLAY_HTTPS" /v1/messages/count_tokens key-header airgap
        after=$(engine_totals)
        [[ $before == "$after" ]] || { echo 'FAIL engine counters changed during overlay refusal' >&2; exit 1; }
        printf 'PASS both engines unchanged (prompt, generated, requests)\n%s\n' "$after"
        probe 'LAN air gap' "$LAN_HTTPS" /v1/messages key-header message
        probe 'LAN air gap' "$LAN_HTTPS" /v1/messages/count_tokens key-header count
        ;;
    restored)
        probe 'overlay restored' "$OVERLAY_HTTPS" /v1/messages key-header message
        probe 'overlay restored' "$OVERLAY_HTTPS" /v1/messages/count_tokens key-header count
        ;;
esac
}

started=1
timeout 300 "$CA8_FIXTURE_CONTROL" off >/dev/null 2>&1
phase_probes off
timeout 300 "$CA8_FIXTURE_CONTROL" on >/dev/null 2>&1
phase_probes on
timeout 300 "$CA8_FIXTURE_CONTROL" restore >/dev/null 2>&1
phase_probes restored

# Traffic is sent here; the fixture control only reads counters and routes,
# applies fixture policy, restarts the fixture gate and revokes its temporary key.
timeout 2400 "${RUN_PYTHON:-python3}" "$(dirname "${BASH_SOURCE[0]}")/ca8_usage.py" \
    "$head" "$pin" > "$scratch/usage.json" 2>/dev/null || {
    echo 'FAIL CA8 native traffic or fixture observation'
    exit 1
}
jq -e --arg head "$head" --arg pin "$pin" -f "$(dirname "${BASH_SOURCE[0]}")/4900.jq" "$scratch/usage.json" >/dev/null
jq -c '{engine,keys,engines,disconnect:.disconnect.counts,revocation:.revocation.after}' "$scratch/usage.json"
printf '%s\n' 'PASS route refusal, restored overlay, placement, usage, disconnect, revocation and restart'
result=PASS
