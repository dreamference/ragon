#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac kit=none tools=apple-m2
set -euo pipefail

# The planner treats a missing declared capability as a placement wait.
chip=
if [[ $(/usr/bin/uname -s) == Darwin ]]; then
    chip=$(/usr/sbin/sysctl -n machdep.cpu.brand_string 2>/dev/null || true)
fi
if [[ ! $chip =~ ^Apple\ M2($|[[:space:]]) ]]; then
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
clean=(/usr/bin/env -i HOME="$scratch/home" TMPDIR="$scratch" LC_ALL=C PATH=/usr/bin:/bin:/usr/sbin:/sbin)

# Dry-run probes the real hardware and exits at the plan, before any installation.
installer="$RUN_EVIDENCE/installer.log"
if ! "${clean[@]}" /bin/bash "${RUN_REPO:?}/install.sh" --role node --dry-run > "$installer" 2>&1; then
    tail -n 25 "$installer" >&2
    exit 1
fi
grep -Fq "$chip. Untested chip:" "$installer"
grep -Fq "Older-Mac mode:" "$installer"
grep -Fq "ask you to confirm the untested chip" "$installer"

fit="$RUN_EVIDENCE/fit.log"
"${clean[@]}" /bin/sh "$RUN_REPO/scripts/fit/fit.sh" > "$fit"
grep -Eq 'Tier: (entry|full) node' "$fit"
grep -Fq 'Untested chip:' "$fit"
grep -Fq 'The installer asks you to confirm it.' "$fit"
[[ -z $(find "$scratch/home" ! -path "$scratch/home" -print) ]]
