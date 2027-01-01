#!/bin/sh
# Ragon fit check for macOS and Linux (specs/DREAMFERENCE_FIT_CARD.md, sections 3, 5.2, 6).
#
#   sh fit.sh            the answer in words
#   sh fit.sh --json     the same facts as one JSON object (for scripts and the installer)
#
# Needs nothing installed (POSIX sh, awk, sed, grep, df) and makes no network request.
# It never reads a host name, user name, serial number, network interface, MAC or IP address,
# and prints no path or volume name. Every fact has one probe function; when RAGON_FIT_FIXTURES
# names a directory the probe reads <dir>/<fact> there instead of the machine (the test seam).
# An unknown fact never raises the tier.
#
# The release table sits between the two marker lines below, one record per line:
# the line with "rules", the lines that start {"id" (families) and {"family" (rows).
# In a "value"/"kind" cell the value comes first. The release job replaces the text between
# the markers with release/fit-table.json in that layout.

FIT_TABLE='
# --- fit-table begin ---
{"schema": 1, "release": "0.9.10",
"rules": {"nominal_sizes_gb": [16, 24, 32, 36, 48, 64, 96, 128, 192, 256], "below_fraction": 0.85, "tiers": [{"min_gb": 128, "tier": "full"}, {"min_gb": 64, "tier": "entry"}, {"min_gb": 0, "tier": "client"}], "disk_needed_gb": 0},
"families": [
{"id": "nvidia-gb10", "match": {"os": "linux", "gpu_pci": "10de:2e12", "gpu_name": "GB10"}, "engine": true},
{"id": "apple-m5", "match": {"os": "macos", "cpu_brand_re": "^Apple M([5-9]|[1-9][0-9])"}, "engine": true, "min_os": "27.2", "speed": "full", "warn_memory_gb": 48},
{"id": "apple-silicon", "match": {"os": "macos", "cpu_brand_re": "^Apple M[234]([^0-9]|$)"}, "engine": true, "min_os": "27.2", "speed": "slower", "min_memory_gb": 48, "warn_memory_gb": 48},
{"id": "apple-m1", "match": {"os": "macos", "cpu_brand_re": "^Apple M1"}, "engine": false, "reason": "needs_m2"},
{"id": "amd-gfx1151", "match": {"cpu_brand_re": "Ryzen AI Max\\+? 395"}, "engine": true}
],
"rows": [
{"family": "nvidia-gb10", "memory_gb": 128, "os": "linux", "tier": "full", "read_tps": {"value": 2190, "kind": "M"}, "conversations": {"value": 10, "kind": "M"}, "compare": {"date": "2026-11-30"}},
{"family": "apple-m5", "memory_gb": 128, "os": "macos", "tier": "full", "read_tps": {"value": 934, "kind": "M"}, "write_tps": {"value": 80.6, "kind": "M"}, "first_token_2k_s": {"value": 2.42, "kind": "M"}, "conversations": {"value": 4, "kind": "E"}, "compare": {"date": "2026-11-30"}},
{"family": "apple-m5", "memory_gb": 64, "os": "macos", "tier": "entry", "read_tps": {"value": 434, "kind": "M"}, "write_tps": {"value": 45.6, "kind": "M"}, "conversations": {"value": 2, "kind": "E"}, "compare": {"date": "2026-11"}},
{"family": "amd-gfx1151", "memory_gb": 128, "os": "linux", "tier": "full", "read_tps": {"value": 460, "kind": "M"}, "write_tps": {"value": 38.1, "kind": "M"}, "first_token_2k_s": {"value": 3.93, "kind": "M"}, "conversations": {"value": 3, "kind": "E"}},
{"family": "amd-gfx1151", "memory_gb": 64, "os": "linux", "tier": "entry"}
]}
# --- fit-table end ---
'

PROBE_SECONDS=5
MIDDOT='·'

# -- the one test seam and the portable timeout -------------------------------------------

fixtures() { [ -n "${RAGON_FIT_FIXTURES:-}" ]; }

fx() { # print the fixture of one fact, nothing when there is none
    if [ -f "$RAGON_FIT_FIXTURES/$1" ]; then cat "$RAGON_FIT_FIXTURES/$1"; fi
}

fit_run() { # run an external command, give up after PROBE_SECONDS (macOS has no timeout)
    "$@" 2>/dev/null &
    run_pid=$!
    (sleep "$PROBE_SECONDS"; kill "$run_pid") >/dev/null 2>&1 &
    kill_pid=$!
    wait "$run_pid" >/dev/null 2>&1
    kill "$kill_pid" >/dev/null 2>&1
    return 0
}

# -- one probe per fact -------------------------------------------------------------------

probe_os() { # macos | linux | other
    if fixtures; then raw=$(fx uname_s); else raw=$(fit_run uname -s); fi
    case "$raw" in
        Darwin*) echo macos ;;
        Linux*)  echo linux ;;
        *)       echo other ;;
    esac
}

probe_os_version() { # "26.2" on macOS, "<name> <version>" on Linux
    if [ "$OS" = macos ]; then
        if fixtures; then fx sw_vers; else fit_run sw_vers -productVersion; fi | head -1
    else
        if fixtures; then rel=$(fx os_release); else rel=$(if [ -r /etc/os-release ]; then cat /etc/os-release; fi); fi
        name=$(printf '%s\n' "$rel" | sed -n 's/^NAME="*\([^"]*\)"*$/\1/p' | head -1)
        ver=$(printf '%s\n' "$rel" | sed -n 's/^VERSION_ID="*\([^"]*\)"*$/\1/p' | head -1)
        echo "$name $ver" | sed 's/^ *//; s/ *$//'
    fi
}

probe_cpu() { # the processor's brand string
    if [ "$OS" = macos ]; then
        if fixtures; then fx cpu_brand; else fit_run sysctl -n machdep.cpu.brand_string; fi | head -1
    else
        if fixtures; then info=$(fx cpuinfo); else info=$(if [ -r /proc/cpuinfo ]; then cat /proc/cpuinfo; fi); fi
        cpu=$(printf '%s\n' "$info" | sed -n 's/^model name[ 	]*: *//p' | head -1)
        if [ -z "$cpu" ]; then
            if fixtures; then info=$(fx lscpu); else info=$(fit_run lscpu); fi
            cpu=$(printf '%s\n' "$info" | sed -n 's/^Model name: *//p' | head -1)
        fi
        printf '%s\n' "$cpu"
    fi
}

probe_gpu_name() { # Linux: nvidia-smi's name when present
    if [ "$OS" != linux ]; then return 0; fi
    if fixtures; then fx gpu_name; else
        if command -v nvidia-smi >/dev/null 2>&1; then
            fit_run nvidia-smi --query-gpu=name --format=csv,noheader
        fi
    fi | head -1
}

probe_pci() { # Linux: vendor:device of every PCI device, as in install.sh
    if [ "$OS" != linux ]; then return 0; fi
    if fixtures; then fx pci_devices; return 0; fi
    for d in /sys/bus/pci/devices/*; do
        if [ -r "$d/vendor" ] && [ -r "$d/device" ]; then
            v=$(cat "$d/vendor"); i=$(cat "$d/device")
            printf '%s:%s\n' "${v#0x}" "${i#0x}"
        fi
    done
}

probe_gpu_cores() { # macOS: gpu-core-count of the GPU accelerator class only
    if [ "$OS" != macos ]; then return 0; fi
    if fixtures; then fx ioreg_agx; else fit_run ioreg -rc AGXAccelerator; fi |
        sed -n 's/.*"gpu-core-count" *= *\([0-9][0-9]*\).*/\1/p' | head -1
}

probe_strix_vram_bytes() { # BIOS carve-out of the integrated GPU only
    [ "$OS" = linux ] || return 0
    if [ -z "$STRIX_PCI" ]; then
        printf '%s\n' "$CPU" | grep -Eiq 'Ryzen AI Max' || return 0
    fi
    if fixtures; then fx vram; return 0; fi
    for d in /sys/bus/pci/devices/*; do
        [ -r "$d/vendor" ] && [ -r "$d/device" ] || continue
        [ "$(cat "$d/vendor"):$(cat "$d/device")" = 0x1002:0x1586 ] || continue
        if [ -r "$d/mem_info_vram_total" ]; then cat "$d/mem_info_vram_total"; fi
        return 0
    done
}

probe_memory_bytes() { # nominal memory as honestly as the platform allows (spec 3.3)
    if [ "$OS" = macos ]; then
        if fixtures; then fx memsize; else fit_run sysctl -n hw.memsize; fi | head -1
    else
        if fixtures; then info=$(fx meminfo); else info=$(if [ -r /proc/meminfo ]; then cat /proc/meminfo; fi); fi
        kb=$(printf '%s\n' "$info" | sed -n 's/^MemTotal: *\([0-9][0-9]*\).*/\1/p' | head -1)
        [ -n "$kb" ] || return 0
        # amdgpu on the Ryzen AI Max: the BIOS carve-out for the GPU is missing from MemTotal
        awk -v kb="$kb" -v v="${STRIX_VRAM:-0}" 'BEGIN { printf "%.0f\n", kb * 1024 + v }'
    fi
}

probe_disk_free_gb() { # free space of the volume of the home folder, in whole GB
    if fixtures; then out=$(fx df); else out=$(fit_run df -Pk "${HOME:-/}"); fi
    printf '%s\n' "$out" | awk 'NR > 1 && NF >= 4 { v = $(NF - 2) } END { if (v != "") printf "%d\n", v / 1048576 }'
}

# -- the table reader (no jq) ---------------------------------------------------------------

table_text() {
    if fixtures && [ -f "$RAGON_FIT_FIXTURES/fit-table.json" ]; then cat "$RAGON_FIT_FIXTURES/fit-table.json"
    else printf '%s\n' "$FIT_TABLE"; fi
}

jstr() { # jstr KEY LINE: a string value
    printf '%s\n' "$2" | sed -n 's/.*"'"$1"'": *"\([^"]*\)".*/\1/p' | head -1
}
jnum() { # jnum KEY LINE: a number value
    printf '%s\n' "$2" | sed -n 's/.*"'"$1"'": *\([0-9][0-9.]*\).*/\1/p' | head -1
}
jbool() { # jbool KEY LINE: true or false
    printf '%s\n' "$2" | sed -n 's/.*"'"$1"'": *\([tf][a-z]*\).*/\1/p' | head -1
}
jcell() { # jcell KEY LINE: "value kind" of a {"value": V, "kind": "K"} cell, empty when unknown
    printf '%s\n' "$2" | sed -n 's/.*"'"$1"'": *{"value": *\([0-9][0-9.]*\), *"kind": *"\([A-Z]\)".*/\1 \2/p' | head -1
}

load_table() {
    TABLE=$(table_text | grep -v '^#')
    RULES=$(printf '%s\n' "$TABLE" | grep '"rules"' | head -1)
    FAMILIES=$(printf '%s\n' "$TABLE" | grep '^{"id"')
    ROWS=$(printf '%s\n' "$TABLE" | grep '^{"family"')
    RELEASE=$(jstr release "$(printf '%s\n' "$TABLE" | head -3 | tr '\n' ' ')")
    SIZES=$(printf '%s\n' "$RULES" | sed -n 's/.*"nominal_sizes_gb": *\[\([^]]*\)\].*/\1/p' | tr -d ',')
    BELOW=$(jnum below_fraction "$RULES")
    DISK_NEEDED=$(jnum disk_needed_gb "$RULES")
    TIERS=$(printf '%s\n' "$RULES" | grep -o '"min_gb": *[0-9]*, *"tier": *"[a-z]*"' | sed 's/min_gb//; s/tier//; s/[^0-9a-z ]//g')
    [ -n "$BELOW" ] || BELOW=0.85
    [ -n "$DISK_NEEDED" ] || DISK_NEEDED=0
}

# A Mac of a family's warn_memory_gb is a node with this warning; install.sh prints the same words
# (a test keeps them equal).
MAC_TIGHT_WARNING="This Mac has 48 GB of memory: the model fits, but there is little room for a long conversation."

# -- the rule -----------------------------------------------------------------------------

nominal_gb() { # bytes -> smallest nominal size that is at least the bytes; one step down under 85 %
    [ -n "$1" ] || { echo 0; return; }
    awk -v b="$1" -v sizes="$SIZES" -v f="$BELOW" 'BEGIN {
        n = split(sizes, s, " "); g = b / 1073741824; prev = 0
        for (i = 1; i <= n; i++) {
            if (s[i] + 0 >= g) { if (g < f * s[i]) print prev; else print s[i]; exit }
            prev = s[i]
        }
        print s[n]
    }'
}

tier_for_gb() { # first tier whose min_gb the nominal size reaches
    printf '%s\n' "$TIERS" | awk -v g="$1" '$1 + 0 <= g + 0 { print $2; exit }'
}

version_ge() { # version_ge A B: dotted version A is at least B
    awk -v a="$1" -v b="$2" 'BEGIN {
        split(a, x, "."); split(b, y, ".")
        if (x[1] + 0 != y[1] + 0) exit !(x[1] + 0 > y[1] + 0)
        exit !(x[2] + 0 >= y[2] + 0)
    }'
}

family_of() { # first family whose match block fits this machine; sets FAM (a table line)
    FAM=
    old_ifs=$IFS
    IFS='
'
    for line in $FAMILIES; do
        IFS=$old_ifs
        f_os=$(jstr os "$line")
        if [ -n "$f_os" ] && [ "$f_os" != "$OS" ]; then continue; fi
        f_pci=$(jstr gpu_pci "$line"); f_gpu=$(jstr gpu_name "$line")
        if [ -n "$f_pci" ] || [ -n "$f_gpu" ]; then
            hit=
            if [ -n "$f_pci" ] && printf '%s\n' "$PCI" | grep -qi "^$f_pci\$"; then hit=1; fi
            if [ -n "$f_gpu" ] && printf '%s\n' "$GPU_NAME" | grep -qiw "$f_gpu"; then hit=1; fi
            [ -n "$hit" ] || continue
        fi
        f_re=$(jstr cpu_brand_re "$line" | sed 's/\\\\/\\/g')
        if [ -n "$STRIX_PCI" ] && [ "$(jstr id "$line")" = amd-gfx1151 ]; then
            FAM=$line
            break
        fi
        if [ -n "$f_re" ]; then
            printf '%s\n' "$CPU" | grep -Eiq "$f_re" || continue
        fi
        FAM=$line
        break
    done
    IFS=$old_ifs
}

find_row() { # the row for this family and nominal memory; sets ROW
    ROW=
    fam_id=$(jstr id "$FAM")
    old_ifs=$IFS
    IFS='
'
    for line in $ROWS; do
        IFS=$old_ifs
        [ "$(jstr family "$line")" = "$fam_id" ] || continue
        [ "$(jnum memory_gb "$line")" = "$MEM_GB" ] || continue
        r_os=$(jstr os "$line")
        case "$r_os" in
            ""|any|"$OS") ;;
            *) continue ;;
        esac
        ROW=$line
        break
    done
    IFS=$old_ifs
}

decide() { # sets TIER, REASON, and ROW
    TIER=client; REASON=; ROW=; SPEED=; MEM_FLOOR=; TIGHT=0
    mem_tier=client
    if [ "$MEM_GB" -gt 0 ]; then mem_tier=$(tier_for_gb "$MEM_GB"); fi
    family_of
    if [ -z "$FAM" ]; then
        case "$CPU" in
            Apple\ M*) REASON=fc.client_chip_generation ;;
            *)         REASON=fc.client_chip ;;
        esac
        return 0
    fi
    if [ "$(jbool engine "$FAM")" != true ]; then
        REASON=fc.client_chip
        case "$(jstr reason "$FAM")" in
            chip_generation) REASON=fc.client_chip_generation ;;
            needs_m2)        REASON=fc.client_chip_m2 ;; # Apple M1 is client only
        esac
        return 0
    fi
    # the size a family takes with the little-room warning (48 GB on a Mac) is an entry node
    warn_gb=$(jnum warn_memory_gb "$FAM")
    if [ -n "$warn_gb" ] && [ "$MEM_GB" = "$warn_gb" ]; then
        mem_tier=entry; MEM_TIER=entry
        TIGHT=1
    fi
    # a family with a memory floor (older Apple silicon, 48 GB for the full context): a Mac with a
    # known size below it is refused with the floor as the reason, whatever the macOS version; at or
    # above it the ordinary tiers apply, the same as for every other Apple family
    floor=$(jnum min_memory_gb "$FAM")
    below_floor=0
    if [ -n "$floor" ] && [ -n "$MEM_BYTES" ] && [ "$MEM_GB" -lt "$floor" ]; then
        below_floor=1
        MEM_TIER=client
    fi
    # the engine needs 60 GB of the memory reserved for the GPU, which a 64 GB Linux machine cannot
    # spare (install.sh refuses it); the table's 64 GB tier is for the other platforms
    if [ "$OS" = linux ] && [ "$(jstr id "$FAM")" = amd-gfx1151 ] && [ "$MEM_GB" -lt 96 ]; then
        mem_tier=client; MEM_TIER=client
    fi
    min_os=$(jstr min_os "$FAM")
    if [ -n "$min_os" ]; then
        if [ -z "$OS_VER" ] || ! version_ge "$OS_VER" "$min_os"; then
            REASON=fc.client_os
            MIN_OS=$min_os
            return 0
        fi
    fi
    SPEED=$(jstr speed "$FAM")
    if [ "$below_floor" = 1 ]; then
        REASON=fc.client_memory
        MEM_FLOOR=$floor
        return 0
    fi
    if [ "$mem_tier" = client ] || [ -z "$mem_tier" ]; then
        REASON=fc.client_memory
        if [ -z "$MEM_BYTES" ]; then REASON=fc.client_memory_unknown; fi
        return 0
    fi
    TIER=$mem_tier
    REASON=fc.$mem_tier
    if [ "$TIGHT" = 1 ]; then REASON=fc.entry_48; fi
    find_row
}

# -- output -------------------------------------------------------------------------------

json_str() { printf '%s' "$1" | sed 's/[^A-Za-z0-9 ._+()-]//g'; }

json_cell() { # "value kind" -> {"value": V, "kind": "K"} or null
    if [ -z "$1" ]; then printf 'null'; return; fi
    set -- $1
    printf '{"value": %s, "kind": "%s"}' "$1" "$2"
}

print_json() {
    printf '{"schema": 1, "release": "%s", "tier": "%s", "reason_key": "%s",\n' "$RELEASE" "$TIER" "$REASON"
    printf ' "facts": {"os": "%s", "os_version": "%s", "chip": "%s", "gpu_cores": %s,\n' \
        "$OS" "$(json_str "$OS_VER")" "$(json_str "$CHIP")" "${GPU_CORES:-null}"
    printf '           "memory_gb": %s, "disk_free_gb": %s},\n' "${MEM_JSON:-null}" "${DISK_FREE:-null}"
    printf ' "expect": {"read_tps": %s, "write_tps": %s,\n' "$(json_cell "$E_READ")" "$(json_cell "$E_WRITE")"
    printf '            "first_token_2k_s": %s, "conversations": %s},\n' "$(json_cell "$E_FIRST")" "$(json_cell "$E_CONV")"
    if [ "$TIER" != client ] && [ -n "$SPEED" ]; then printf ' "speed": "%s",\n' "$SPEED"; fi
    if [ -n "$WARNING" ]; then printf ' "warning": "%s",\n' "$WARNING"; fi
    printf ' "next_key": "%s", "disk_needed_gb": %s, "disk_short_gb": %s}\n' "$NEXT_KEY" "$DISK_NEEDED" "$DISK_SHORT"
}

# The release embeds its model pins and the same checkpoint check the loader uses.
# Standalone fit checks still need only the shell tools, and older assets keep the full budget.
cached_disk_needed() {
    python3 -I - "$DISK_NEEDED" <<'PYTHON'
# --- cache-check begin ---
MODEL = None
# --- cache-check end ---
import json
import os
import sys
from pathlib import Path

if MODEL is None:
    sys.exit(1)

alias, repo, revision, target_bytes, headroom_bytes, assets = MODEL
home = Path.home()
config_path = os.getenv("DREAMFERENCE_CONFIG_PATH")
paths = [Path(config_path)] if config_path else [
    Path("dreamference.toml"), Path("dreamference.json"), home / ".config/dreamference/config.toml"
]
config = {}
for path in paths:
    if path.exists():
        if path.suffix == ".toml":
            import tomllib

            config = tomllib.loads(path.read_text())
        else:
            config = json.loads(path.read_text())
        break
if os.getenv("DREAMFERENCE_MODEL", config.get("model", alias)) not in (alias, repo):
    sys.exit(1)
if os.getenv("DREAMFERENCE_DRAFT_MODEL", config.get("draft_model")):
    sys.exit(1)

def whole_gb(size):
    return (size + 999_999_999) // 1_000_000_000

remaining = target_bytes + sum(size for _, _, size in assets)
# Match the signed fit table's first-install estimate before replacing it with the download budget.
if whole_gb(remaining + headroom_bytes) != int(sys.argv[1]):
    sys.exit(1)
hf_home = os.getenv("HF_HOME") or Path(os.getenv("XDG_CACHE_HOME") or home / ".cache") / "huggingface"
hub = Path(os.getenv("HF_HUB_CACHE") or os.getenv("HUGGINGFACE_HUB_CACHE")
           or Path(hf_home).expanduser() / "hub").expanduser()
if CheckpointFiles.is_complete(hub, repo, revision):
    remaining -= target_bytes
for asset_repo, pin, size in assets:
    blob = hub / ("models--" + asset_repo.replace("/", "--")) / "blobs" / pin
    # The downloader stores a blob at its SHA-256 name only after verification. A snapshot link
    # can be re-created offline. Incomplete files and short blobs don't earn a disk credit.
    if blob.is_file() and blob.stat().st_size == size:
        remaining -= size
# The update itself still needs the working room: the release, its packages and a new engine image.
print(whole_gb(remaining + headroom_bytes))
PYTHON
}

kind_word() { case "$1" in M) echo measured ;; E) echo estimated ;; *) echo "not measured yet" ;; esac; }

sentence() {
    noun="This machine"; noun_l="this machine"
    if [ "$OS" = macos ]; then noun="This Mac"; noun_l="this Mac"; fi
    case "$REASON" in
        fc.full)  echo "$noun runs Ragon as a full node." ;;
        fc.entry|fc.entry_48)
            if [ "$SPEED" = slower ]; then
                echo "$noun runs Ragon as an entry node, using the older Apple silicon mode."
            else
                echo "$noun runs Ragon as an entry node: the same speed per conversation as the 128 GB model, with fewer conversations at once."
            fi ;;
        fc.client_memory)
            lead="$(printf '%s' "$MEM_LABEL" | awk '{ print toupper(substr($0, 1, 1)) substr($0, 2) }') is not enough to hold the model with room to work"
            if [ -n "$MEM_FLOOR" ]; then
                echo "$lead: older Apple silicon needs at least $MEM_FLOOR GB for the full context. $noun can use Ragon as a client of a node."
            else
                echo "$lead; $noun_l can use Ragon as a client of a node."
            fi ;;
        fc.client_memory_unknown) echo "This machine's memory could not be read; for now it can use Ragon as a client of a node." ;;
        fc.client_os)
            have="its macOS version could not be read"
            if [ -n "$OS_VER" ]; then have="$noun_l has macOS $OS_VER"; fi
            after="After an update it can use Ragon as a client of a node."
            if [ "$MEM_TIER" = full ]; then after="After an update it runs Ragon as a full node."; fi
            if [ "$MEM_TIER" = entry ]; then after="After an update it runs Ragon as an entry node."; fi
            if [ "$TIGHT" = 1 ]; then after="After an update it runs Ragon as an entry node, with little room for a long conversation."; fi
            echo "The Mac engine needs macOS ${MIN_OS} or later; $have. $after" ;;
        fc.client_chip_m2) echo "A Mac node needs an Apple M2 or later chip; $noun_l can use Ragon as a client of a node." ;;
        fc.client_chip_generation) echo "Ragon has not yet been checked on this chip generation ($CHIP); for now it can use Ragon as a client of a node." ;;
        *) echo "Ragon's model server does not run on this chip yet; $noun_l can use Ragon as a client of a node." ;;
    esac
}

fmt_int() { awk -v v="$1" 'BEGIN { s = sprintf("%d", v + 0.5); out = ""; while (length(s) > 3) { out = "," substr(s, length(s) - 2) out; s = substr(s, 1, length(s) - 3) } print s out }'; }

print_text() {
    printf 'Ragon fit check (release %s)\n' "$RELEASE"
    line="  $CHIP"
    if [ -n "$GPU_CORES" ]; then line="$line, $GPU_CORES-core GPU"; fi
    line="$line $MIDDOT $MEM_LABEL"
    if [ -n "$OS_VER" ]; then
        if [ "$OS" = macos ]; then line="$line $MIDDOT macOS $OS_VER"; else line="$line $MIDDOT $OS_VER"; fi
    fi
    if [ -n "$DISK_FREE" ]; then line="$line $MIDDOT $DISK_FREE GB free"; fi
    printf '%s\n\n' "$line"
    case "$TIER" in
        full)  printf '  Tier: full node\n' ;;
        entry) printf '  Tier: entry node\n' ;;
        *)     printf '  Tier: client only\n' ;;
    esac
    printf '  %s\n\n' "$(sentence)"
    # An M5 or later (no memory floor) of 32 GB and more (below that the model does not fit):
    # install.sh --role node takes it with a note (MAC_CLIENT_NOTE), so the two give one answer.
    if [ "$OS" = macos ] && [ "$REASON" = fc.client_memory ] && [ -z "$MEM_FLOOR" ] && [ "$MEM_GB" -ge 32 ]; then
        printf '  This Mac can still be installed as a node by hand (install.sh --role node), for one short conversation at a time.\n\n'
    fi
    if [ "$TIER" != client ]; then
        date=$(jstr date "$ROW")
        if [ -n "$date" ]; then printf '  What to expect (measured on the same chip and memory, %s):\n' "$date"
        else printf '  What to expect (measured on the same chip and memory):\n'; fi
        if [ -n "$E_READ" ]; then
            set -- $E_READ
            secs=$(awk -v t="$1" 'BEGIN { printf "%d", 32000 / t + 0.5 }')
            printf '    reading   about %s tokens/s   (a 32,000-token prompt in about %s s)   %s\n' "$(fmt_int "$1")" "$secs" "$(kind_word "$2")"
        else printf '    reading   not measured yet\n'; fi
        if [ -n "$E_WRITE" ]; then
            set -- $E_WRITE
            printf '    writing   about %s tokens/s   %s\n' "$(fmt_int "$1")" "$(kind_word "$2")"
        else printf '    writing   not measured yet\n'; fi
        if [ -n "$E_FIRST" ]; then
            set -- $E_FIRST
            printf '    first word after a short question: about %s s   %s\n' "$(awk -v v="$1" 'BEGIN { printf "%.1f", v }')" "$(kind_word "$2")"
        else printf '    first word after a short question: not measured yet\n'; fi
        if [ -n "$E_CONV" ]; then
            set -- $E_CONV
            printf '    conversations at once: about %s   %s\n' "$1" "$(kind_word "$2")"
        else printf '    conversations at once: not measured yet\n'; fi
        printf '\n'
    fi
    if [ -n "$WARNING" ]; then printf '  Warning: %s\n' "$WARNING"; fi
    case "$TIER" in
        full|entry) printf '  Next: install the node with install.sh --role node (from the latest Ragon release).\n' ;;
        *)            printf '  Next: install the client with install.sh, and use a node on your network.\n' ;;
    esac
    if [ "$DISK_SHORT" -gt 0 ]; then
        printf '  Free about %s GB more disk space first: the model, the drafter and the engine need %s GB.\n' "$DISK_SHORT" "$DISK_NEEDED"
    fi
}

# -- main ---------------------------------------------------------------------------------

MODE=text
case "${1:-}" in
    "") ;;
    --json) MODE=json ;;
    -h|--help) echo "usage: sh fit.sh [--json]"; exit 0 ;;
    *) echo "fit.sh: unknown argument (use --json or none)" >&2; exit 2 ;;
esac

OS=$(probe_os)
OS_VER=$(probe_os_version)
CPU=$(probe_cpu)
GPU_NAME=$(probe_gpu_name)
PCI=$(probe_pci)
STRIX_PCI=$(printf '%s\n' "$PCI" | grep -ix '1002:1586' | head -1)
STRIX_VRAM=$(probe_strix_vram_bytes)
GPU_CORES=$(probe_gpu_cores)
MEM_BYTES=$(probe_memory_bytes)
DISK_FREE=$(probe_disk_free_gb)
MIN_OS=
load_table
MEM_GB=$(nominal_gb "$MEM_BYTES")
MEM_TIER=
if [ "$MEM_GB" -gt 0 ]; then MEM_TIER=$(tier_for_gb "$MEM_GB"); fi
# the size as shown: a reading under the smallest step is "under 16 GB", no reading is "memory not read"
MEM_LABEL="$MEM_GB GB"
if [ "$MEM_GB" = 0 ]; then
    if [ -n "$MEM_BYTES" ]; then MEM_LABEL="under $(printf '%s\n' "$SIZES" | awk '{ print $1 }') GB"; else MEM_LABEL="memory not read"; fi
fi
decide

WARNING=
if [ "$OS" = linux ] && [ "$(jstr id "$FAM")" = amd-gfx1151 ] && [ "$MEM_GB" -ge 96 ] &&
    awk -v v="$STRIX_VRAM" 'BEGIN { exit !(v ~ /^[0-9]+$/ && v + 0 < 60000000000) }'; then
    WARNING="BIOS GPU carve-out is below 60 GB. Set the UMA Frame Buffer Size to 64 GB on a 128 GB machine before installing the node. The factory Auto setting can reserve too little GPU memory."
elif [ "$REASON" = fc.entry_48 ]; then
    WARNING=$MAC_TIGHT_WARNING
fi

CHIP=$CPU
if [ -n "$FAM" ] && [ -n "$(jstr gpu_name "$FAM")" ]; then
    CHIP=$GPU_NAME
    if [ -z "$CHIP" ]; then CHIP=$(jstr gpu_name "$FAM"); fi
fi
if [ -z "$CHIP" ]; then CHIP="unknown chip"; fi

E_READ=; E_WRITE=; E_FIRST=; E_CONV=
if [ -n "$ROW" ]; then
    E_READ=$(jcell read_tps "$ROW"); E_WRITE=$(jcell write_tps "$ROW")
    E_FIRST=$(jcell first_token_2k_s "$ROW"); E_CONV=$(jcell conversations "$ROW")
fi

DISK_SHORT=0
if [ "${RAGON_FIT_USE_CACHE:-}" = 1 ] && [ "$OS" = linux ] && [ "$TIER" != client ] &&
    [ -n "$DISK_FREE" ] && [ "$DISK_FREE" -lt "$DISK_NEEDED" ]; then
    if needed=$(cached_disk_needed 2>/dev/null); then
        case "$needed" in ''|*[!0-9]*) ;; *) DISK_NEEDED=$needed ;; esac
    fi
fi
if [ "$TIER" != client ] && [ -n "$DISK_FREE" ] && [ "$DISK_FREE" -lt "$DISK_NEEDED" ]; then DISK_SHORT=$((DISK_NEEDED - DISK_FREE)); fi
MEM_JSON=
if [ -n "$MEM_BYTES" ]; then MEM_JSON=$MEM_GB; fi
if [ "$TIER" = client ]; then NEXT_KEY=fc.next_client; else NEXT_KEY=fc.next_node; fi
if [ "$DISK_SHORT" -gt 0 ]; then NEXT_KEY=fc.next_free_disk; fi

if [ "$MODE" = json ]; then print_json; else print_text; fi
exit 0
