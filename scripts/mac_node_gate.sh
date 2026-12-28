#!/usr/bin/env bash
# The Mac node's acceptance gate, node side: G1-G20 of specs/DREAMFERENCE_MAC_NODE.md §8.
#
# Run on the gate box (MN5) after a fresh `install.sh --role node` and an unattended restart.
# The client-side parts (G2, G3, G7, G9-G14) come from scripts/mac_node_gate_client.sh, run on
# each client and handed in with --client-results; this script merges them into ONE report.
#
# Stages (spec §9): `--stage preview` is S3's staging, the default: the node ships as a 1.0
# preview behind `--role node` with a stand-in engine once G1-G3, G9-G14, G16 and G18 pass; the
# checks that need the Metal engine (G4-G8, G15, G19, G20) are skipped with a reason.
# `--stage full` is the 1.0 cut: every check in scope is required and a skip is a failure.
# `--stage short` is every row but G19, G20 and the G16 power cut, which move to 0.9.13 (#5250).
# `--stage release12` is what 0.9.12 is gated on: G1, G2, G3, ANSWER (the model answers a question)
# and G16's engine kill. Every other row is listed as moved to 0.9.13 (#5250), not run.
# Scope (SCOPE_CHECKS): the checks the release does not ship are recorded as `scope` with the
# release that brings them, at either stage; never run, never a failure, always in the report.
#
# Evidence: checks whose procedure runs elsewhere or for hours (the engine's gate runs, the
# soak, the SWE-bench night, a power cut) read `<evidence dir>/G<n>.env`, KEY=VALUE lines,
# keys listed at each check. A missing file fails a required check.
#
# --dry-run changes nothing and runs anywhere (Linux included): the macOS probes and every
# command that changes the machine are listed, not run; the engine's /v1/models (the stand-in)
# is still asked, and evidence files present are still evaluated. A dry run is never a gate pass.
#
# Exit: 0 every required check passed (or was planned, in a dry run); 1 a required check
# failed; 2 usage, or a real run off macOS.
#
# Portable to macOS's /bin/bash 3.2: no associative arrays, mapfile, timeout, date -d, python, jq.
set -u
# shellcheck source=node_gate_evidence.sh
. "$(cd "$(dirname "$0")" && pwd)/node_gate_evidence.sh"

# --- Thresholds. Spec §8: "they may tighten, never silently loosen" (pinned by tests/test_mac_node_gate.py).
GATE_MEMORY_GB=128                    # MN5: the 128 GB Mac Studio is the gate box
RELEASE12_MEMORY_GB=64                # --stage release12 only (#852): docs/nodes/mac.md offers an M5 Pro with 64 GB as a node
M3_HOST_GAP_MS_MAX=1                  # Metal spec §7 M3: host gap <= 1 ms per step
M3_DECODE_BYTE_MODEL_FRACTION_MIN=0.90 # Metal spec §7 M3: one-stream decode >= 90% of §5's byte model
M4_PREFILL_PROMPT_TOKENS_MIN=35000    # Metal spec §7 M4: a 35K-token prefill, rate recorded (no pass line)
L3_TOP1_FLIPS_MAX=85                  # Metal spec §2: Fisher threshold over 2,490 positions, 54 prompts
L3_FLIP_GAP_NATS_MAX=1.75             # Metal spec §2: every flip's gap
L3_TOP5_AGREEMENT_MIN=1.0             # Metal spec §2: top-5 agreement 100%
L3_MEAN_KL_NATS_MAX=0.0008            # Metal spec §2: mean KL(CUDA || Metal)
L3_PPL_RATIO_MIN=0.999                # Metal spec §2: perplexity ratio against the CUDA engine
L3_PPL_RATIO_MAX=1.001
M5_MEMORY_GROWTH_GB_MAX=1             # Metal spec §7 M5: memory growth over a 1-hour run
M7_SOAK_HOURS=8                       # Metal spec §7 M7 / G19: no restart in 8 hours
M7_THERMAL_MINUTES=60                 # Metal spec §7 M7 / G19: drift and thermal state over 60 minutes
G20_MCNEMAR_ALPHA=0.05                # G20/M7 "no significant loss": the SWE-bench report's 95% convention
# Limits measured on the gate box (spec §8, Limits set so far). An empty one fails a real run.
# G1 "health ok within the limit", from kern.boottime to /v1/models answering. Measured on the gate
# box's first real install and restart (the M5 Max 128 GB gate box, 2026-12-13, engine dfa377f5):
# processes up 5 s after boot, model loaded in 34.7 s from a cold page cache, healthy at most 46 s
# after boot. Allowed: about four times that, room for the engine's own 120 s memory-wait bound.
G1_HEALTH_LIMIT_S=180
# G7 "a long turn, tools, within the limit": one `ragon exec` Work turn from a Linux client through
# the node (2026-12-13, engine dfa377f5, the M5 Max gate box): a three-module package, fourteen
# unittest cases, a failing run fixed, 120 s; a short four-tool turn took 45 s. Allowed: five
# times the long turn. The client twin carries the same value. Spec §8.
G7_TURN_LIMIT_S=600
# G16 "restart within the limit": kill -9 of the engine to /v1/models answering again. Measured
# 21-32 s start to healthy (4 starts, the M5 Max gate box, 12-08, 5 s of it the engine's memory
# wait); allowed: the engine's own memory-wait bound (120 s; about 60 s needed on an M2 Ultra),
# launchd's 10 s restart throttle and the slowest measured start, rounded up. Spec §8.
G16_RESTART_LIMIT_S=180

# Not in this release's scope: recorded as `scope`, not run, not a failure. 0.9.10 left G8 (image
# input) and G17 (macOS egress audit) out (owner ruling 12-11); 0.9.11 ships both (Mac depth, image
# input and the audit), so nothing is exempt and `--stage full` runs every row. A release that
# leaves a check out names it here.
SCOPE_RELEASE="0.9.11"
SCOPE_CHECKS=""

ENGINE_CHECKS="G4 G5 G6 G7 G8 G15 G19 G20"
CLIENT_CHECKS="G2 G3 G7 G9 G10 G11 G12 G13 G14"
ALL_CHECKS="G1 G2 G3 G4 G5 G6 G7 G8 G9 G10 G11 G12 G13 G14 G15 G16 G17 G18 G19 G20"
DAEMON_LABEL="ai.dreamference.ragon-node"

# Every external command is a variable, so a test can stand one in.
RAGON="${RAGON:-ragon}"
CURL="${CURL:-curl}"
UNAME="${UNAME:-uname}"
SYSCTL="${SYSCTL:-sysctl}"
LAUNCHCTL="${LAUNCHCTL:-launchctl}"
FDESETUP="${FDESETUP:-fdesetup}"
STAT="${STAT:-stat}"
ENGINE_PID_CMD="${ENGINE_PID_CMD:-pgrep -x ragon-serve}"
LSOF="${LSOF:-lsof}"
PS="${PS:-ps}"
SHASUM="${SHASUM:-shasum -a 256}"
# The node's own ragon, the file the daemon runs (install.sh: root-owned in the prefix's bin).
NODE_RAGON="${NODE_RAGON:-/usr/local/lib/ragon/bin/ragon}"
# The node's `engine` link (install.sh: engine -> engine-<version> under the prefix): the update moves it.
ENGINE_LINK="${ENGINE_LINK:-/usr/local/lib/ragon/engine}"

here="$(cd "$(dirname "$0")" && pwd)"
CLIENT_TWIN="${CLIENT_TWIN:-$here/mac_node_gate_client.sh}"
FIT_SH="${FIT_SH:-$here/fit/fit.sh}"

stage="preview"
dry_run=0
engine_url="http://127.0.0.1:8000"
evidence_dir=""
candidate=""
report=""
client_results=""
auth_token_file=""

usage() {
  cat >&2 <<'EOF'
usage: mac_node_gate.sh [--stage preview|full|short|release12] [--dry-run] [--engine-url URL]
                        [--evidence DIR] [--candidate SHA] [--client-results FILE]...
                        [--auth-token-file FILE] [--report FILE]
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
    --client-results) client_results="$client_results ${2:-}"; shift 2 || usage ;;
    --auth-token-file) auth_token_file="${2:-}"; shift 2 || usage ;;
    --report) report="${2:-}"; shift 2 || usage ;;
    -h|--help) usage ;;
    *) echo "mac_node_gate: unknown argument: $1" >&2; usage ;;
  esac
done
case "$stage" in preview|full|short|release12) ;; *) echo "mac_node_gate: --stage is preview, full, short or release12" >&2; exit 2 ;; esac

os="$($UNAME -s 2>/dev/null || echo unknown)"
if [ "$dry_run" -eq 0 ] && [ "$os" != "Darwin" ]; then
  echo "mac_node_gate: the gate runs on the macOS gate box; use --dry-run elsewhere" >&2
  exit 2
fi
stamp="$(TZ=UTC date +%Y%m%dT%H%M%SZ)"
[ -n "$report" ] || report="mac-node-gate-$stamp.md"

work="$(mktemp -d "${TMPDIR:-/tmp}/mac-node-gate.XXXXXX")" || exit 2
trap 'rm -rf "$work"' EXIT
NODE_GATE_ENGINE_URL="${engine_url%/}" node_gate_prepare mac
rows="$work/rows.tsv"
plan="$work/plan.txt"
: > "$rows"
: > "$plan"

# --- Helpers ---------------------------------------------------------------------------
clean() { printf '%s' "$*" | tr '\t\n' '  '; }
record() { printf '%s\t%s\t%s\n' "$1" "$2" "$(clean "$3")" >> "$rows"; }
planned() { printf '%s: %s\n' "$1" "$(clean "$2")" >> "$plan"; }
in_list() { case " $2 " in *" $1 "*) return 0 ;; esac; return 1; }
num_le() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 <= b + 0) }'; }
num_ge() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 >= b + 0) }'; }
is_num() { printf '%s' "$1" | grep -Eq '^-?[0-9]+(\.[0-9]+)?$'; }

# run CHECK CMD...: runs a command, or lists it in a dry run.
run() {
  local check="$1"; shift
  if [ "$dry_run" -eq 1 ]; then planned "$check" "$*"; return 0; fi
  "$@"
}

# ev CHECK KEY: a value from the check's evidence file ("" when absent).
ev() {
  [ -n "$evidence_dir" ] && [ -f "$evidence_dir/$1.env" ] || return 0
  node_gate_prov_ok "$evidence_dir/$1.env" || return 0
  awk -v k="$2" 'index($0, k "=") == 1 { print substr($0, length(k) + 2); exit }' "$evidence_dir/$1.env"
}

# need_evidence CHECK: 0 when the file is there; otherwise records dry or fail and returns 1.
need_evidence() {
  if [ -n "$evidence_dir" ] && [ -f "$evidence_dir/$1.env" ]; then return 0; fi
  if [ "$dry_run" -eq 1 ]; then
    record "$1" dry "would read ${evidence_dir:-<evidence dir>}/$1.env"
  else
    record "$1" fail "no evidence file ${evidence_dir:-<--evidence not given>}/$1.env"
  fi
  return 1
}

# expect CHECK KEY OP LIMIT: one evidence value against a threshold; appends to $bad on a miss.
expect() {
  local v; v="$(ev "$1" "$2")"
  if ! is_num "$v"; then bad="$bad $2=missing"; return; fi
  case "$3" in
    le) num_le "$v" "$4" || bad="$bad $2=$v>$4" ;;
    ge) num_ge "$v" "$4" || bad="$bad $2=$v<$4" ;;
    eq) [ "$v" = "$4" ] || bad="$bad $2=$v!=$4" ;;
  esac
  good="$good $2=$v"
}

# conclude CHECK: pass or fail from $bad, after a series of expect calls.
conclude() {
  if [ -n "$bad" ]; then record "$1" fail "out of bounds:$bad"; else record "$1" pass "within bounds:$good"; fi
}

models_ok() { "$CURL" -fsS --max-time 5 "$engine_url/v1/models" 2>/dev/null | grep -q '"id"'; }

fit_tier() {
  [ -f "$FIT_SH" ] || return 0
  sh "$FIT_SH" --json 2>/dev/null | sed -n '1s/.*"tier": *"\([a-z]*\)".*/\1/p'
}

fmt_gb() {
  case "$1" in
    ''|*[!0-9]*) printf '?' ;;
    *) awk -v b="$1" 'BEGIN { r = sprintf("%.1f", b / 1073741824); sub(/\.0$/, "", r); printf "%s", r }' ;;
  esac
}

# limit_unset CHECK VALUE: in a real run, an empty limit records a failure and returns 0.
limit_unset() {
  if [ "$dry_run" -eq 1 ] || [ -n "$2" ]; then return 1; fi
  record "$1" fail "limit not set in the spec; the check cannot pass until it is"
}
# scope_reason CHECK: what the release leaves out, why, and when it comes.
scope_reason() {
  case "$1" in
    G8) printf 'not in %s scope: the Metal engine refuses image attachments (HTTP 400), so the row (images in, structured output, batches of two) is not gated; image input comes in 0.9.11' "$SCOPE_RELEASE" ;;
    G17) printf 'not in %s scope: no macOS egress audit yet (ragon audit egress is the Windows one, strace is Linux), the installer skips it and says so; comes in 0.9.11' "$SCOPE_RELEASE" ;;
    *) printf 'not in %s scope' "$SCOPE_RELEASE" ;;
  esac
}

# boot_epoch: kern.boottime in seconds. macOS prints "{ sec = N, usec = M } <date>"; the match is
# anchored on "{ sec =", since an unanchored ".*sec = " also matches "usec = " and returns the
# microseconds (that read 1970-01-06 as the boot time and failed G1 on a good restart, 2026-12-13).
boot_epoch() { "$SYSCTL" -n kern.boottime 2>/dev/null | sed -n 's/^{ *sec = \([0-9][0-9]*\),.*/\1/p'; }

limit_note() { if [ -n "$1" ]; then printf 'limit %ss' "$1"; else printf 'limit not set in the spec'; fi; }

# --- Node-side checks -------------------------------------------------------------------
check_G1() {
  # Fresh install, restart with nobody logged in: daemon up, health within the limit, FileVault recorded.
  run G1 "$SYSCTL" -n hw.optional.arm64
  run G1 "$SYSCTL" -n hw.memsize
  run G1 "$LAUNCHCTL" print "system/$DAEMON_LABEL"
  run G1 "$FDESETUP" status
  run G1 "$STAT" -f %Su /dev/console
  if [ "$dry_run" -eq 1 ]; then
    if models_ok; then
      record G1 dry "the engine (stand-in) answers /v1/models at $engine_url; macOS probes listed, not run; health $(limit_note "$G1_HEALTH_LIMIT_S")"
    elif [ "$(fit_tier)" = "client" ]; then
      record G1 dry "no stand-in engine here (client-only host); engine probe skipped; macOS probes listed, not run; health $(limit_note "$G1_HEALTH_LIMIT_S")"
    else
      record G1 fail "no answer from $engine_url/v1/models"
    fi
    return
  fi
  local bad="" mem mem_gb arm console fv boot now floor="$GATE_MEMORY_GB" least="${GATE_MEMORY_GB}000000000" measured=""
  arm="$("$SYSCTL" -n hw.optional.arm64 2>/dev/null)"
  [ "$arm" = "1" ] || bad="$bad not-apple-silicon"
  mem="$("$SYSCTL" -n hw.memsize 2>/dev/null)"
  mem_gb="$(fmt_gb "$mem")"
  if [ "$stage" = "release12" ]; then
    # Compared in the unit that is printed, and printed whatever the row's result.
    floor="$RELEASE12_MEMORY_GB"; least=$((RELEASE12_MEMORY_GB * 1073741824))
    measured=" (${mem:-0} of $least bytes)"
    num_ge "${mem:-0}" "$least" && measured="; memory=${mem_gb}GB>=${floor}GB$measured"
  fi
  num_ge "${mem:-0}" "$least" || { bad="$bad memory=${mem_gb}GB<${floor}GB$measured"; measured=""; }
  "$LAUNCHCTL" print "system/$DAEMON_LABEL" >/dev/null 2>&1 || bad="$bad daemon-not-loaded"
  console="$("$STAT" -f %Su /dev/console 2>/dev/null)"
  [ "$console" = "root" ] || bad="$bad someone-logged-in"
  fv="$("$FDESETUP" status 2>/dev/null | head -n 1)"
  if [ -z "$G1_HEALTH_LIMIT_S" ]; then
    if [ -n "$bad" ]; then
      record G1 fail "${bad# }; limit not set in the spec; FileVault: $fv$measured"
    else
      limit_unset G1 "$G1_HEALTH_LIMIT_S"
    fi
    return
  fi
  boot="$(boot_epoch)"
  if [ -z "$boot" ]; then bad="$bad boot-time-unreadable"; record G1 fail "${bad# }; FileVault: $fv$measured"; return; fi
  while ! models_ok; do
    now="$(date +%s)"
    if [ $((now - boot)) -gt "$G1_HEALTH_LIMIT_S" ]; then bad="$bad no-health-within-${G1_HEALTH_LIMIT_S}s"; break; fi
    sleep 5
  done
  if [ -n "$bad" ]; then record G1 fail "${bad# }; FileVault: $fv$measured"; else record G1 pass "healthy $(( $(date +%s) - boot ))s after boot; FileVault: $fv$measured"; fi
}

check_G4() {
  # Keys: host_gap_ms, decode_byte_model_fraction, spec_equals_plain (1/0), repeat_identical (1/0).
  need_evidence G4 || return
  local bad="" good=""
  expect G4 host_gap_ms le "$M3_HOST_GAP_MS_MAX"
  expect G4 decode_byte_model_fraction ge "$M3_DECODE_BYTE_MODEL_FRACTION_MIN"
  expect G4 spec_equals_plain eq 1
  expect G4 repeat_identical eq 1
  conclude G4
}

check_G5() {
  # Keys: prefill_prompt_tokens, prefill_tokens_per_s, gb10_prefill_tokens_per_s (both recorded, no pass line).
  need_evidence G5 || return
  local bad="" good=""
  expect G5 prefill_prompt_tokens ge "$M4_PREFILL_PROMPT_TOKENS_MIN"
  expect G5 prefill_tokens_per_s ge 0
  expect G5 gb10_prefill_tokens_per_s ge 0
  conclude G5
}

check_G6() {
  # The engine's L3 gate on the release candidate (spec §5: the node gate checks it was run).
  # Keys: candidate, top1_flips, max_flip_gap_nats, top5_agreement, mean_kl_nats,
  # kl_grows_with_position (1/0), ppl_ratio, acceptance_within_spread (1/0).
  need_evidence G6 || return
  local bad="" good="" c
  c="$(ev G6 candidate)"
  if [ -z "$candidate" ] || [ "$c" != "$candidate" ]; then bad="$bad candidate=${c:-missing}!=${candidate:-<--candidate not given>}"; fi
  expect G6 top1_flips le "$L3_TOP1_FLIPS_MAX"
  expect G6 max_flip_gap_nats le "$L3_FLIP_GAP_NATS_MAX"
  expect G6 top5_agreement ge "$L3_TOP5_AGREEMENT_MIN"
  expect G6 mean_kl_nats le "$L3_MEAN_KL_NATS_MAX"
  expect G6 kl_grows_with_position eq 0
  expect G6 ppl_ratio ge "$L3_PPL_RATIO_MIN"
  expect G6 ppl_ratio le "$L3_PPL_RATIO_MAX"
  expect G6 acceptance_within_spread eq 1
  conclude G6
}

check_G8() {
  # Keys: server_tests_pass (1/0): the engine's tests/server, vision and structured output, --batch-check at two.
  need_evidence G8 || return
  local bad="" good=""
  expect G8 server_tests_pass eq 1
  conclude G8
}

check_G15() {
  # Keys: engine_killed, desktop_responsive, others_killed (0), memory_returned, restart_ok, memory_growth_gb.
  need_evidence G15 || return
  local bad="" good=""
  expect G15 engine_killed eq 1
  expect G15 desktop_responsive eq 1
  expect G15 others_killed eq 0
  expect G15 memory_returned eq 1
  expect G15 restart_ok eq 1
  expect G15 memory_growth_gb le "$M5_MEMORY_GROWTH_GB_MAX"
  conclude G15
}

check_G16() {
  # Kill the engine at work (run here); the power cut is evidence. G16.env keys: power_cut_back (1/0), filevault.
  local pid power_cut="power cut from ${evidence_dir:-<evidence dir>}/G16.env"
  if node_gate_power_cut_deferred; then power_cut="power cut deferred to $NODE_GATE_SHORT_DEFERRED"; fi
  run G16 "kill -9 \$($ENGINE_PID_CMD)  # then wait for /v1/models"
  if [ "$dry_run" -eq 1 ]; then
    record G16 dry "kill and restart listed, restart $(limit_note "$G16_RESTART_LIMIT_S"); $power_cut"
    return
  fi
  limit_unset G16 "$G16_RESTART_LIMIT_S" && return
  if ! node_gate_power_cut_deferred; then need_evidence G16 || return; fi
  pid="$($ENGINE_PID_CMD | head -n 1)"
  if [ -z "$pid" ]; then record G16 fail "no engine pid from: $ENGINE_PID_CMD"; return; fi
  kill -9 "$pid"
  local start new=""; start="$(date +%s)"
  # Back means a NEW engine answers: the killed process gone and another pid serving, never the
  # old one still answering in the moment after the kill.
  while kill -0 "$pid" 2>/dev/null; do
    if [ $(( $(date +%s) - start )) -gt "$G16_RESTART_LIMIT_S" ]; then record G16 fail "engine pid $pid still alive ${G16_RESTART_LIMIT_S}s after kill -9"; return; fi
    sleep 1
  done
  while :; do
    if models_ok; then
      new="$($ENGINE_PID_CMD 2>/dev/null | head -n 1)"
      [ -n "$new" ] && [ "$new" != "$pid" ] && break
    fi
    if [ $(( $(date +%s) - start )) -gt "$G16_RESTART_LIMIT_S" ]; then record G16 fail "engine not back within ${G16_RESTART_LIMIT_S}s"; return; fi
    sleep 2
  done
  local bad="" good=""
  good=" restart=$(( $(date +%s) - start ))s pid=$pid->$new"
  if node_gate_power_cut_deferred; then
    good="$good $power_cut"
  else
    expect G16 power_cut_back eq 1
    good="$good filevault=$(ev G16 filevault)"
  fi
  conclude G16
}

check_G17() {
  run G17 "$RAGON" audit egress
  if [ "$dry_run" -eq 1 ]; then record G17 dry "ragon audit egress listed (exit 0 required; /airgapped on blocks mDNSResponder and host sockets)"; return; fi
  if "$RAGON" audit egress > "$work/G17.log" 2>&1; then
    record G17 pass "audit egress exit 0"
  else
    record G17 fail "audit egress exit $?: $(tail -n 1 "$work/G17.log")"
  fi
}

# The process that listens on the engine's port, its executable and the resolved engine folder:
# identity, not a name search, so another ragon-serve (a stray, the old engine) never stands in.
engine_listener() { "$LSOF" -nP "-iTCP:${engine_url##*:}" -sTCP:LISTEN -Fp 2>/dev/null | sed -n 's/^p//p' | head -n 1; }
engine_exe_of() { "$PS" -o comm= -p "$1" 2>/dev/null | sed 's/^ *//' | head -n 1; }
engine_dir_real() { (cd -P "$ENGINE_LINK" 2>/dev/null && pwd); }
file_sum() { $SHASUM "$1" 2>/dev/null | awk '{print $1}'; }

# One snapshot of the node: link, engine folder, ragon sum, listener pid and its executable.
g18_snapshot() {
  g_link="$(readlink "$ENGINE_LINK" 2>/dev/null || true)"
  g_sum="$(file_sum "$NODE_RAGON")"
  g_pid="$(engine_listener)"
  g_exe=""; [ -n "$g_pid" ] && g_exe="$(engine_exe_of "$g_pid")"
  g_want="$(engine_dir_real)/bin/ragon-serve"
}

# The update tests that need root, in a true administrator session: sets g18_tests, or records the
# failure and returns 1. The runner asks for the rights itself; nothing handed in stands for them.
g18_admin_tests() {
  local out="$work/G18.admin.log" rights tests sum why code
  g18_tests=""
  if [ -z "${G18_TEST_BIN:-}" ]; then record G18 fail "G18_TEST_BIN is not set: the Mac update tests need the launcher's test binary and an administrator at the terminal"; return 1; fi
  "$here/mac_update_tests.sh" --test-bin "$G18_TEST_BIN" > "$out" 2>&1; code=$?
  if [ "$code" -ne 0 ]; then
    why="$(sed -n 's/^refused=//p; s/^failed=//p' "$out" | tail -n 1)"
    if [ "$code" -eq 3 ]; then why="the Mac update run does not count: ${why:-no reason given}"; fi
    record G18 fail "${why:-the Mac update tests did not run (exit $code)}"; return 1
  fi
  rights="$(sed -n 's/^rights=//p' "$out" | tail -n 1)"
  tests="$(sed -n 's/^tests=//p' "$out" | tail -n 1)"
  sum="$(sed -n 's/^test_bin_sha256=//p' "$out" | tail -n 1)"
  if [ -z "$rights" ] || [ -z "$tests" ]; then record G18 fail "the Mac update run does not count: it does not say how the administrator rights were obtained"; return 1; fi
  g18_tests=" update_tests=$tests test_bin_sha256=$sum administrator_rights=$rights"
}

check_G18() {
  # The update tests as a real administrator (G18_TEST_BIN), then `ragon update` over the running
  # node, then a release that really fails (G18_FAIL_CMD).
  if [ "$dry_run" -eq 1 ]; then planned G18 "scripts/mac_update_tests.sh --test-bin <G18_TEST_BIN: the launcher test binary> (an administrator gives the rights at the terminal)"; planned G18 "$RAGON update"; planned G18 "${G18_FAIL_CMD:-<G18_FAIL_CMD: an update to a release whose engine does not serve>}"; record G18 dry "ragon update, then a failing release, listed; each step checks the engine link, the node's ragon, and the process listening on the port"; return; fi
  if [ -z "${G18_FAIL_CMD:-}" ]; then record G18 fail "G18_FAIL_CMD is not set: the rollback needs a real failing release, not a flag"; return; fi
  local g18_tests
  g18_admin_tests || return
  local g_link g_sum g_pid g_exe g_want
  local b_link b_sum b_pid
  g18_snapshot; b_link="$g_link"; b_sum="$g_sum"; b_pid="$g_pid"
  if ! "$RAGON" update > "$work/G18.log" 2>&1; then record G18 fail "ragon update exit $?: $(tail -n 1 "$work/G18.log")"; return; fi
  models_ok || { record G18 fail "no /v1/models after the update"; return; }
  g18_snapshot
  local a_link="$g_link" a_sum="$g_sum" a_pid="$g_pid"
  # The update must move the node itself: link, ragon, and a NEW process that listens and runs the
  # new engine. An old engine still answering after a client-only update is a failure.
  if [ -z "$a_link" ] || [ "$a_link" = "$b_link" ]; then record G18 fail "the engine link $ENGINE_LINK is still ${a_link:-missing} after the update: the node was not updated"; return; fi
  if [ -z "$a_sum" ] || [ "$a_sum" = "$b_sum" ]; then record G18 fail "the node's ragon $NODE_RAGON did not change: the node was not updated"; return; fi
  if [ -z "$a_pid" ] || [ "$a_pid" = "$b_pid" ]; then record G18 fail "no new process listens on the port after the update (pid ${a_pid:-none}, before ${b_pid:-none}): the daemon was not restarted"; return; fi
  if [ "$g_exe" != "$g_want" ]; then record G18 fail "the listener $a_pid runs ${g_exe:-nothing}, not the new engine $g_want"; return; fi
  # The forced failure: a release whose engine never serves must exit non-zero, say it rolled back,
  # and leave the updated node as it was, serving.
  local out="$work/G18.fail.log"
  if sh -c "$G18_FAIL_CMD" > "$out" 2>&1; then record G18 fail "the failing release was accepted: $G18_FAIL_CMD exited 0"; return; fi
  grep -qi 'rolled back' "$out" || { record G18 fail "the failing release did not report a rollback: $(tail -n 1 "$out")"; return; }
  g18_snapshot
  if [ "$g_link" != "$a_link" ]; then record G18 fail "after the failed release the engine link is $g_link, not $a_link"; return; fi
  if [ "$g_sum" != "$a_sum" ]; then record G18 fail "after the failed release the node's ragon is not the one that was running"; return; fi
  models_ok || { record G18 fail "no /v1/models after the rollback"; return; }
  if [ -z "$g_pid" ] || [ "$g_exe" != "$g_want" ]; then record G18 fail "after the rollback the listener runs ${g_exe:-nothing}, not $g_want"; return; fi
  local bad="" good=""
  good=" engine=$b_link->$a_link pid=$b_pid->$a_pid rollback=ok$g18_tests"
  conclude G18
}

check_G19() {
  # Keys: soak_hours, restarts (0), thermal_minutes, step_drift_reported (1/0), thermal_state.
  need_evidence G19 || return
  local bad="" good=""
  expect G19 soak_hours ge "$M7_SOAK_HOURS"
  expect G19 restarts eq 0
  expect G19 thermal_minutes ge "$M7_THERMAL_MINUTES"
  expect G19 step_drift_reported eq 1
  conclude G19
}

check_G20() {
  # A SWE-bench night served by the Mac and run by a GB10. Keys: mcnemar_p, mac_resolved, gb10_resolved.
  need_evidence G20 || return
  local p mac gb10
  p="$(ev G20 mcnemar_p)"; mac="$(ev G20 mac_resolved)"; gb10="$(ev G20 gb10_resolved)"
  if ! is_num "$p" || ! is_num "$mac" || ! is_num "$gb10"; then record G20 fail "mcnemar_p, mac_resolved or gb10_resolved missing"; return; fi
  if num_ge "$mac" "$gb10" || num_ge "$p" "$G20_MCNEMAR_ALPHA"; then
    record G20 pass "mac $mac, gb10 $gb10, McNemar p=$p (alpha $G20_MCNEMAR_ALPHA)"
  else
    record G20 fail "significant loss: mac $mac < gb10 $gb10, McNemar p=$p < $G20_MCNEMAR_ALPHA"
  fi
}

# --- Client-side checks: merged from the twin's lines (G<n> TAB status TAB reason TAB os) ---
merge_client() {
  local check="$1" lines statuses oses
  lines="$(awk -F'\t' -v c="$check" '$1 == c' "$work/client.tsv")"
  if [ -z "$lines" ]; then record "$check" fail "no result from the client twin"; return; fi
  statuses="$(printf '%s\n' "$lines" | awk -F'\t' '{ print $2 }' | sort -u | tr '\n' ' ')"
  oses="$(printf '%s\n' "$lines" | awk -F'\t' '{ print $4 }' | sort -u | tr '\n' ' ')"
  local detail; detail="$(printf '%s\n' "$lines" | awk -F'\t' '{ printf "%s[%s] %s", sep, $4, $3; sep = "; " }')"
  if [ "$check" = "G7" ] && [ "$dry_run" -eq 0 ] && [ -z "$G7_TURN_LIMIT_S" ]; then
    record G7 fail "limit not set in the spec (G7, set after M3); $detail"; return
  fi
  case " $statuses" in
    *" fail "*) record "$check" fail "$detail"; return ;;
    *" skip "*) record "$check" fail "a client skipped: $detail"; return ;;
  esac
  if [ "$check" = "G2" ]; then
    local missing="" want
    for want in linux windows macos; do in_list "$want" "$oses" || missing="$missing $want"; done
    if [ -n "$missing" ]; then
      if [ "$dry_run" -eq 1 ]; then record G2 dry "clients missing:$missing; $detail"; else record G2 fail "clients missing:$missing; $detail"; fi
      return
    fi
  fi
  case " $statuses" in
    *" dry "*) record "$check" dry "$detail" ;;
    *) record "$check" pass "$detail" ;;
  esac
}

# --- Run ---------------------------------------------------------------------------------
: > "$work/client.tsv"
if [ -n "$client_results" ]; then
  for f in $client_results; do
    if [ -f "$f" ]; then grep -E '^G[0-9]+	' "$f" >> "$work/client.tsv"; else echo "mac_node_gate: no client results file $f" >&2; fi
  done
elif [ "$dry_run" -eq 1 ]; then
  # No clients handed in: run the twin here, dry, so the report still has every row.
  bash "$CLIENT_TWIN" --dry-run --node "${RAGON_GATE_NODE:-<node>}" >> "$work/client.tsv" 2>/dev/null \
    || echo "mac_node_gate: the client twin failed in its dry run" >&2
fi

for check in $ALL_CHECKS; do
  if node_gate_short_defers "$check"; then
    record "$check" deferred "$NODE_GATE_SHORT_DEFERRED"
    continue
  fi
  if in_list "$check" "$SCOPE_CHECKS"; then
    record "$check" scope "$(scope_reason "$check")"
    continue
  fi
  if [ "$stage" = "preview" ] && in_list "$check" "$ENGINE_CHECKS"; then
    record "$check" skip "S3 preview staging (spec §9): needs the Metal engine; the 1.0 cut (--stage full) waits for it"
    continue
  fi
  if in_list "$check" "$CLIENT_CHECKS"; then merge_client "$check"; continue; fi
  "check_$check"
done
if [ "$stage" = release12 ]; then node_gate_answer; fi

# --- Report ------------------------------------------------------------------------------
failed=0
{
  echo "# Mac node gate: $stamp"
  echo
  if [ "$dry_run" -eq 1 ]; then echo "**DRY RUN: nothing was changed; this is not a gate result.**"; echo; fi
  echo "- stage: $stage$( [ "$stage" = preview ] && echo ' (S3: stand-in engine; G4-G8, G15, G19, G20 wait for the Metal engine)')"
  if [ -n "$SCOPE_CHECKS" ]; then echo "- not in $SCOPE_RELEASE scope (recorded, not run, not a failure): $SCOPE_CHECKS"; fi
  echo "- host: $os; engine: $engine_url; candidate: ${candidate:-not given}"
  echo "- evidence: ${evidence_dir:-none}; client results: ${client_results:-<twin run here, dry>}"
  echo
  echo "| # | Result | Detail |"
  echo "|---|---|---|"
  while IFS='	' read -r g status reason; do
    echo "| $g | $status | $reason |"
  done < "$rows"
  echo
  echo "## Thresholds"
  echo
  grep -E '^(GATE|M[0-9]|L3|G[0-9]+)_[A-Z0-9_]+=' "$0" | sed 's/^\([^ #]*\).*/- \1/'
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
      pass|scope) ;;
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
echo "mac_node_gate: $verdict: $summary"
echo "mac_node_gate: report $report"
exit "$failed"
