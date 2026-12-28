#!/usr/bin/env bash
# The AMD Strix Halo Linux node acceptance and platform quality gate:
# G1-G20 of specs/DREAMFERENCE_WINDOWS_NODE.md §9 adapted to the Linux node stack, plus
# specs/DREAMFERENCE_PLATFORM_QUALITY.md §2 (C1-C5) and §3 (within-platform strict checks).
#
# Run on an x86-64 Ubuntu Strix Halo node after install and setup, or anywhere with --dry-run.
# Long-running or multi-machine checks (§3 strict checks, Gate 4 memory pressure, Night Shift,
# client Ask/Work, C1 SWE-bench slice 1, C2 perplexity, C3 decode/acceptance, C4 120K needle,
# C5 tool-call schema parse rate & structured-output server tests) read `<evidence dir>/G<n>.env`
# KEY=VALUE files; live checks probe sysfs, KFD, kernel floor, carve-out & stuck GPU memory,
# container health, sparse drafter head, Avahi TXT, API smoke, and the egress audit hook.
# An evidence file counts only with run provenance (probe_cmd, probe_exit=0, probe_at, probe_digest):
# record it with `scripts/node_gate_evidence.sh record DIR G<n> -- COMMAND...`; a hand-typed one fails.
#
# Stages:
#   --stage full    (default): all 20 checks G1-G20 are required; any skip or miss exits 1.
#   --stage short   : every row but G19 and G20, which move to 0.9.13 (#5250).
#   --stage release12: what 0.9.12 is gated on: G1, G2, G3, ANSWER (the model answers a question) and
#                     G16. Every other row is listed as moved to 0.9.13 (#5250), not run.
#   --stage preview : stand-in staging; engine/quality checks (G4-G6, G8, G15, G19, G20) skip
#                     with a recorded reason while node plumbing checks run.
#
# Exit status: 0 when every required check passes (or is planned in --dry-run);
#              1 when any required check fails;
#              2 on usage errors or non-Linux hosts without --dry-run.
#
# Portable shell: no bash-4 associative arrays, python, or jq.
set -u
# shellcheck source=node_gate_evidence.sh
. "$(cd "$(dirname "$0")" && pwd)/node_gate_evidence.sh"

# --- Named threshold constants (specs/DREAMFERENCE_PLATFORM_QUALITY.md & gpu_platform.py) ---
STRIX_PCI_VENDOR=0x1002
STRIX_PCI_DEVICE=0x1586
STRIX_KFD_GFX_TARGET=110501
KFD_SVM_CAPABILITY=134217728                  # 0x08000000: CONFIG_HSA_AMD_SVM
KERNEL_FLOOR_MAINLINE=6.18.4                  # AMD KFD fixes for gfx1151
KERNEL_FLOOR_UBUNTU_HWE=6.17.0-19             # Ubuntu 24.04 HWE floor (7.0+ also passes)
KERNEL_FLOOR_UBUNTU_OEM=6.14.0-1018           # Ubuntu OEM floor
STRIX_MIN_VRAM_GB=60                          # least that starts one session; 64 GiB reserved is 68.7 GB
STRIX_FULL_MIN_RAM_GB=24
STRIX_ENTRY_MIN_RAM_GB=16
STRIX_STUCK_GPU_BYTES=8589934592              # 8 GiB: stuck VRAM/GTT limit with no ragon-serve
G1_HEALTH_LIMIT_S=180                         # Container + /health + /v1/models readiness bound
G4_DECODE_TOK_S_PASS=50                       # PLATFORM_QUALITY §2.4: >= 50 tok/s passes
G4_DECODE_TOK_S_STOP=40                       # PLATFORM_QUALITY §2.4: < 40 STOP; 40-50 DECISION
G5_PREFILL_PROMPT_TOKENS_MIN=32000            # 32K prefill prompt tokens
S3_CTEST_MIN_TESTS=25                         # PLATFORM_QUALITY §3: HIP kernel ctest count floor
C1_REFERENCE_RUNS_MIN=5                       # PLATFORM_QUALITY §2.1: GB10 band N >= 5 runs
C1_PLATFORM_RUNS_REQ=3                        # PLATFORM_QUALITY §2.1: 3 platform slice-1 runs
C1_SLICE_TASKS=39                             # docs/dev/swe-bench/verified357-1.txt task count
C1_MIN_GRADED_TASKS=37                        # Minimum graded tasks per run before top-up
C1_MCNEMAR_ALPHA=0.05                         # Exact one-sided paired McNemar alpha
C2_PPL_RATIO_MIN=0.99                         # PLATFORM_QUALITY §2.2 C2: [0.99, 1.01]
C2_PPL_RATIO_MAX=1.01
C3_ACCEPTANCE_REF_FRACTION_MIN=0.75           # PLATFORM_QUALITY §2.2 C3: >= 75% of GB10 mean tau
C4_NEEDLE_TOKENS=120000                       # PLATFORM_QUALITY §2.2 C4: 120K needle retrieval
C4_MIN_DEPTHS=3                               # Minimum reference needle depths checked
C5_PARSE_RATE_FLOOR=0.99                      # Tool-call schema parse rate sanity floor
C5_TWO_PROP_ALPHA=0.05                        # PLATFORM_QUALITY §2.1 C5: two-proportion alpha
G15_OS_FLOOR_GB=8                             # Gate 4 host RAM guard floor
G15_POOL_RELEASE_TOLERANCE_BYTES=1073741824   # 1 GiB VRAM/GTT release tolerance after watchdog
G16_RESTART_LIMIT_S=180                       # Engine container restart recovery limit

ENGINE_CHECKS="G4 G5 G6 G8 G15 G19 G20"
ALL_CHECKS="G1 G2 G3 G4 G5 G6 G7 G8 G9 G10 G11 G12 G13 G14 G15 G16 G17 G18 G19 G20"

# External commands and root prefixes are overridable so unit tests never touch host state.
RAGON="${RAGON:-ragon}"
RAGON_ADMIN="${RAGON_ADMIN:-ragon-admin}"
CURL="${CURL:-curl}"
DOCKER="${DOCKER:-docker}"
UNAME="${UNAME:-uname}"
ID_CMD="${ID_CMD:-id}"
AVAHI_BROWSE="${AVAHI_BROWSE:-avahi-browse}"
ENGINE_PID_CMD="${ENGINE_PID_CMD:-pgrep -x ragon-serve}"
ENGINE_CONTAINER="${ENGINE_CONTAINER:-dreamference-vllm-8000}"
AMD_LINUX_FS="${AMD_LINUX_FS:-}"
AMD_LINUX_FS="${AMD_LINUX_FS%/}"

stage="full"
dry_run=0
engine_url="http://127.0.0.1:8000"
evidence_dir=""
candidate=""
report=""
auth_token_file=""

usage() {
  cat >&2 <<'EOF'
usage: amd_linux_node_gate.sh [--stage full|short|release12|preview] [--dry-run] [--engine-url URL]
                              [--evidence DIR] [--candidate SHA] [--auth-token-file FILE]
                              [--report FILE]
EOF
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --stage) stage="${2:-}"; shift 2 || usage ;;
    --dry-run) dry_run=1; shift ;;
    --engine-url) engine_url="${2:-}"; shift 2 || usage ;;
    --evidence) evidence_dir="${2:-}"; shift 2 || usage ;;
    --candidate) candidate="${2:-}"; shift 2 || usage ;;
    --auth-token-file) auth_token_file="${2:-}"; shift 2 || usage ;;
    --report) report="${2:-}"; shift 2 || usage ;;
    -h|--help) usage ;;
    *) echo "amd_linux_node_gate: unknown argument: $1" >&2; usage ;;
  esac
done

case "$stage" in
  full|short|release12|preview) ;;
  *) echo "amd_linux_node_gate: --stage must be full, short, release12 or preview" >&2; exit 2 ;;
esac

os="$("$UNAME" -s 2>/dev/null || echo unknown)"
if [ "$dry_run" -eq 0 ] && [ "$os" != "Linux" ]; then
  echo "amd_linux_node_gate: the gate runs on an AMD Strix Halo Linux node; use --dry-run elsewhere" >&2
  exit 2
fi

engine_url="${engine_url%/}"
stamp="$(TZ=UTC date +%Y%m%dT%H%M%SZ)"
[ -n "$report" ] || report="amd-linux-node-gate-$stamp.md"

work="$(mktemp -d "${TMPDIR:-/tmp}/amd-linux-node-gate.XXXXXX")" || exit 2
trap 'rm -rf "$work"' EXIT
node_gate_prepare
rows="$work/rows.tsv"
plan="$work/plan.txt"
: > "$rows"
: > "$plan"

# --- Helpers ---------------------------------------------------------------------------
clean() { printf '%s' "$*" | tr '\t\n\r' '   '; }
record() { printf '%s\t%s\t%s\n' "$1" "$2" "$(clean "$3")" >> "$rows"; }
planned() { printf '%s: %s\n' "$1" "$(clean "$2")" >> "$plan"; }
in_list() { case " $2 " in *" $1 "*) return 0 ;; esac; return 1; }
num_le() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 <= b + 0) }'; }
num_ge() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 >= b + 0) }'; }
num_gt() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 > b + 0) }'; }
is_num() { printf '%s' "$1" | grep -Eq '^-?[0-9]+(\.[0-9]+)?$'; }

run_cmd() {
  local check="$1"; shift
  if [ "$dry_run" -eq 1 ]; then planned "$check" "$*"; return 0; fi
  "$@"
}

ev() {
  [ -n "$evidence_dir" ] && [ -f "$evidence_dir/$1.env" ] || return 0
  node_gate_prov_ok "$evidence_dir/$1.env" || return 0
  awk -v k="$2" 'index($0, k "=") == 1 { sub(/\r$/, ""); print substr($0, length(k) + 2); exit }' "$evidence_dir/$1.env"
}

need_evidence() {
  if [ -n "$evidence_dir" ] && [ -f "$evidence_dir/$1.env" ]; then return 0; fi
  if [ "$dry_run" -eq 1 ]; then
    record "$1" dry "would read ${evidence_dir:-<evidence dir>}/$1.env"
  else
    record "$1" fail "no evidence file ${evidence_dir:-<--evidence not given>}/$1.env"
  fi
  return 1
}

expect_candidate() {
  local check="$1" got
  got="$(ev "$check" candidate)"
  if [ -z "$candidate" ] || [ "$got" != "$candidate" ]; then
    bad="$bad candidate=${got:-missing}!=${candidate:-<--candidate not given>}"
  else
    good="$good candidate=$got"
  fi
}

expect() {
  local v; v="$(ev "$1" "$2")"
  if ! is_num "$v"; then bad="$bad $2=missing"; return; fi
  case "$3" in
    le) num_le "$v" "$4" || bad="$bad $2=$v>$4" ;;
    ge) num_ge "$v" "$4" || bad="$bad $2=$v<$4" ;;
    gt) num_gt "$v" "$4" || bad="$bad $2=$v<=$4" ;;
    eq) [ "$v" = "$4" ] || bad="$bad $2=$v!=$4" ;;
  esac
  good="$good $2=$v"
}

conclude() {
  if [ -n "$bad" ]; then
    record "$1" fail "out of bounds:$bad"
  else
    record "$1" pass "within bounds:$good"
  fi
}

models_ok() {
  "$CURL" -fsS --max-time 5 "$engine_url/v1/models" 2>/dev/null | grep -q '"id"'
}

health_ok() {
  "$CURL" -fsS --max-time 5 "$engine_url/health" >/dev/null 2>&1 || models_ok
}

# Exact port of dreamference/hardware/gpu_platform.py::kernel_meets_strix_floor.
kernel_meets_floor() {
  awk -v rel="$1" 'BEGIN {
    split(rel, dash, "-")
    n = split(dash[1], ver, ".")
    maj = (n >= 1 && ver[1] ~ /^[0-9]/) ? ver[1] + 0 : 0
    min = (n >= 2 && ver[2] ~ /^[0-9]/) ? ver[2] + 0 : 0
    pat = (n >= 3 && ver[3] ~ /^[0-9]/) ? ver[3] + 0 : 0
    abi = 0
    if (length(dash[2]) > 0 && dash[2] ~ /^[0-9]/) {
      sub(/[^0-9].*$/, "", dash[2])
      abi = dash[2] + 0
    }
    if (maj != 6) exit !(maj > 6)
    if (min >= 19) exit 0
    if (min == 18 && pat >= 4 && abi >= 0) exit 0
    if (min == 17 && pat >= 0 && abi >= 19) exit 0
    if (min == 14 && pat >= 0 && abi >= 1018) exit 0
    exit 1
  }'
}

# --- Gate checks G1-G20 ----------------------------------------------------------------
check_G1() {
  # Hardware/KFD detection, kernel floor, memory carve-out & no stuck VRAM/GTT,
  # systemd lingering, container health, sparse head, and /v1/models readiness.
  run_cmd G1 "$UNAME" -m -r
  run_cmd G1 "$ID_CMD" -nG
  run_cmd G1 "$DOCKER" inspect "$ENGINE_CONTAINER"
  run_cmd G1 "$DOCKER" logs "$ENGINE_CONTAINER"

  if [ "$dry_run" -eq 1 ] && [ -z "$AMD_LINUX_FS" ] && { [ -z "$evidence_dir" ] || [ ! -f "$evidence_dir/G1.env" ]; }; then
    if models_ok; then
      record G1 dry "the engine answers /v1/models at $engine_url; Strix Halo sysfs/KFD/kernel/memory probes listed, not run (health limit ${G1_HEALTH_LIMIT_S}s)"
    else
      record G1 fail "no answer from $engine_url/v1/models"
    fi
    return
  fi

  local fs="$AMD_LINUX_FS" bad="" good="" arch kern groups_now
  arch="${AMD_LINUX_ARCH:-$("$UNAME" -m 2>/dev/null || echo unknown)}"
  case "$arch" in
    x86_64|amd64) good="$good arch=$arch" ;;
    *) bad="$bad arch=$arch" ;;
  esac

  # 1. PCI 0x1002:0x1586 detection
  local pci_ok=0 dev v_val d_val
  for dev in "$fs"/sys/bus/pci/devices/*; do
    [ -f "$dev/vendor" ] && [ -f "$dev/device" ] || continue
    v_val="$(tr -d ' \t\r\n' < "$dev/vendor" 2>/dev/null || true)"
    d_val="$(tr -d ' \t\r\n' < "$dev/device" 2>/dev/null || true)"
    if [ "$v_val" = "$STRIX_PCI_VENDOR" ] && [ "$d_val" = "$STRIX_PCI_DEVICE" ]; then
      pci_ok=1
      break
    fi
  done
  [ "$pci_ok" -eq 1 ] && good="$good pci=${STRIX_PCI_VENDOR}:${STRIX_PCI_DEVICE}" || bad="$bad missing-pci-${STRIX_PCI_VENDOR}:${STRIX_PCI_DEVICE}"

  # 2. Device nodes & video/render groups
  [ -e "$fs/dev/kfd" ] && good="$good kfd=present" || bad="$bad missing-/dev/kfd"
  [ -e "$fs/dev/dri" ] && good="$good dri=present" || bad="$bad missing-/dev/dri"
  groups_now="${AMD_LINUX_GROUPS:-$("$ID_CMD" -nG 2>/dev/null || true)}"
  local g
  for g in video render; do
    if printf '%s\n' "$groups_now" | tr ' ' '\n' | grep -qx "$g"; then
      good="$good group_$g=ok"
    else
      bad="$bad missing-group-$g"
    fi
  done

  # 3. KFD topology gfx1151 (110501) and SVM capability (0x08000000)
  local kfd_gfx_ok=0 kfd_svm_ok=0 prop cap
  for prop in "$fs"/sys/class/kfd/kfd/topology/nodes/*/properties; do
    [ -f "$prop" ] || continue
    if awk -v tgt="$STRIX_KFD_GFX_TARGET" '$1 == "gfx_target_version" && $2 == tgt { found=1 } END { exit !found }' "$prop"; then
      kfd_gfx_ok=1
      cap="$(awk '$1 == "capability" { print $2; exit }' "$prop")"
      if [ -n "$cap" ] && awk -v c="$cap" -v bit="$KFD_SVM_CAPABILITY" 'BEGIN {
        if (c ~ /^0[xX]/) {
          val = 0
          hex = tolower(substr(c, 3))
          for (i = 1; i <= length(hex); i++) {
            d = index("0123456789abcdef", substr(hex, i, 1)) - 1
            if (d < 0) exit 1
            val = val * 16 + d
          }
        } else {
          val = c + 0
        }
        q = int(val / bit)
        exit !((q % 2) == 1)
      }' 2>/dev/null; then
        kfd_svm_ok=1
      fi
      break
    fi
  done
  [ "$kfd_gfx_ok" -eq 1 ] && good="$good kfd_gfx=$STRIX_KFD_GFX_TARGET" || bad="$bad missing-kfd-gfx-$STRIX_KFD_GFX_TARGET"
  [ "$kfd_svm_ok" -eq 1 ] && good="$good kfd_svm=ok" || bad="$bad missing-kfd-svm"

  # 4. Kernel floor
  kern="${AMD_LINUX_KERNEL:-$("$UNAME" -r 2>/dev/null || echo 0.0.0)}"
  if kernel_meets_floor "$kern"; then
    good="$good kernel=$kern"
  else
    bad="$bad kernel-below-floor($kern<${KERNEL_FLOOR_MAINLINE}|${KERNEL_FLOOR_UBUNTU_HWE}|${KERNEL_FLOOR_UBUNTU_OEM})"
  fi

  # 5. Memory carve-out & stuck VRAM/GTT check
  local best_vram=0 best_gtt=0 best_vram_used=0 best_gtt_used=0 card cvram
  for card in "$fs"/sys/class/drm/card[0-9]*/device; do
    [ -f "$card/vendor" ] && [ -f "$card/mem_info_vram_total" ] || continue
    v_val="$(tr -d ' \t\r\n' < "$card/vendor" 2>/dev/null || true)"
    [ "$v_val" = "$STRIX_PCI_VENDOR" ] || continue
    cvram="$(tr -d ' \t\r\n' < "$card/mem_info_vram_total" 2>/dev/null || echo 0)"
    is_num "$cvram" || cvram=0
    if num_gt "$cvram" "$best_vram"; then
      best_vram="$cvram"
      best_gtt=0; [ -f "$card/mem_info_gtt_total" ] && best_gtt="$(tr -d ' \t\r\n' < "$card/mem_info_gtt_total")"
      best_vram_used=0; [ -f "$card/mem_info_vram_used" ] && best_vram_used="$(tr -d ' \t\r\n' < "$card/mem_info_vram_used")"
      best_gtt_used=0; [ -f "$card/mem_info_gtt_used" ] && best_gtt_used="$(tr -d ' \t\r\n' < "$card/mem_info_gtt_used")"
    fi
  done
  local mem_total_kb mem_total_b vram_gb ram_gb tier=""
  mem_total_kb="$(awk '$1 == "MemTotal:" { print $2; exit }' "$fs/proc/meminfo" 2>/dev/null || echo 0)"
  is_num "$mem_total_kb" || mem_total_kb=0
  mem_total_b="$(awk -v k="$mem_total_kb" 'BEGIN { printf "%.0f", k * 1024 }')"
  vram_gb="$(awk -v b="$best_vram" 'BEGIN { printf "%.2f", b / 1e9 }')"
  ram_gb="$(awk -v b="$mem_total_b" 'BEGIN { printf "%.2f", b / 1e9 }')"

  if num_ge "$vram_gb" "$STRIX_MIN_VRAM_GB" && num_ge "$ram_gb" "$STRIX_FULL_MIN_RAM_GB"; then
    tier="full"
  elif num_ge "$vram_gb" "$STRIX_MIN_VRAM_GB" && num_ge "$ram_gb" "$STRIX_ENTRY_MIN_RAM_GB"; then
    tier="entry"
  fi
  if [ -n "$tier" ]; then
    good="$good tier=$tier vram_gb=$vram_gb ram_gb=$ram_gb"
  else
    bad="$bad carveout-refused(vram_gb=${vram_gb}<${STRIX_MIN_VRAM_GB}_or_ram_gb=${ram_gb}<${STRIX_ENTRY_MIN_RAM_GB})"
  fi

  local engine_alive=0
  if sh -c "$ENGINE_PID_CMD" >/dev/null 2>&1; then engine_alive=1; fi
  if [ "$engine_alive" -eq 0 ]; then
    if num_gt "${best_vram_used:-0}" "$STRIX_STUCK_GPU_BYTES" || num_gt "${best_gtt_used:-0}" "$STRIX_STUCK_GPU_BYTES"; then
      bad="$bad stuck-gpu-memory(vram_used=${best_vram_used},gtt_used=${best_gtt_used}>${STRIX_STUCK_GPU_BYTES})"
    else
      good="$good idle_gpu_clean=1"
    fi
  else
    good="$good engine_running=1"
  fi

  # 6. Lingering, container health, sparse head & /v1/models
  local linger_user="${AMD_LINUX_USER:-$("$ID_CMD" -un 2>/dev/null || echo unknown)}"
  if [ -f "$fs/var/lib/systemd/linger/$linger_user" ] || [ "$(ev G1 linger_enabled)" = "1" ]; then
    good="$good linger=ok"
  else
    bad="$bad missing-systemd-linger"
  fi

  local start_s now_s
  start_s="$(date +%s)"
  while ! models_ok; do
    if [ "$dry_run" -eq 1 ]; then break; fi
    now_s="$(date +%s)"
    if [ $((now_s - start_s)) -gt "$G1_HEALTH_LIMIT_S" ]; then break; fi
    sleep 2
  done
  if models_ok && health_ok; then
    good="$good api=ok"
  else
    bad="$bad no-models-within-${G1_HEALTH_LIMIT_S}s"
  fi

  local sparse_ok=0 container_ok=0
  if [ "$(ev G1 container_healthy)" = "1" ]; then
    container_ok=1
  elif [ "$dry_run" -eq 0 ] && [ "$("$DOCKER" inspect -f '{{.State.Running}}' "$ENGINE_CONTAINER" 2>/dev/null || echo false)" = "true" ]; then
    container_ok=1
  elif [ "$dry_run" -eq 1 ]; then
    container_ok=1
  fi
  [ "$container_ok" -eq 1 ] && good="$good container=ok" || bad="$bad container-not-running($ENGINE_CONTAINER)"

  if [ "$(ev G1 sparse_head_ok)" = "1" ]; then
    sparse_ok=1
  elif [ "$dry_run" -eq 0 ] && "$DOCKER" logs "$ENGINE_CONTAINER" 2>&1 | grep -q "drafter head: sparse"; then
    sparse_ok=1
  elif [ "$dry_run" -eq 1 ] && [ "$(ev G1 sparse_head_ok)" != "0" ]; then
    sparse_ok=1
  fi
  [ "$sparse_ok" -eq 1 ] && good="$good sparse_head=ok" || bad="$bad missing-sparse-head"

  if [ -n "$bad" ]; then
    record G1 fail "failed:$bad"
  elif [ "$dry_run" -eq 1 ]; then
    record G1 dry "verified:$good"
  else
    record G1 pass "verified:$good"
  fi
}

check_G2() {
  # Avahi mDNS service advertisement & platform=strix-halo-linux TXT record.
  local fs="$AMD_LINUX_FS"
  local svc_file="${AVAHI_SERVICE_FILE:-$fs/etc/avahi/services/ragon-node.service}"
  run_cmd G2 "$AVAHI_BROWSE" -rtkp _ragon-node._tcp
  if [ -n "$evidence_dir" ] && [ -f "$evidence_dir/G2.env" ]; then
    local bad="" good="" txt
    expect G2 mdns_discovered eq 1
    txt="$(ev G2 txt_platform)"
    if [ "$txt" = "strix-halo-linux" ]; then
      good="$good txt_platform=$txt"
    else
      bad="$bad txt_platform=${txt:-missing}!=strix-halo-linux"
    fi
    conclude G2
    return
  fi
  if [ "$dry_run" -eq 1 ]; then
    record G2 dry "would verify _ragon-node._tcp mDNS and platform=strix-halo-linux TXT ($svc_file or G2.env)"
    return
  fi
  if [ -f "$svc_file" ] && grep -q "platform=strix-halo-linux" "$svc_file"; then
    record G2 pass "Avahi service file advertises platform=strix-halo-linux"
  elif "$AVAHI_BROWSE" -rtkp _ragon-node._tcp 2>/dev/null | grep -q "platform=strix-halo-linux"; then
    record G2 pass "avahi-browse resolved _ragon-node._tcp with platform=strix-halo-linux"
  else
    record G2 fail "platform=strix-halo-linux TXT not found in $svc_file or avahi-browse"
  fi
}

check_G3() {
  # Fresh 0.9.10 node pairing & authenticated API smoke (AUTH21: fresh 0.9.10 pairings only).
  need_evidence G3 || return
  local bad="" good=""
  expect G3 pair_ok eq 1
  expect G3 wrong_key_refused eq 1
  expect G3 api_chat_ok eq 1
  expect G3 fresh_0910_only eq 1
  if [ "$dry_run" -eq 0 ] && ! models_ok; then
    bad="$bad live_models_unreachable"
  fi
  if [ "$dry_run" -eq 0 ] && [ -n "$auth_token_file" ] && [ -r "$auth_token_file" ]; then
    local model_id
    model_id="$("$CURL" -fsS --max-time 5 "$engine_url/v1/models" 2>/dev/null | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    if [ -n "$model_id" ]; then
      local hdr="$work/auth.hdr"
      awk 'NR==1 { sub(/\r$/, ""); printf "Authorization: Bearer %s\n", $0 }' "$auth_token_file" > "$hdr"
      chmod 600 "$hdr"
      if "$CURL" -fsS --max-time 60 -H "Content-Type: application/json" -H @"$hdr" \
        -d "{\"model\":\"$model_id\",\"messages\":[{\"role\":\"user\",\"content\":\"Reply OK.\"}],\"max_tokens\":4,\"temperature\":0}" \
        "$engine_url/v1/chat/completions" >/dev/null 2>&1; then
        good="$good live_auth_chat=ok"
      else
        bad="$bad live_auth_chat_failed"
      fi
      rm -f "$hdr"
    fi
  fi
  conclude G3
}

check_G4() {
  # §3 within-platform strict checks summary + C3 agentlong decode speed & drafter acceptance.
  need_evidence G4 || return
  local bad="" good="" tok_s tau gb10_tau min_tau
  expect_candidate G4
  expect G4 determinism_pass eq 1
  expect G4 graph_check_pass eq 1
  expect G4 spec_check_pass eq 1
  expect G4 prefix_check_pass eq 1
  expect G4 chunk_check_pass eq 1
  expect G4 batch_check_pass eq 1
  expect G4 ctest_passed ge "$S3_CTEST_MIN_TESTS"
  expect G4 ctest_failed eq 0
  expect G4 c3_reps ge 3
  expect G4 sparse_head_verified eq 1
  expect G4 drafter_off_lines eq 0

  tok_s="$(ev G4 decode_tok_s)"
  if ! is_num "$tok_s"; then
    bad="$bad decode_tok_s=missing"
  elif num_ge "$tok_s" "$G4_DECODE_TOK_S_PASS"; then
    good="$good decode_tok_s=$tok_s"
  elif num_ge "$tok_s" "$G4_DECODE_TOK_S_STOP" && [ "$(ev G4 speed_decision_recorded)" = "1" ]; then
    good="$good decode_tok_s=${tok_s}(DECISION)"
  else
    bad="$bad decode_tok_s=$tok_s<$G4_DECODE_TOK_S_PASS"
  fi

  tau="$(ev G4 c3_tau)"
  gb10_tau="$(ev G4 gb10_tau_mean)"
  if ! is_num "$tau" || ! is_num "$gb10_tau"; then
    bad="$bad c3_tau_or_gb10_tau_mean=missing"
  else
    min_tau="$(awk -v g="$gb10_tau" -v f="$C3_ACCEPTANCE_REF_FRACTION_MIN" 'BEGIN { printf "%.4f", g * f }')"
    if num_ge "$tau" "$min_tau"; then
      good="$good c3_tau=$tau(>=${min_tau})"
    elif [ "$(ev G4 drafter_diagnostic_done)" = "1" ]; then
      good="$good c3_tau=$tau(diagnostic_recorded)"
    else
      bad="$bad c3_tau=$tau<$min_tau"
    fi
  fi
  conclude G4
}

check_G5() {
  # 32K prefill rate recorded.
  need_evidence G5 || return
  local bad="" good=""
  expect G5 prefill_prompt_tokens ge "$G5_PREFILL_PROMPT_TOKENS_MIN"
  expect G5 prefill_tok_s gt 0
  conclude G5
}

check_G6() {
  # Platform Quality against GB10: C2 perplexity ratio in [0.99, 1.01] & C4 120K needle retrieval.
  need_evidence G6 || return
  local bad="" good="" ref_d match_d
  expect_candidate G6
  expect G6 c2_ppl_ratio ge "$C2_PPL_RATIO_MIN"
  expect G6 c2_ppl_ratio le "$C2_PPL_RATIO_MAX"
  expect G6 c4_needle_tokens eq "$C4_NEEDLE_TOKENS"
  expect G6 c4_depths_total ge "$C4_MIN_DEPTHS"
  expect G6 c4_ref_depths ge "$C4_MIN_DEPTHS"
  ref_d="$(ev G6 c4_ref_depths)"
  match_d="$(ev G6 c4_depths_matched)"
  if ! is_num "$ref_d" || ! is_num "$match_d"; then
    bad="$bad c4_depths_matched=missing"
  elif [ "$match_d" != "$ref_d" ]; then
    bad="$bad c4_depths_matched=$match_d!=$ref_d"
  else
    good="$good c4_depths_matched=$match_d/$ref_d"
  fi
  conclude G6
}

check_G7() {
  # Client Ask & Work sessions against the node.
  need_evidence G7 || return
  local bad="" good=""
  expect G7 ask_ok eq 1
  expect G7 work_ok eq 1
  conclude G7
}

check_G8() {
  # Structured-output server tests & multi-sequence batch check.
  need_evidence G8 || return
  local bad="" good=""
  expect_candidate G8
  expect G8 structured_server_tests_pass eq 1
  expect G8 structured_tests_failed eq 0
  expect G8 structured_tests_skipped eq 0
  expect G8 batch_check_pass eq 1
  conclude G8
}

check_G9() {
  # Forced-SSH node job lifecycle & GPU device masking inside sandboxed jobs.
  need_evidence G9 || return
  local bad="" good=""
  expect G9 job_run_ok eq 1
  expect G9 disconnect_survived eq 1
  expect G9 shell_refused eq 1
  expect G9 gpu_masked_in_sandbox eq 1
  conclude G9
}

check_G10() {
  # Model, drafter & sparse head snapshot presence and hash check.
  need_evidence G10 || return
  local bad="" good=""
  expect G10 model_present eq 1
  expect G10 drafter_present eq 1
  expect G10 sparse_head_present eq 1
  conclude G10
}

check_G11() {
  # Night Shift isolated git worktree commit & memory-capped scope.
  need_evidence G11 || return
  local bad="" good=""
  expect G11 worktree_commit_ok eq 1
  expect G11 nothing_pushed eq 1
  conclude G11
}

check_G12() {
  # linux/amd64 sidecars: search, voice (STT) and image search.
  need_evidence G12 || return
  local bad="" good=""
  expect G12 search_ok eq 1
  expect G12 voice_ok eq 1
  expect G12 images_ok eq 1
  conclude G12
}

check_G13() {
  # Forgejo service on the node.
  need_evidence G13 || return
  local bad="" good=""
  expect G13 forge_ok eq 1
  conclude G13
}

check_G14() {
  # ragon web & policy conformance.
  need_evidence G14 || return
  local bad="" good=""
  expect G14 web_policy_ok eq 1
  conclude G14
}

check_G15() {
  # Gate 4 memory pressure, 503 admission, OS floor, and 3 watchdog cycles with zero stuck VRAM/GTT.
  need_evidence G15 || return
  local bad="" good=""
  expect_candidate G15
  expect G15 short_memory_refused eq 1
  expect G15 pressure_503_ok eq 1
  expect G15 freezes eq 0
  expect G15 silent_drops eq 0
  expect G15 watchdog_cycles_pass eq 1
  expect G15 os_floor_gb ge "$G15_OS_FLOOR_GB"
  expect G15 max_leaked_vram_bytes le "$G15_POOL_RELEASE_TOLERANCE_BYTES"
  expect G15 max_leaked_gtt_bytes le "$G15_POOL_RELEASE_TOLERANCE_BYTES"
  conclude G15
}

check_G16() {
  # Engine container stop/restart recovery within limit & unattended unit enablement (no host reboot).
  need_evidence G16 || return
  local bad="" good=""
  expect G16 restart_ok eq 1
  expect G16 restart_s le "$G16_RESTART_LIMIT_S"
  expect G16 service_enabled eq 1
  conclude G16
}

check_G17() {
  # Egress audit hook (`DREAMFERENCE_VLLM_HOST=<engine_url> ragon-admin audit egress`).
  run_cmd G17 "$RAGON_ADMIN" audit egress
  if [ "$dry_run" -eq 1 ]; then
    if [ -n "$evidence_dir" ] && [ -f "$evidence_dir/G17.env" ]; then
      local bad="" good=""
      expect G17 egress_audit_exit eq 0
      expect G17 external_connections eq 0
      expect G17 dns_queries eq 0
      conclude G17
    else
      record G17 dry "DREAMFERENCE_VLLM_HOST=$engine_url $RAGON_ADMIN audit egress listed (exit 0, 0 external sockets, 0 DNS queries)"
    fi
    return
  fi
  if DREAMFERENCE_VLLM_HOST="$engine_url" "$RAGON_ADMIN" audit egress > "$work/G17.log" 2>&1; then
    if [ -n "$evidence_dir" ] && [ -f "$evidence_dir/G17.env" ]; then
      local bad="" good="live_audit=0"
      expect G17 external_connections eq 0
      expect G17 dns_queries eq 0
      conclude G17
    else
      record G17 pass "audit egress exit 0"
    fi
  else
    record G17 fail "audit egress exit $?: $(tail -n 1 "$work/G17.log")"
  fi
}

check_G18() {
  # ragon update & forced-failure rollback on x86-64 Linux AMD node.
  need_evidence G18 || return
  local bad="" good=""
  expect G18 update_ok eq 1
  expect G18 rolled_back eq 1
  expect G18 models_ok_after eq 1
  conclude G18
}

check_G19() {
  # Serving soak & stability (Gate 4 L4 idle + multi-stream serving repetitions, 0 unexpected restarts).
  need_evidence G19 || return
  local bad="" good=""
  expect G19 restarts eq 0
  expect G19 soak_ok eq 1
  conclude G19
}

check_G20() {
  # Platform Quality C1 (3 runs of SWE-bench Verified slice 1 vs GB10 N=5 band, + McNemar stage 2)
  # and C5 (tool-call schema parse rate across all 3 C1 runs + structured-output server tests).
  need_evidence G20 || return
  local bad="" good="" r1 r2 r3 med band_min mcp rate ref_min twop
  expect_candidate G20
  expect G20 c1_ref_runs ge "$C1_REFERENCE_RUNS_MIN"
  expect G20 c1_runs eq "$C1_PLATFORM_RUNS_REQ"
  expect G20 c1_slice_tasks eq "$C1_SLICE_TASKS"
  expect G20 c1_run1_graded ge "$C1_MIN_GRADED_TASKS"
  expect G20 c1_run2_graded ge "$C1_MIN_GRADED_TASKS"
  expect G20 c1_run3_graded ge "$C1_MIN_GRADED_TASKS"

  r1="$(ev G20 c1_run1_resolved)"
  r2="$(ev G20 c1_run2_resolved)"
  r3="$(ev G20 c1_run3_resolved)"
  band_min="$(ev G20 c1_band_min)"
  mcp="$(ev G20 c1_mcnemar_p)"

  if ! is_num "$r1" || ! is_num "$r2" || ! is_num "$r3" || ! is_num "$band_min"; then
    bad="$bad c1_resolved_or_band_min=missing"
  else
    med="$(awk -v a="$r1" -v b="$r2" -v c="$r3" 'BEGIN {
      x[1]=a+0; x[2]=b+0; x[3]=c+0
      for (i=1; i<=3; i++) for (j=i+1; j<=3; j++) if (x[i] > x[j]) { t=x[i]; x[i]=x[j]; x[j]=t }
      printf "%g", x[2]
    }')"
    if num_ge "$med" "$band_min"; then
      good="$good c1_scores=${r1}/${r2}/${r3}(median=${med}>=${band_min})"
    elif is_num "$mcp" && num_ge "$mcp" "$C1_MCNEMAR_ALPHA"; then
      good="$good c1_scores=${r1}/${r2}/${r3}(median=${med}<${band_min},mcnemar_p=${mcp}>=${C1_MCNEMAR_ALPHA})"
    else
      bad="$bad c1_median=${med}<${band_min}(mcnemar_p=${mcp:-missing}<${C1_MCNEMAR_ALPHA})"
    fi
  fi

  expect G20 c5_total_calls gt 0
  expect G20 c5_ref_band_min ge "$C5_PARSE_RATE_FLOOR"
  expect G20 c5_structured_server_pass eq 1
  rate="$(ev G20 c5_parse_rate)"
  ref_min="$(ev G20 c5_ref_band_min)"
  twop="$(ev G20 c5_two_prop_p)"
  if ! is_num "$rate" || ! is_num "$ref_min"; then
    bad="$bad c5_parse_rate_or_ref_min=missing"
  elif num_ge "$rate" "$ref_min"; then
    good="$good c5_parse_rate=${rate}(>=${ref_min})"
  elif is_num "$twop" && num_gt "$twop" "$C5_TWO_PROP_ALPHA"; then
    good="$good c5_parse_rate=${rate}(two_prop_p=${twop}>${C5_TWO_PROP_ALPHA})"
  else
    bad="$bad c5_parse_rate=${rate}<${ref_min}(two_prop_p=${twop:-missing}<=${C5_TWO_PROP_ALPHA})"
  fi

  conclude G20
}

# --- Execute all checks -----------------------------------------------------------------
for check in $ALL_CHECKS; do
  if node_gate_short_defers "$check"; then
    record "$check" deferred "$NODE_GATE_SHORT_DEFERRED"
    continue
  fi
  if [ "$stage" = "preview" ] && in_list "$check" "$ENGINE_CHECKS"; then
    record "$check" skip "preview staging: requires the HIP engine and platform quality runs; --stage full enforces G1-G20"
    continue
  fi
  "check_$check"
done
if [ "$stage" = release12 ]; then node_gate_answer; fi

# --- Write report & compute exit code ---------------------------------------------------
failed=0
{
  echo "# AMD Strix Halo Linux node gate: $stamp"
  echo
  if [ "$dry_run" -eq 1 ]; then
    echo "**DRY RUN: nothing was changed; this is not a gate result.**"
    echo
  fi
  echo "- stage: $stage"
  echo "- host: $os; engine: $engine_url; candidate: ${candidate:-not given}"
  echo "- evidence: ${evidence_dir:-none}"
  echo
  echo "| # | Result | Detail |"
  echo "|---|---|---|"
  while IFS='	' read -r g status reason; do
    echo "| $g | $status | $reason |"
  done < "$rows"
  echo
  echo "## Thresholds"
  echo
  self_script="${BASH_SOURCE[0]:-$0}"
  if [ -f "$self_script" ]; then
    grep -E '^(STRIX|KFD|KERNEL|G[0-9]+|S3|C[1-5])_[A-Z0-9_]+=' "$self_script" | sed 's/^\([^ #]*\).*/- \1/'
  fi
  if [ -s "$plan" ]; then
    echo
    echo "## Planned commands (not run)"
    echo
    sed 's/^/- /' "$plan"
  fi
} > "$report"

while IFS='	' read -r g status reason; do
  required=1
  if [ "$stage" = "preview" ] && in_list "$g" "$ENGINE_CHECKS"; then required=0; fi
  if [ "$required" -eq 1 ]; then
    case "$status" in
      pass) ;;
      deferred) node_gate_short_defers "$g" || failed=1 ;;
      dry) [ "$dry_run" -eq 1 ] || failed=1 ;;
      *) failed=1 ;;
    esac
  fi
done < "$rows"

summary="$(awk -F'\t' '{ n[$2]++ } END { for (s in n) printf "%s %d  ", s, n[s] }' "$rows")"
if [ "$failed" -eq 0 ]; then verdict="PASS"; else verdict="FAIL"; fi
[ "$dry_run" -eq 1 ] && verdict="$verdict (dry run)"
printf '\n**%s**: %s\n' "$verdict" "$summary" >> "$report"
echo "amd_linux_node_gate: $verdict: $summary"
echo "amd_linux_node_gate: report $report"
exit "$failed"
