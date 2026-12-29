#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac kit=none tools=apple-m2
set -euo pipefail

# The planner treats a missing declared capability as a placement wait.
chip=
mem_bytes=0
if [[ $(/usr/bin/uname -s) == Darwin ]]; then
    chip=$(/usr/sbin/sysctl -n machdep.cpu.brand_string 2>/dev/null || true)
    mem_bytes=$(/usr/sbin/sysctl -n hw.memsize 2>/dev/null || printf '0')
fi
if [[ ! $chip =~ ^Apple\ M2($|[[:space:]]) ]] || (( mem_bytes < 48 * 1024 * 1024 * 1024 )); then
    printf '%s\n' 'TOOLS-MISSING apple-m2'
    exit 75
fi

scratch=
finish() {
    local rc=$? result=FAIL
    trap - EXIT
    if [[ -n $scratch ]]; then
        rm -rf -- "$scratch" || rc=1
    fi
    if [[ $rc == 0 ]]; then
        result=PASS
    else
        rc=1
    fi
    printf 'RUN-RESULT issue=749 result=%s platform=mac head=%s needs=none\n' "$result" "${RUN_HEAD:-}"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' HUP INT TERM
[[ ${RUN_ISSUE:-} == 749 && ${RUN_PLATFORM:-} == mac && ${RUN_HEAD:-} =~ ^[0-9a-f]{40}$ ]]
mkdir -p "${RUN_EVIDENCE:?}"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-749.XXXXXX")
mkdir "$scratch/home"
base_path=/usr/bin:/bin:/usr/sbin:/sbin
clean=(/usr/bin/env -i HOME="$scratch/home" TMPDIR="$scratch" LC_ALL=C PATH="$base_path")

macos_version=$(/usr/bin/sw_vers -productVersion)
macos_major=${macos_version%%.*}
macos_rest=${macos_version#*.}
if [[ $macos_rest == "$macos_version" ]]; then
    macos_minor=0
else
    macos_minor=${macos_rest%%.*}
fi
[[ $macos_major =~ ^[0-9]+$ && $macos_minor =~ ^[0-9]+$ ]]

run_path=$base_path
if (( macos_major < 27 || (macos_major == 27 && macos_minor < 2) )); then
    # While the M2 host runs macOS below 27.2 (native 27.2 M2 upgrade tracked in #5261),
    # verify live M2 hardware admission and the intended OS floor refusal unshimmed first.
    host_installer="$RUN_EVIDENCE/installer-host-os.log"
    if "${clean[@]}" /bin/bash "${RUN_REPO:?}/install.sh" --role node --dry-run > "$host_installer" 2>&1; then
        tail -n 25 "$host_installer" >&2
        exit 1
    fi
    grep -Fq "$chip. Untested chip:" "$host_installer"
    grep -Fq "Older-Mac mode:" "$host_installer"
    grep -Fq "macOS $macos_version: the engine needs macOS 27.2 or later" "$host_installer"
    [[ $(grep -Fc "  ❌ " "$host_installer" || true) == 1 ]]

    host_fit="$RUN_EVIDENCE/fit-host-os.log"
    host_fit_json="$RUN_EVIDENCE/fit-host-os.json"
    "${clean[@]}" /bin/sh "$RUN_REPO/scripts/fit/fit.sh" > "$host_fit"
    "${clean[@]}" /bin/sh "$RUN_REPO/scripts/fit/fit.sh" --json > "$host_fit_json"
    grep -Fq '"reason_key": "fc.client_os"' "$host_fit_json"
    grep -Eq 'The Mac engine needs macOS 27\.2 or later; this Mac has macOS .*\. After an update it runs Ragon as a(n entry| full) node\.' "$host_fit"
    [[ -z $(find "$scratch/home" ! -path "$scratch/home" -print) ]]

    mkdir "$scratch/bin"
    cat > "$scratch/bin/sw_vers" <<'EOF'
#!/bin/sh
if [ "${1:-}" = "-productVersion" ]; then
    printf '27.2\n'
    exit 0
fi
exec /usr/bin/sw_vers "$@"
EOF
    chmod +x "$scratch/bin/sw_vers"
    run_path="$scratch/bin:$base_path"
    plan_env=(/usr/bin/env -i HOME="$scratch/home" TMPDIR="$scratch" LC_ALL=C PATH="$run_path" RAGON_MAC_PATH="$run_path")
else
    plan_env=("${clean[@]}")
fi

# Dry-run probes the real hardware and exits at the plan, before any installation.
installer="$RUN_EVIDENCE/installer.log"
if ! "${plan_env[@]}" /bin/bash "${RUN_REPO:?}/install.sh" --role node --dry-run > "$installer" 2>&1; then
    tail -n 25 "$installer" >&2
    exit 1
fi
grep -Fq "$chip. Untested chip:" "$installer"
grep -Fq "Older-Mac mode:" "$installer"
grep -Fq "ask you to confirm the untested chip" "$installer"

fit="$RUN_EVIDENCE/fit.log"
"${plan_env[@]}" /bin/sh "$RUN_REPO/scripts/fit/fit.sh" > "$fit"
grep -Eq 'Tier: (entry|full) node' "$fit"
grep -Fq 'Untested chip:' "$fit"
grep -Fq 'The installer asks you to confirm it.' "$fit"
[[ -z $(find "$scratch/home" ! -path "$scratch/home" -print) ]]
