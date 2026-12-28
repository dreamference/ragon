#!/usr/bin/env bash
# est_minutes=240 needs=model,gpu,clean-install platform=mac scope=platform-specific tools=curl,git,ssh,ssh-keygen,tar
# covers: the advisor on three installed Mac nodes: install, pairing, setup from the last Mac to the first, all three stages
# answering, ten questions, a session with advice, a stopped stage with the session going on without advice, setup
# again, removal, and each Mac's own model server answering again.
# Not shown: a restart of a Mac, and an update between two releases.
#
# It runs on the FIRST of the three Macs and reaches the other two over ssh.
#   RUN_ADVISOR_MACS   "user@first user@second user@third". Each logs in to the other two without a question, and each
#                      user may run sudo without a password.
#   RUN_SESSION_NODE   A fourth node on the network whose model the sessions use: the first Mac's own is off then. Its
#                      name, id or address. The run fails when a session goes to any other place.
#   RUN_KIT            The release files of this head (what `install.sh --from` takes) and their manifest.json, signed, or
#                      an unsigned local copy: VERSION `this-<commit>` and the sum of fit.sh written into install.sh. Every
#                      file is checked against SHA256SUMS, and kit.log says whether the kit is signed.
# A Mac that already has this very build keeps it, when every installed file is the kit's; one with another Ragon node
# is refused before any change. link.log names the network interface between the Macs.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 92 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model,gpu,clean-install' || exit 1

WAIT_MIN=30 # how long a node's own model server may take to load
LOST='The advisor did not answer, so this session goes on without advice.'
MACS=() found=() before=() names=() ids=()

# ---- What runs on a Mac. Each function is sent there whole with tree_sums, and uses nothing else of this file. ------

tree_sums() { # <folder>: a line for each file and link in it, without the installer's own record
    (cd "$1" && find . -type f ! -path ./.install-record -exec shasum -a 256 {} + &&
        find . -type l -exec sh -c 'for link; do printf "link to %s  %s\n" "$(readlink "$link")" "$link"; done' sh {} +)
}

installed_files() { # What the installer placed on this Mac, or nothing where there is no node.
    set -euo pipefail
    prefix=/usr/local/lib/ragon client="$HOME/.local/share/dreamference/ragon"
    [ -e "$prefix/engine" ] || return 0
    {
        echo "version $(cat "$client/VERSION")"
        tree_sums "$prefix/engine/" | sed 's|  \./|  engine/|'
        tree_sums "$prefix/bin" | sed 's|  \./|  node/|'
        tree_sums "$client/bin" | sed 's|  \./|  client/|'
    } | LC_ALL=C sort
}

look_at_mac() { # Is this Mac fit for the run, and what is there before it?
    set -eu
    prefix=/usr/local/lib/ragon advisor="$HOME/.local/share/dreamference/advisor"
    /usr/bin/sudo -n /usr/bin/true || { echo "sudo asks for a password here" >&2; return 1; }
    [ ! -L "/Library/Application Support/Ragon/advisor-half" ] || { echo "an advisor is set up here" >&2; return 1; }
    [ ! -s "$advisor/engine.pid" ] || { echo "an advisor is set up here" >&2; return 1; }
    node=absent
    if [ -e "$prefix/engine" ]; then
        node=same # its files were compared before
    elif [ -e "$HOME/.local/share/dreamference/ragon/bin/ragon" ]; then
        echo "a Ragon client without a node is installed here" >&2
        return 1
    fi
    before="$(mktemp -d "$HOME/.ragon-run-92.XXXXXX")"
    config="$HOME/.config/dreamference/config.toml"
    if [ -e "$config" ]; then cp -p "$config" "$before/config.toml"; fi
    if [ -d "$advisor" ]; then touch "$before/had-advisor-folder"; fi
    if [ -d "$advisor/model" ]; then touch "$before/had-model"; fi
    ls "$HOME/.config/dreamference/nodes" > "$before/nodes" 2>/dev/null || true
    printf '%s %s\n' "$node" "$before"
}

install_mac() { # <folder of the kit>
    set -eu
    bash "$1/install.sh" --role node --from "$1" --no-app --accept-untested-chip
}

switch_on() {
    set -eu
    config="$HOME/.config/dreamference/config.toml"
    mkdir -p "${config%/*}"
    touch "$config"
    # The switch goes into the [features] table that is there, or into a new one.
    awk '/^[[:space:]]*advisor_mac_chain[[:space:]]*=/ { next }
        { print }
        /^\[features\][[:space:]]*$/ && !done { print "advisor_mac_chain = true"; done = 1 }
        END { if (!done) print "\n[features]\nadvisor_mac_chain = true" }' "$config" > "$config.run-92"
    cat "$config.run-92" > "$config" # a link to the file stays one
    rm "$config.run-92"
}

node_id() { "$HOME/.local/bin/ragon" node id | sed -n 1p; }

node_name() { "$HOME/.local/bin/ragon" node id | sed -n 2p; }

pair_with() { "$HOME/.local/bin/ragon" node pair "$1"; }

advisor() { "$HOME/.local/bin/ragon-admin" advisor "$@"; }

server_answers() { # <minutes>
    end=$(($(date +%s) + $1 * 60))
    until curl -fsS --max-time 10 http://127.0.0.1:8000/v1/models > /dev/null 2>&1; do
        [ "$(date +%s)" -lt "$end" ] || { echo "the model server of this Mac does not answer" >&2; return 1; }
        sleep 5
    done
}

server_is_off() { ! curl -fsS --max-time 10 http://127.0.0.1:8000/v1/models > /dev/null 2>&1; }

stage_memory() { # [process]: without one, what setup started; on the first Mac that is the front, not the stage.
    pid="${1:-$(cut -d' ' -f1 "$HOME/.local/share/dreamference/advisor/engine.pid")}"
    said="$(/usr/bin/footprint -p "$pid" 2>/dev/null | grep -i -m 1 footprint)" || said="resident KB: $(ps -o rss= -p "$pid")"
    printf '%s\n' "$said"
}

link_interface() { # The network interface on the way to the next stage, by the address that this Mac's stage was given.
    set -eu
    words="$(ps -ww -o args= -p "$(cut -d' ' -f1 "$HOME/.local/share/dreamference/advisor/engine.pid")")"
    next="$(printf '%s\n' "$words" | sed -n 's/.*--peer"\{0,1\},\{0,1\} "\{0,1\}\([^", ]*\):[0-9][0-9]*.*/\1/p')"
    [ -n "$next" ]
    family=-inet
    case "$next" in *:*) family=-inet6 ;; esac
    port="$(/sbin/route -n get "$family" "$next" | awk '$1 == "interface:" { print $2 }')"
    [ -n "$port" ]
    kind="$(/usr/sbin/networksetup -listallhardwareports |
        awk -v port="$port" '/^Hardware Port: / { kind = substr($0, 16) } $1 == "Device:" && $2 == port { print kind }')"
    printf '%s (%s)\n' "$port" "${kind:-kind not known}"
}

stop_stage() { # The process that this run's own setup recorded, by its number.
    set -eu
    pid="$(cut -d' ' -f1 "$HOME/.local/share/dreamference/advisor/engine.pid")"
    kill -TERM "$pid"
    for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$pid" 2>/dev/null || return 0; sleep 1; done
    kill -KILL "$pid"
}

undo_setup() { # <folder of look_at_mac>
    [ -d "$1" ] || { echo "no notes of what was here before" >&2; return 1; }
    [ -x "$HOME/.local/bin/ragon-admin" ] && [ -d "$HOME/.local/share/dreamference/advisor" ] || return 0
    purge=--purge
    if [ -e "$1/had-model" ]; then purge=; fi
    "$HOME/.local/bin/ragon-admin" advisor remove $purge
}

undo_pairs() { # <folder of look_at_mac>: ends the pairings that were not there before
    failed=0
    [ -d "$1" ] || return 1
    for record in "$HOME/.config/dreamference/nodes"/*.json; do
        name="${record##*/}"
        if [ ! -e "$record" ] || grep -Fxq "$name" "$1/nodes"; then continue; fi
        "$HOME/.local/bin/ragon" node unpair "${name%.json}" || failed=1
    done
    return "$failed"
}

undo_node() { # <absent|same> <folder of look_at_mac>: the settings, the node and the run's own files
    advisor="$HOME/.local/share/dreamference/advisor" config="$HOME/.config/dreamference/config.toml"
    [ -d "$2" ] || return 1
    if [ -L "/Library/Application Support/Ragon/advisor-half" ] || [ -s "$advisor/engine.pid" ]; then
        echo "the advisor is still set up here; what was before is in $2" >&2
        return 1
    fi
    if [ -e "$2/config.toml" ]; then cat "$2/config.toml" > "$config"; else rm -f "$config"; fi || return 1
    if [ "$1" = absent ] && [ -x "$HOME/.local/bin/ragon" ]; then
        "$HOME/.local/bin/ragon" uninstall --node --purge --yes || return 1
        [ ! -e /usr/local/lib/ragon/engine ] || return 1
    fi
    [ -e "$2/had-advisor-folder" ] || rm -rf "$advisor"
    rm -rf "$2" "$2-kit"
}

# ---- What runs here -----------------------------------------------------------------------------------------------

on() { # <0|1|2> <function> [argument]...
    local mac=$1 call script
    shift
    printf -v call ' %q' "$@"
    script="$(declare -f tree_sums "$1"); {$call; } < /dev/null; exit"
    if [[ $mac == 0 ]]; then bash -c "$script" < /dev/null; else ssh -o BatchMode=yes "${MACS[mac]}" bash -s <<< "$script"; fi
}

check() { # <what>: says each step, so that a FAIL names the one it ended in
    printf '%s %s\n' "$(date -u +%FT%TZ)" "$1" | tee -a "$RUN_EVIDENCE/steps.log"
}

cleanup_run() { # All setups end first: a pairing ends on both sides, and both need their Ragon for it.
    local mac step rc=0 words
    wait || true # an install that still runs
    for step in undo_setup undo_pairs undo_node; do
        for mac in 0 1 2; do
            [[ -n ${before[mac]:-} ]] || continue
            check "$step on Mac $((mac + 1))"
            words=("$step" "${before[mac]}")
            [[ $step != undo_node ]] || words=(undo_node "${found[mac]}" "${before[mac]}")
            if ! on "$mac" "${words[@]}" >> "$RUN_EVIDENCE/undo-$mac.log" 2>&1; then
                rc=1
                tail -n 3 "$RUN_EVIDENCE/undo-$mac.log" >&2
            elif [[ $step == undo_node ]]; then
                before[mac]= # done: a second clean-up has nothing to do here
            fi
        done
    done
    return "$rc"
}

set_up_all() { # From the last Mac to the first. The first one says that the whole advisor is there.
    local mac
    for mac in 2 1 0; do
        check "setup on Mac $((mac + 1))"
        on "$mac" advisor setup --machines "${names[@]}" 2>&1 | tee "$RUN_EVIDENCE/$1-$mac.log"
    done
    grep -Fq 'Advisor is set up (stage 0' "$RUN_EVIDENCE/$1-0.log"
}

all_answer() {
    local mac
    for mac in 0 1 2; do
        on "$mac" advisor status > "$RUN_EVIDENCE/$1-$mac.log" 2>&1
        [[ $(grep -Ec '^stage [012] .*: answering$' "$RUN_EVIDENCE/$1-$mac.log") == 3 ]]
    done
}

calls() { # <answered|all>: how many questions went to the advisor in this run
    local log=$RAGON_ADVISOR_HOME/calls.jsonl
    if [[ $1 == answered ]]; then grep -c '"outcome":"answered"' "$log" || true; else grep -c '"outcome"' "$log" || true; fi
}

in_session() { # <name> <folder> [task]: over the fourth node, or it fails; what was said is in <name>.log
    local log=$RUN_EVIDENCE/$1
    RAGON_NODE=$RUN_SESSION_NODE RAGON_ADVISOR_LEVEL=auto python3 "$RUN_REPO/runs/92.py" "$HOME/.local/bin/ragon" "$2" \
        "$RUN_SESSION_NODE" "${ids[*]} ${names[*]}" "${3:-}" > "$log.log" 2> "$log.err" && return
    tail -n 3 "$log.err" >&2
    return 1
}

says_no_advice() { grep -Fxq "hook stop: $LOST" "$RUN_EVIDENCE/$1.log"; } # the hook's own line, whole

session() { # <name>: one real session that changes a file and runs its test
    local work=$fixture/$1
    mkdir -p "$work"
    git -C "$work" init -q
    printf 'def double(n):\n    return n + 2\n' > "$work/double.py"
    printf 'from double import double\n\nassert double(5) == 10\nprint("test passed")\n' > "$work/test_double.py"
    git -C "$work" add -A
    git -C "$work" -c user.name=run -c user.email=run@example.invalid commit -qm start
    in_session "$1" "$work" 'Fix double.py so that `python3 test_double.py` passes, run that test, and finish.'
    (cd "$work" && python3 test_double.py)
}

kit_is_signed() { # By a release key that this checkout's install.sh names, never by one that the kit brings.
    awk -v quote="'" '!on && index($0, "RELEASE_KEYS=" quote) == 1 { on = 1; $0 = substr($0, 15) }
        on { end = index($0, quote); if (end) $0 = substr($0, 1, end - 1)
             if (NF && $1 !~ /^#/) print "ragon-release " $1 " " $2
             if (end) exit }' "$RUN_REPO/install.sh" > "$fixture/signers"
    ssh-keygen -Y verify -f "$fixture/signers" -I ragon-release -n ragon-release -s "$RUN_KIT/SHA256SUMS.sig" \
        < "$RUN_KIT/SHA256SUMS" > "$RUN_EVIDENCE/signature.log" 2>&1
}

kit_files() { # What installed_files prints on a Mac that has this kit
    local file name sum
    mkdir "$fixture/kit-engine"
    tar -xzf "$RUN_KIT"/ragon-engine-macos-arm64-*.tar.gz -C "$fixture/kit-engine"
    echo "version $(cat "$RUN_KIT/VERSION")"
    tree_sums "$fixture/kit-engine" | sed 's|  \./|  engine/|'
    rm -rf "$fixture/kit-engine"
    for name in $(names_for_a_mac); do
        file=$RUN_KIT/$name-aarch64-apple-darwin.gz
        [[ -f $file ]] || continue # the installer refuses a kit without a required one
        sum=$(gzip -dc "$file" | shasum -a 256 | cut -d' ' -f1)
        printf '%s  client/%s\n' "$sum" "$name"
        case $name in ragon | ragon-telemetry-export) printf '%s  node/%s\n' "$sum" "$name" ;; esac # its own service's
    done
}

names_for_a_mac() { # The programs that the kit's installer takes on a Mac; a kit brings others too.
    sed -nE '/ = Linux \]/d; s/^(\[.*\] && )?(REQUIRED|OPTIONAL)="(\$OPTIONAL )?([a-z0-9 -]+)"$/\4/p' "$RUN_KIT/install.sh"
}

kit_is_whole() { # Every file is the one that SHA256SUMS lists.
    local file name
    (cd "$RUN_KIT" && shasum -a 256 --check --strict --quiet --ignore-missing SHA256SUMS) || return 1
    for file in "$RUN_KIT"/*; do
        name=${file##*/}
        [[ -f $file && $name != manifest.json && $name != SHA256SUMS && $name != SHA256SUMS.sig ]] || continue
        awk -v name="$name" '{ sub(/^\*/, "", $2) } $2 == name { found = 1 } END { exit !found }' "$RUN_KIT/SHA256SUMS" ||
            { echo "SHA256SUMS does not list $name" >&2; return 1; }
    done
}

read -r -a MACS <<< "${RUN_ADVISOR_MACS:-}"
[[ ${#MACS[@]} == 3 && -n ${RUN_SESSION_NODE:-} ]] || {
    echo 'RUN_ADVISOR_MACS needs three machines and RUN_SESSION_NODE a fourth node' >&2
    exit 1
}
require_kit || exit 1
kit_is_whole || { echo 'the kit is damaged; nothing was changed' >&2; exit 1; }
signed=unsigned
if [[ -f $RUN_KIT/SHA256SUMS.sig ]]; then
    kit_is_signed || { echo "the kit's signature is not that of a release key; nothing was changed" >&2; exit 1; }
    signed=signed
fi
echo "kit: $signed, $(cat "$RUN_KIT/VERSION"), SHA256SUMS $(shasum -a 256 < "$RUN_KIT/SHA256SUMS" | cut -d' ' -f1)" | tee "$RUN_EVIDENCE/kit.log"
[[ $RUN_PLATFORM == mac ]] || exit 1
export RAGON_ADVISOR_HOME=$fixture/advisor-calls
engine=$(ls "$RUN_KIT"/ragon-engine-macos-arm64-*.tar.gz)
tar -tzf "$engine" bin/ragon-mac-stage bin/ragon-admin > /dev/null
kit_files | LC_ALL=C sort > "$RUN_EVIDENCE/files-kit.log"

check "look at the three Macs and change nothing"
for mac in 0 1 2; do
    on "$mac" installed_files > "$RUN_EVIDENCE/files-$mac.log"
    [[ ! -s $RUN_EVIDENCE/files-$mac.log ]] || diff "$RUN_EVIDENCE/files-kit.log" "$RUN_EVIDENCE/files-$mac.log" > "$RUN_EVIDENCE/differs-$mac.log" || {
        echo "another Ragon node than this kit's is installed on Mac $((mac + 1)):" >&2
        head -n 10 "$RUN_EVIDENCE/differs-$mac.log" >&2
        exit 1
    }
done
for mac in 0 1 2; do
    line=$(on "$mac" look_at_mac)
    found[mac]=${line%% *} before[mac]=${line#* }
done
prepare_mac() { # <0|1|2>: the node, its own model server and the switch
    local kit=$RUN_KIT
    if [[ ${found[$1]} == absent ]]; then
        if [[ $1 != 0 ]]; then
            kit=${before[$1]}-kit
            tar -cf - -C "$RUN_KIT" . | ssh -o BatchMode=yes "${MACS[$1]}" "mkdir '$kit' && tar -xf - -C '$kit'"
        fi
        on "$1" install_mac "$kit"
    fi
    on "$1" server_answers "$WAIT_MIN"
    on "$1" switch_on
}
check "install the node on all three at once, where it is not there"
jobs=()
for mac in 0 1 2; do
    prepare_mac "$mac" > "$RUN_EVIDENCE/install-$mac.log" 2>&1 &
    jobs[mac]=$!
done
for mac in 0 1 2; do wait "${jobs[mac]}"; done
for mac in 0 1 2; do names[mac]=$(on "$mac" node_name) ids[mac]=$(on "$mac" node_id); done
check "a session goes to the fourth node, and that is none of the three"
in_session fourth-node "$fixture"
check "pair each Mac with the other two"
for mac in 0 1 2; do
    for other in 0 1 2; do
        [[ $mac == "$other" ]] || on "$mac" pair_with "${MACS[other]}" >> "$RUN_EVIDENCE/pair-$mac.log" 2>&1
    done
done

set_up_all setup
check "all three stages answer, and the Macs' own model servers are off"
all_answer status
for mac in 0 1 2; do
    on "$mac" server_is_off
    on "$mac" stage_memory | sed "s/^/Mac $((mac + 1)): /" | tee -a "$RUN_EVIDENCE/memory.log"
done

for mac in 0 1; do
    link=$(on "$mac" link_interface 2> /dev/null) || link='not known'
    echo "link from Mac $((mac + 1)) to Mac $((mac + 2)): $link" | tee -a "$RUN_EVIDENCE/link.log"
done

check "ten questions"
cd "$fixture"
front=$(cut -d' ' -f1 "$HOME/.local/share/dreamference/advisor/engine.pid")
number=0
while IFS= read -r question; do
    number=$((number + 1))
    start=$(date +%s)
    "$HOME/.local/bin/ragon" advise "$question" < /dev/null > "$RUN_EVIDENCE/question-$number.log" 2> "$RUN_EVIDENCE/question-$number.err" &
    asking=$!
    # The first Mac's stage is a child of the front and lives for one question, so it is measured during the first.
    while [[ $number == 1 ]] && kill -0 "$asking" 2> /dev/null; do
        for stage in $(pgrep -P "$front"); do stage_memory "$stage" >> "$RUN_EVIDENCE/memory-first-stage.log" || true; done
        sleep 1
    done
    wait "$asking"
    [[ -s $RUN_EVIDENCE/question-$number.log ]]
    printf 'question %s: %s s, %s words\n' "$number" "$(($(date +%s) - start))" "$(wc -w < "$RUN_EVIDENCE/question-$number.log" | tr -d ' ')" |
        tee -a "$RUN_EVIDENCE/speed.log"
done <<'QUESTIONS'
Why can a test pass alone and fail in the full suite?
When does a retry hide a real fault?
Which is safer for a config file: write in place, or write beside it and rename?
What goes wrong when two processes append to one log file?
How do I find out which commit made a test fail?
Why should a cache key contain the version of the program?
When is a lock file left behind, and how should the next start treat it?
What does a timeout around a network call have to clean up?
Why can comparing two floating point numbers for equality fail?
How would you split a function of 300 lines without changing what it does?
QUESTIONS
[[ $number == 10 && $(calls answered) == 10 ]]
[[ -s $RUN_EVIDENCE/memory-first-stage.log ]] || check "NOTE: the first Mac's stage was not measured"

check "a session with advice"
session with-advice
advised=$(calls answered) asked=$(calls all)
[[ $advised -gt 10 ]]
if says_no_advice with-advice; then exit 1; fi

check "the third Mac's stage stops, and a session goes on without advice"
on 2 stop_stage
if on 0 advisor status > "$RUN_EVIDENCE/lost.log" 2>&1; then exit 1; fi
grep -Eq '^stage 2 .*: not answering$' "$RUN_EVIDENCE/lost.log"
session without-advice
[[ $(calls answered) == "$advised" && $(calls all) -gt $asked ]] # it asked, got no answer, and finished its work
says_no_advice without-advice # and it told the person so

set_up_all again
all_answer status-again

check "remove the advisor, and each Mac's own model server answers again"
for mac in 0 1 2; do on "$mac" advisor remove 2>&1 | tee "$RUN_EVIDENCE/remove-$mac.log"; done
for mac in 0 1 2; do on "$mac" server_answers "$WAIT_MIN"; done
finish_run
