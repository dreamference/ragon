"""The root helper on a role node: host setup's automated fixes, and the only thing sudo allows.

`ragon-admin node provision --role` used to give the node's user passwordless `systemctl`,
`apt-get`, `apt` and `docker` with any arguments, and `ragon-admin host setup|node prepare` from
paths that user can write: root to anyone with the user's shell, which a paired client that
breaks out of its forced command would have (finding A4 of the node security read).

Now the drop-in names one file, `HELPER_PATH`, a shell script installed root:root 0755 in a
root-owned directory. It takes a fixed set of verbs, the root commands `ragon-admin host setup`
runs (`HostSafetySetup` hands each step's verb to it when sudo allows nothing else), checks every
argument before it asks for root, and runs only system programs on a fixed `PATH`. The values it
writes are rendered in from the same constants the checks read, so it cannot disagree with them;
a role run that finds the installed copy different puts the rendered one back.

`HostRootHelper.install` is the install path of its own (`sudo ragon-admin host root-helper install`,
`… remove`, and `ragon-admin host root-helper status`, which needs no root): any node gets the
helper and its sudoers line without a role run. It writes each file to a temporary name in the
same root-owned directory, checks it there (`sh -n`, `visudo -cf`) and only then renames it into
place, so a failed check leaves the old file, and sudo never reads a half-written drop-in.

A copy whose text already matches is kept only when it is safe as well: a regular file owned by
root, with exactly the installed mode, in a folder chain up to `/` that only root may write. sudo
checks none of those folders, so a matching copy that its user could rewrite is root to that user;
install rewrites it, and `status` reports it as not `safe` (and not `current`).

Install also pins into the helper the content the verbs of spec §6.2 may trust (rule 1): the
release signing keys, the desktop sandbox profile text, the fixed package list and the primary's
`admin-ticket` public key. No verb reads those from a place the node's user can write; `status`
shows their fingerprints, read from the installed copy.
"""

import base64
import binascii
import hashlib
import os
import re
import shlex
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

from dreamference.vllm_server.host_root_helper_refusal import HelperRefusedError

HELPER_PATH: Final[str] = "/usr/local/sbin/ragon-node-root"
# The system .deb installs this executable and policy (desktop/electron/linux/postinst).
# Keep the package's profile name and destination so AppArmor has one attachment for it.
DESKTOP_RELEASE_BINARY: Final[Path] = Path("/usr/lib/ragon/Ragon")
DESKTOP_RELEASE_PROFILE_PATH: Final[str] = "/etc/apparmor.d/ragon"
DESKTOP_RELEASE_PROFILE: Final[str] = (
    "abi <abi/4.0>,\n"
    "include <tunables/global>\n\n"
    f'profile ragon "{DESKTOP_RELEASE_BINARY}" flags=(unconfined) {{\n'
    "  userns,\n"
    "  include if exists <local/ragon>\n"
    "}\n"
)
# Each verb is one step of `HostSafetySetup`; `sysctl` takes one of the two names it raises.
VERBS: Final[tuple[str, ...]] = (
    "probe",
    "sysstat",
    "earlyoom",
    "swap",
    "sysctl",
    "docker-group",
    "bubblewrap",
    "bwrap-profile",
    "cluster-ca",
    "mdns-service",
    "bridge-unit",
    "desktop-profile",
    "package",
    "power",
    "overlay-client",
    "emergency-check",
    "primary-key",
    "update-rollback",
)
# The verbs of spec §6.2 that need a primary-signed ticket (`emergency-check` needs none).
TICKET_FREE_VERB: Final[str] = "emergency-check"
TICKET_VERBS: Final[tuple[str, ...]] = tuple(
    verb for verb in VERBS[VERBS.index("mdns-service") :] if verb != TICKET_FREE_VERB
)
# How the usage line shows a verb that takes an argument.
VERB_USAGE: Final[dict[str, str]] = {
    "sysctl": "sysctl NAME",
    "cluster-ca": "cluster-ca init-or-trust-or-sign-node-or-sign-primary-or-revoke-node"
    "-or-revoke-primary-or-backup-key-or-export-or-check-import-or-import"
    " [NODE-ID-or-NAME...]",
    "mdns-service": "mdns-service on-or-off",
    "bridge-unit": "bridge-unit install-or-remove NAME",
    "desktop-profile": "desktop-profile load",
    "package": "package install NAME",
    "power": "power reboot-or-poweroff [--force]",
    "overlay-client": "overlay-client install CA_SHA256",
    "primary-key": "primary-key set KEY",
    "update-rollback": "update-rollback GENERATION",
}
# The one program that goes back to the kept version, at the path that no update moves, and the unit
# it runs in: it stops the services of the node, the one that asked among them.
RESCUE_PATH: Final[str] = "/usr/local/lib/ragon-generations/ragon-rescue"
RESCUE_UNIT: Final[str] = "ragon-update-rollback"
# What the §6.2 verbs write and read; root's alone (the state folder is 0700, the marker is in
# /run so a reboot clears it). Rendered into the helper, so a test points them at its own folder
# by replacing the prefix in the rendered text.
STATE_DIR: Final[str] = "/var/lib/ragon-node-root"
USED_IDS: Final[str] = f"{STATE_DIR}/used-jobs"
EMERGENCY_FILE: Final[str] = f"{STATE_DIR}/emergency-code"
EMERGENCY_FAILS: Final[str] = f"{STATE_DIR}/emergency-fails"
# The cluster's certificate authority (FRONTDOOR R35, R37): its key, database and revocation list.
CLUSTER_CA_DIR: Final[str] = f"{STATE_DIR}/cluster-ca"
JOB_MARKER: Final[str] = "/run/ragon-node-root/job"
BRIDGE_BINARY: Final[str] = "/usr/local/lib/ragon/ragon-signal"
BRIDGE_UNIT_PATH: Final[str] = "/etc/systemd/system/ragon-signal@.service"
OVERLAY_CA_PATH: Final[str] = "/etc/netbird/ragon-ca.pem"
OVERLAY_PACKAGE: Final[str] = "netbird"
# Where the user's release folder keeps the bridge binary and its signed sums (under its home).
RELEASE_BIN: Final[str] = ".local/share/dreamference/ragon/bin/ragon-signal"
RELEASE_SUMS: Final[str] = ".local/share/dreamference/ragon/release/SHA256SUMS"
BRIDGE_UNIT_TEXT: Final[str] = """[Unit]
Description=Ragon Signal bridge (%i)
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/lib/ragon/ragon-signal serve --state /var/lib/ragon-signal-%i
SyslogIdentifier=ragon-signal
EnvironmentFile=-/etc/dreamference/log.env
LogExtraFields=RAGON_COMPONENT=signal
LogRateLimitIntervalSec=30s
LogRateLimitBurst=20000
DynamicUser=yes
StateDirectory=ragon-signal-%i
StateDirectoryMode=0700
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
Restart=on-failure

[Install]
WantedBy=multi-user.target
"""
# The bubblewrap the profile attaches to: where Ubuntu installs it. A machine whose `bwrap` is
# elsewhere is refused, and host setup's own commands, run from a terminal, still fix it.
BWRAP: Final[str] = "/usr/bin/bwrap"
PROFILE_END: Final[str] = "RAGON_PROFILE_END"
# The drop-in `NodeRoleProvisioner.SUDOERS_PATH` names too (a test holds the two equal).
SUDOERS_PATH: Final[str] = "/etc/sudoers.d/ragon-agents"
ROOT: Final[str] = "root"
# The checks run on the staged copy before it is renamed into place.
SH: Final[str] = "/bin/sh"
VISUDO: Final[str] = "/usr/sbin/visudo"
SUDO_PROBE_TIMEOUT_S: Final[float] = 10.0
USAGE_LINE: Final[re.Pattern[str]] = re.compile(r'echo "usage: ragon-node-root ([^"]*)"')
# The pinned content (§6.2 rule 1): each is a shell function that prints its text, ended by
# `PIN_END`, so it is read back from the installed copy exactly as it was rendered.
PIN_END: Final[str] = "RAGON_PIN_END"
NUL: Final[str] = "\0"
PINS: Final[tuple[str, ...]] = (
    "release_keys",
    "ticket_key",
    "desktop_profile",
    "packages",
    "node_id",
    "mdns_service",
    "bridge_unit",
)
PIN_BLOCK: Final[re.Pattern[str]] = re.compile(
    rf"^pinned_([a-z_]+)\(\) \{{\n    cat <<'{PIN_END}'\n(.*?)^{PIN_END}\n\}}$",
    re.MULTILINE | re.DOTALL,
)
# The packages `package install` may install: host setup's, `matrix.start`'s (`socat`) and the
# overlay client's. `overlay-client install` takes its package from here too.
PACKAGES: Final[tuple[str, ...]] = ("sysstat", "earlyoom", "bubblewrap", "socat", OVERLAY_PACKAGE)
UNREADABLE_KEY: Final[str] = "unreadable"
# The same pattern for `grep -E` in the helper (a test holds the two equal).
SSH_PUBLIC_KEY_ERE: Final[str] = (
    "(ssh-ed25519|ecdsa-sha2-nistp(256|384|521)) [A-Za-z0-9+/]+={0,2}( [A-Za-z0-9@._:+-]+)?"
)
NODE_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")
PACKAGE_NAME: Final[re.Pattern[str]] = re.compile(r"[a-z0-9][a-z0-9+.-]*")
SSH_PUBLIC_KEY: Final[re.Pattern[str]] = re.compile(
    r"(?:ssh-ed25519|ecdsa-sha2-nistp(?:256|384|521)) [A-Za-z0-9+/]+={0,2}(?: [A-Za-z0-9@._:+-]+)?"
)


TEMPLATE: Final[str] = r"""#!/bin/sh
# ragon-node-root: the root commands `ragon-admin host setup` needs on a Ragon node, and
# nothing else. Installed root:root 0755 by `ragon-admin node provision --role` or
# `sudo ragon-admin host root-helper install`, whose sudoers drop-in lets the node's user run
# this file and no other command without a password.
# Rendered by dreamference/vllm_server/host_root_helper.py; the next role run puts it back.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 022
LC_ALL=C
DEBIAN_FRONTEND=noninteractive
export LC_ALL DEBIAN_FRONTEND

usage() {
    echo "usage: ragon-node-root @VERBS@" >&2
    exit 2
}
die() {
    echo "ragon-node-root: $*" >&2
    exit 1
}

work=
marked=
cleanup() {
    unmark_job || true
    [ -z "$work" ] || rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

# The ticket check of spec §6.2 rule 2. Standard input is the ticket body, its armoured SSH
# signature and, for `overlay-client`, the CA after it. The signature is checked with
# `ssh-keygen -Y verify` against the pinned key only; every field is then compared, and the job
# id is burned (written to the used-ids file, under a lock) before the verb runs.
args_sha() {
    printf '%s\0' "$@" | sha256sum | cut -d' ' -f1
}
need_ticket() {
    tverb=$1
    shift
    key=$(pinned_ticket_key | head -n1 | cut -d' ' -f1,2)
    node=$(pinned_node_id | head -n1)
    [ -n "$key" ] || die "refused: no ticket key is pinned"
    [ -n "$node" ] || die "refused: no node id is pinned"
    head -c 65536 > "$work/in"
    awk -v b="$work/body" -v s="$work/sig" -v p="$work/payload" '
        BEGIN { phase = 0; printf "" > b; printf "" > s; printf "" > p }
        phase == 0 && $0 == "-----BEGIN SSH SIGNATURE-----" { phase = 1 }
        phase == 0 { print > b; next }
        phase == 1 { print > s; if ($0 == "-----END SSH SIGNATURE-----") phase = 2; next }
        { print > p }
    ' "$work/in"
    [ -s "$work/sig" ] || die "refused: no ticket"
    printf 'admin-ticket namespaces="ragon-admin-ticket" %s\n' "$key" > "$work/signers"
    ssh-keygen -Y verify -f "$work/signers" -I admin-ticket -n ragon-admin-ticket \
        -s "$work/sig" < "$work/body" > /dev/null 2>&1 \
        || die "refused: the ticket is not signed by the pinned key"
    [ "$(wc -l < "$work/body")" -eq 6 ] || die "refused: malformed ticket"
    {
        IFS= read -r t_magic
        IFS= read -r t_job
        IFS= read -r t_node
        IFS= read -r t_verb
        IFS= read -r t_args
        IFS= read -r t_exp
    } < "$work/body"
    [ "$t_magic" = "ragon-admin-ticket v1" ] || die "refused: malformed ticket"
    job=${t_job#job: }
    exp=${t_exp#expires: }
    [ "$t_job" = "job: $job" ] && [ "$t_exp" = "expires: $exp" ] || die "refused: malformed ticket"
    case "$job" in "" | *[!A-Za-z0-9_-]*) die "refused: malformed ticket" ;; esac
    [ ${#job} -le 64 ] || die "refused: malformed ticket"
    case "$exp" in "" | *[!0-9]*) die "refused: malformed ticket" ;; esac
    [ ${#exp} -le 12 ] || die "refused: malformed ticket"
    [ "$t_node" = "node: $node" ] || die "refused: the ticket is for another node"
    [ "$t_verb" = "verb: $tverb" ] || die "refused: the ticket is for another verb"
    [ "$t_args" = "args: $(args_sha "$@")" ] || die "refused: the ticket is for other arguments"
    now=$(date +%s)
    [ "$exp" -ge "$now" ] || die "refused: the ticket has expired"
    [ "$exp" -le $((now + 600)) ] || die "refused: the ticket's life is too long"
    install -d -m 0700 -o root -g root @STATE_DIR@
    exec 9>> @USED_IDS@.lock
    flock 9
    [ -e @USED_IDS@ ] || install -m 0600 -o root -g root /dev/null @USED_IDS@
    awk -v now="$now" '$2 + 60 >= now' @USED_IDS@ > "$work/used"
    if awk -v j="$job" '$1 == j { found = 1 } END { exit !found }' "$work/used"; then
        die "refused: this job id was used"
    fi
    echo "$job $exp" >> "$work/used"
    cat "$work/used" > @USED_IDS@
    exec 9>&-
    mark_job
}
listed() {
    pinned_packages | grep -Fxq -- "$1"
}
service_user() {
    user=${SUDO_USER:-}
    case "$user" in
        "" | root | [!a-z_]* | *[!a-z0-9_-]*) die "run it through sudo as the node's user" ;;
    esac
    id "$user" > /dev/null
}

# The helper's own marker (root-owned, in a root-owned folder): `mark_job` writes one line
# "JOB PID START" (the job id, this process and its /proc start time) before a ticket verb runs,
# and the exit trap takes the line out again on success, failure, an exception or a signal. Only
# the helper writes it; no user-side code does. `power` refuses while it names a live job other
# than the ticket's own, so the reboot job itself is not refused. A line whose process is gone
# (a killed helper) is stale and ignored; a line nobody can parse, or a marker that is not a
# plain file, counts as a running job (the stricter reading); `--force` is the way past.
proc_start() {
    sed 's/.*) //' "/proc/$1/stat" 2> /dev/null | cut -d' ' -f20
}
mark_job() {
    [ ! -L @JOB_MARKER@ ] || return 0
    install -d -m 0755 -o root -g root "$(dirname @JOB_MARKER@)"
    mstart=$(proc_start $$)
    exec 8>> @JOB_MARKER@.lock
    flock 8
    marked=$job
    {
        if [ -f @JOB_MARKER@ ] && [ ! -L @JOB_MARKER@ ]; then
            head -c 4096 @JOB_MARKER@ | awk -v j="$job" 'NF && $1 != j'
        fi
        echo "$job $$ $mstart"
    } > @JOB_MARKER@.new
    chmod 0644 @JOB_MARKER@.new
    mv -f @JOB_MARKER@.new @JOB_MARKER@
    exec 8>&-
}
unmark_job() {
    [ -n "$marked" ] || return 0
    job_name=$marked
    marked=
    exec 8>> @JOB_MARKER@.lock
    flock 8
    if [ -f @JOB_MARKER@ ] && [ ! -L @JOB_MARKER@ ]; then
        head -c 4096 @JOB_MARKER@ | awk -v j="$job_name" 'NF && $1 != j' > @JOB_MARKER@.new
        if [ -s @JOB_MARKER@.new ]; then
            chmod 0644 @JOB_MARKER@.new
            mv -f @JOB_MARKER@.new @JOB_MARKER@
        else
            rm -f @JOB_MARKER@.new @JOB_MARKER@
        fi
    fi
    exec 8>&-
}
marker_line_live() {
    [ -n "$2" ] && [ -n "$3" ] || return 0
    case "$2$3" in *[!0-9]*) return 0 ;; esac
    [ "$(proc_start "$2")" = "$3" ]
}
other_job_running() {
    [ -e @JOB_MARKER@ ] || [ -L @JOB_MARKER@ ] || return 1
    [ -f @JOB_MARKER@ ] && [ ! -L @JOB_MARKER@ ] || return 0
    head -c 4096 @JOB_MARKER@ > "$work/marker"
    while read -r mjob mpid mstart _; do
        [ -n "$mjob" ] && [ "$mjob" != "$job" ] || continue
        if marker_line_live "$mjob" "$mpid" "$mstart"; then
            return 0
        fi
    done < "$work/marker"
    return 1
}

# Admin jobs also run as user units, `ragon-admin-job@<id>.service`, most of them without ever
# calling the helper. `power` asks the user's own manager (read-only `list-units`) for any such
# unit that is not the ticket's own job. The answer is user-controlled, so it can only add
# refusals, never open a path for root; a user who is not a valid sudo caller, a manager that does
# not answer or an output that cannot be read counts as a running job (fail closed).
user_job_running() {
    (service_user) 2> /dev/null || return 0
    user=${SUDO_USER:-}
    units=$(systemctl --user -M "$user@" list-units --plain --no-legend --all \
        --state=active,activating,deactivating,reloading,refreshing 'ragon-admin-job@*.service' \
        2> /dev/null) || return 0
    printf '%s\n' "$units" | awk -v own="ragon-admin-job@$job.service" \
        '$1 ~ /^ragon-admin-job@/ && $1 != own { found = 1 } END { exit !found }'
}

# The cluster's certificate authority (FRONTDOOR R35, R37). Its key is made here and never leaves
# @CLUSTER_CA_DIR@, which only root can enter. The primary's service asks for a signature through
# sudo: that protects the key from being copied, not the service from asking. So the profile is
# fixed here and only the public key is taken from a request: a node's certificate can never
# authenticate a client, which is how a node port tells the primary from another node.
ca_openssl() {
    openssl "$@" 2> "$work/log" || {
        tail -n 3 "$work/log" >&2
        die "openssl could not complete the certificate step"
    }
}
ca_open() {
    command -v openssl > /dev/null || die "openssl is not installed"
    umask 077
    install -d -m 0700 -o root -g root @STATE_DIR@
    [ ! -L @CLUSTER_CA_DIR@ ] || die "@CLUSTER_CA_DIR@ is a symbolic link"
    install -d -m 0700 -o root -g root @CLUSTER_CA_DIR@
    cd @CLUSTER_CA_DIR@
    exec 7>> lock
    flock 7
    # Here and not in /tmp: what a crash or a power cut left, a key too, goes at the next call.
    rm -rf work.* import.new
    work=$(mktemp -d "$PWD/work.XXXXXX")
    [ ! -d import.due ] || ca_import_finish
    install -d -m 0700 -o root -g root issued
    cat > "$work/conf" << 'RAGON_CA_END'
[ca]
default_ca = cluster
[cluster]
database = index.txt
new_certs_dir = issued
certificate = ca.pem
private_key = ca.key
crlnumber = crlnumber
rand_serial = yes
default_md = sha256
policy = names
unique_subject = no
crl_extensions = crl_extensions
[names]
organizationName = supplied
commonName = supplied
[crl_extensions]
authorityKeyIdentifier = keyid
[req]
distinguished_name = empty
[empty]
[authority]
basicConstraints = critical,CA:TRUE,pathlen:0
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
RAGON_CA_END
}
ca_date() {
    # A date openssl prints ("notAfter=Jan  1 00:00:00 2060 GMT") as digits that can be compared,
    # like `date +%Y%m%d%H%M%S`; nothing when there is none.
    openssl "$1" -in "$2" -noout "$3" 2> /dev/null | awk -F '[= :]+' 'NF == 8 {
        month = (index("JanFebMarAprMayJunJulAugSepOctNovDec", $2) + 2) / 3
        printf "%04d%02d%02d%02d%02d%02d", $7, month, $3, $4, $5, $6 }'
}
ca_due() {
    # Whether $2 cannot be read, ends within $5 or starts in the future, which a clock that was
    # wrong leaves behind. By `date` and not `-checkend`, so that one clock decides everything.
    start=$(ca_date "$1" "$2" "$3")
    end=$(ca_date "$1" "$2" "$4")
    [ -n "$start" ] && [ -n "$end" ] || return 0
    [ "$start" -gt "$(date -u +%Y%m%d%H%M%S)" ] \
        || [ "$end" -lt "$(date -u -d "$5" +%Y%m%d%H%M%S)" ]
}
ca_crl() {
    # Its end is far away on purpose: an outdated list would refuse every connection, and a new
    # one is pushed at each revocation, not fetched.
    # It starts long ago: the newest list also serves a machine whose clock was ahead when this
    # was made, and a clock that is behind. Its number tells which list is the later one.
    ca_openssl ca -config "$work/conf" -gencrl -out "$work/crl.pem" \
        -crl_lastupdate 20200101000000Z \
        -crl_nextupdate "$(date -u -d '36500 days' +%Y%m%d%H%M%SZ)"
    cp "$work/crl.pem" crl.new
    mv -f crl.new crl.pem
}
ca_fits() {
    # Whether the key in folder $1 is the one of the certificate beside it.
    public=$(openssl pkey -in "$1/ca.key" -pubout 2> /dev/null) && [ -n "$public" ] \
        && [ "$public" = "$(openssl x509 -in "$1/ca.pem" -pubkey -noout 2> /dev/null)" ]
}
ca_index_lost() {
    # openssl writes index.txt.attr with the first row, and no row is ever taken out.
    [ ! -e index.txt ] || { [ ! -s index.txt ] && [ -e index.txt.attr ]; }
}
ca_number() {
    # The next number of the list, above each of "$@". A node refuses a list with a lower number
    # than its own, and some may have been made after these were written down. They were fewer than
    # one a second, so the time is above them all, unless the clock was put back.
    number=0
    for held in "$@"; do
        case "$held" in "" | *[!0-9A-Fa-f]*) continue ;; esac
        [ ${#held} -le 12 ] || die "the number of the revocation list is damaged"
        [ $((0x$held)) -le "$number" ] || number=$((0x$held))
    done
    number=$((number + 1))
    now=$(date +%s)
    [ "$number" -gt "$now" ] || number=$now
    number=$(printf '%X' "$number")
    [ $((${#number} % 2)) -eq 0 ] || number=0$number
    printf '%s\n' "$number"
}
ca_listed() {
    # The number of the last list made here; nothing when there is none.
    openssl crl -in crl.pem -noout -crlnumber 2> /dev/null | sed 's/^crlNumber=\(0x\)*//'
}
ca_latest() {
    # The latest end of a certificate that is out and not revoked, in the form of ca_date. The
    # index has two digits for a year up to 2049.
    awk -F '\t' '$1 == "V" {
        end = $2; sub(/Z$/, "", end)
        if (length(end) == 12) end = (end < "5" ? "20" : "19") end
        if (end > last) last = end } END { print last }' index.txt
}
ca_init() {
    key=ca.key
    if [ -s index.txt ] || [ -n "$(ls -d ca.key ca.pem ca.copied crl.pem index.txt.attr issued/* 2> /dev/null)" ]; then
        # An authority that lost a part is never replaced in silence, which would cut off every
        # node, nor issued again: what is lost may be what says that it must not be.
        [ -s ca.key ] || die "the authority's key is missing; restore @CLUSTER_CA_DIR@ from the backup"
        [ -s ca.pem ] \
            || die "the authority's certificate is missing; restore @CLUSTER_CA_DIR@ from the backup"
        ca_fits . || die "the authority's key and certificate are damaged or do not belong together;" \
            "restore @CLUSTER_CA_DIR@ from the backup"
        # Without its database the authority would forget what it revoked.
        ! ca_index_lost \
            || die "the authority's database is missing; restore @CLUSTER_CA_DIR@ from the backup"
        [ -s crlnumber ] || { ca_number "$(ca_listed)" > number.new && mv -f number.new crlnumber; }
    else
        key=$work/ca.key
        ca_openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$key"
        : > index.txt
        echo 01 > crlnumber
    fi
    # Issued again with the same key and name while it still outlives every certificate it signs,
    # so what it signed stays valid. Not when its key was copied: root says so with the file
    # ca.copied (`sudo touch @CLUSTER_CA_DIR@/ca.copied`), and a new authority is then a person's.
    if [ -e ca.copied ]; then
        ! ca_due x509 ca.pem -startdate -enddate '0 days' \
            || die "the authority has ended, or is not valid yet, and is not issued again: its key is marked as copied"
        ! ca_due x509 ca.pem -startdate -enddate '1000 days' \
            || echo "ragon-node-root: the authority ends soon and is not issued again: its key is marked as copied" >&2
    elif latest=$(ca_latest) && { ca_due x509 ca.pem -startdate -enddate '1000 days' \
        || [ "${latest:-0}" -gt "$(ca_date x509 ca.pem -enddate)" ]; }; then
        # Thirty years, or longer when a certificate signed by a clock that was ahead ends later.
        end=$(date -u -d '30 years' +%Y%m%d%H%M%S)
        [ "${latest:-0}" -le "$end" ] || end=$latest
        id=$(openssl pkey -in "$key" -pubout -outform DER | sha256sum | cut -c1-16)
        # `req -x509` cannot set the start, so the authority signs its own request, with a
        # throwaway database: its own certificate is not one of those it can revoke.
        ca_openssl req -new -key "$key" -sha256 -config "$work/conf" \
            -subj "/O=ragon-cluster/CN=Ragon cluster $id" -out "$work/ca.csr"
        : > "$work/index.txt"
        sed -e "s|^database = .*|database = $work/index.txt|" \
            -e "s|^new_certs_dir = .*|new_certs_dir = $work|" "$work/conf" > "$work/self.conf"
        ca_openssl ca -selfsign -batch -notext -config "$work/self.conf" -keyfile "$key" \
            -in "$work/ca.csr" -extensions authority -out "$work/ca.pem" \
            -startdate "$(date -u -d '1 day ago' +%Y%m%d%H%M%SZ)" \
            -enddate "${end}Z"
        if [ "$key" = ca.key ]; then
            cp "$work/ca.pem" ca.new
            sync ca.new
            mv -f ca.new ca.pem
        else
            mkdir "$work/made"
            cp "$key" "$work/ca.pem" "$work/made/"
            ca_place "$work/made"
        fi
    fi
    # Long before its end, also when nobody was removed: past it every connection is refused.
    ! ca_due crl crl.pem -lastupdate -nextupdate '1000 days' || ca_crl
    [ ! -s revoke.due ] || ca_revoke "$(cat revoke.due)"
}
# The authority in a backup (FRONTDOOR R37). The backup is made by the primary's service, which
# must not get the key: the authority leaves this folder only encrypted to backup.pem, whose
# private half exists nowhere; it is computed from the backup passphrase at a restore.
ca_backup_key() {
    # The first certificate stays. Another one could be the service's own, so replacing it needs
    # a person with real root: `sudo rm @CLUSTER_CA_DIR@/backup.pem`.
    head -c 16384 > "$work/sent"
    [ -s "$work/sent" ] || return 0
    openssl x509 -in "$work/sent" -out "$work/backup.pem" 2> /dev/null \
        || die "refused: not a certificate"
    openssl x509 -in "$work/backup.pem" -noout -text | grep -q 'NIST CURVE: P-256$' \
        || die "refused: the backup key is not EC P-256"
    if [ -s backup.pem ]; then
        [ "$(openssl x509 -in backup.pem -pubkey -noout)" \
            = "$(openssl x509 -in "$work/backup.pem" -pubkey -noout)" ] \
            || die "refused: the authority is sealed with another backup passphrase"
        return 0
    fi
    cp "$work/backup.pem" backup.new
    mv -f backup.new backup.pem
}
ca_export() {
    [ -s backup.pem ] || die "no backup passphrase is set for the authority"
    # The list is one the restored authority replaces; the names are those ca_unseal takes.
    # The mark goes with the key. Only when it is set: an earlier helper does not know the name
    # and refuses such a backup, where it would otherwise issue a copied authority again.
    tar -cf "$work/authority.tar" ca.key ca.pem index.txt crlnumber backup.pem issued \
        $([ ! -e ca.copied ] || echo ca.copied)
    ca_openssl cms -encrypt -binary -aes-256-gcm -outform PEM -in "$work/authority.tar" \
        -out "$work/sealed" backup.pem
}
ca_unseal() {
    # Standard input, never an argument: the private key, then the sealed authority.
    head -c 67108864 > "$work/sent"
    awk '/^-----BEGIN PRIVATE KEY-----$/,/^-----END PRIVATE KEY-----$/' "$work/sent" > "$work/opener"
    awk '/^-----BEGIN CMS-----$/,/^-----END CMS-----$/' "$work/sent" > "$work/sealed"
    openssl cms -decrypt -binary -inform PEM -in "$work/sealed" -inkey "$work/opener" \
        -out "$work/authority.tar" 2> /dev/null \
        || die "refused: the passphrase does not open the authority in this backup"
    # What it holds is checked before it is unpacked: these names, plain files, one folder.
    tar -tvf "$work/authority.tar" > "$work/list" 2> /dev/null \
        || die "refused: the authority in this backup is damaged"
    tar -tf "$work/authority.tar" > "$work/names"
    ! grep -qv '^[-d]' "$work/list" || die "refused: the authority in this backup is damaged"
    ! grep -Eqv '^(ca\.key|ca\.pem|index\.txt|crlnumber|backup\.pem|ca\.copied|issued/([0-9A-F]+\.pem)?)$' \
        "$work/names" || die "refused: the authority in this backup is damaged"
    mkdir "$work/found"
    tar -xf "$work/authority.tar" -C "$work/found" --no-same-owner --no-same-permissions
    for name in ca.key ca.pem index.txt crlnumber backup.pem; do
        [ -f "$work/found/$name" ] || die "refused: the authority in this backup is damaged"
    done
    ca_check "$work/found"
    # Whose state is here: by its key, or by its certificate when the key is lost.
    mine=$(openssl pkey -in ca.key -pubout 2> /dev/null \
        || openssl x509 -in ca.pem -pubkey -noout 2> /dev/null || :)
    same=
    if [ "$mine" = "$(openssl pkey -in "$work/found/ca.key" -pubout)" ]; then
        same=part
        ! ca_fits . || ca_index_lost || same=whole
    elif [ -z "$mine" ] && [ -s index.txt ]; then
        # Its last list still shows whose database this is.
        openssl crl -in crl.pem -CAfile "$work/found/ca.pem" -noout 2>&1 | grep -q '^verify OK' \
            || die "refused: it cannot be told whose database is in @CLUSTER_CA_DIR@; move it away first"
        same=part
    elif [ -n "$mine" ]; then
        ! ca_index_lost || die "refused: the database of this machine's own authority is missing"
        # Replacing it would cut off the nodes that hold its certificates.
        ! awk -F '\t' '$1 == "V" && $6 ~ /^\/O=ragon-node\//' index.txt | grep -q . \
            || die "refused: this machine's own authority has given certificates to nodes"
    fi
    # Here, so that a check refuses what an import would.
    number=$(ca_number "$number" "$(cat crlnumber 2> /dev/null)" "$(ca_listed)")
}
ca_check() {
    # The authority unpacked in $1 is whole: what it lacks would stop a live one later. `-check`,
    # because a key file can name a public key that is not its own.
    openssl pkey -in "$1/ca.key" -check -noout > /dev/null 2>&1 && ca_fits "$1" \
        || die "refused: the authority in this backup is damaged: its key and certificate do not fit"
    # A serial is used as a file name, and a row that was cut short would name nobody.
    [ -z "$(tail -c 1 "$1/index.txt")" ] && awk -F '\t' '
        NF != 6 || $1 !~ /^[VRE]$/ || $4 !~ /^([0-9A-F][0-9A-F])+$/ { exit 1 }' "$1/index.txt" \
        || die "refused: the authority in this backup is damaged: its index"
    number=$(cat "$1/crlnumber")
    case "$number" in
        "" | *[!0-9A-Fa-f]* | ?????????????*)
            die "refused: the authority in this backup is damaged: the number of its list" ;;
    esac
    awk -F '\t' '$1 == "R" { print $4 }' "$1/index.txt" > "$work/serials"
    while read -r serial; do
        [ "$(openssl x509 -in "$1/issued/$serial.pem" -noout -serial 2> /dev/null)" \
            = "serial=$serial" ] \
            && openssl verify -no_check_time -CAfile "$1/ca.pem" -no-CApath -no-CAstore \
                "$1/issued/$serial.pem" > /dev/null 2>&1 \
            || die "refused: the authority in this backup is damaged:" \
                "a revoked certificate is missing or not its own"
    done < "$work/serials"
    # And openssl can make a revocation list of it. In a copy, because it counts the number up.
    mkdir "$work/tried"
    cp "$1/ca.key" "$1/ca.pem" "$1/index.txt" "$work/tried/"
    echo 01 > "$work/tried/crlnumber"
    (cd "$work/tried" && ca_crl) > /dev/null 2>&1 \
        || die "refused: the authority in this backup is damaged: its index"
}
ca_import() {
    # The same authority: what is here is newer than any backup of it, revocations included.
    # Only a mark is taken over, and none is ever taken away.
    if [ "$same" = whole ]; then
        [ ! -e "$work/found/ca.copied" ] || : > ca.copied
        return 0
    fi
    mkdir -p "$work/found/issued"
    # The same one that lost a part, or one that cannot be told: what is left here still counts.
    if [ "$same" = part ] && ! ca_index_lost; then
        cp index.txt "$work/found/index.txt"
        cp -R issued/. "$work/found/issued/"
    fi
    if [ -n "$same" ] || [ -z "$mine" ]; then
        [ ! -e ca.copied ] || : > "$work/found/ca.copied"
    fi
    printf '%s\n' "$number" > "$work/found/crlnumber"
    # See ca_index_lost.
    [ ! -s "$work/found/index.txt" ] || echo "unique_subject = no" > "$work/found/index.txt.attr"
    # An authority that no node knows is set aside, never deleted.
    mkdir "$work/found/aside"
    ca_place "$work/found"
}
ca_place() {
    # The note comes first, whole and on the disk: until import.due is there nothing live has
    # moved, and from then on every run, also one after a power cut, goes on to the end.
    sync -f "$1"
    mv "$1" import.due
    sync -f .
    ca_import_finish
}
ca_import_finish() {
    # A run that was cut off here is finished by the next one, before it does anything else.
    # First all that is here goes aside; once that folder has its own name, the new one moves in.
    if [ -d import.due/aside ]; then
        rmdir issued 2> /dev/null || :
        for name in ca.pem ca.key index.txt index.txt.attr crlnumber crl.pem backup.pem ca.copied issued; do
            [ ! -e "$name" ] || mv -f "$name" import.due/aside/
        done
        rmdir import.due/aside 2> /dev/null || mv import.due/aside "replaced.$(date +%s).$$"
    fi
    rm -f crl.pem
    [ ! -d import.due/issued ] || { rm -rf issued; mv import.due/issued issued; }
    for name in ca.copied index.txt index.txt.attr crlnumber backup.pem ca.key ca.pem; do
        [ ! -e "import.due/$name" ] || mv -f "import.due/$name" "$name"
    done
    rmdir import.due
}
ca_public() {
    # One key has several forms (compressed, explicit curve); this is the same text for all.
    openssl ec -pubin -conv_form uncompressed -param_enc named_curve 2> /dev/null
}
ca_sign() {
    head -c 16384 > "$work/request"
    openssl req -in "$work/request" -noout -verify > /dev/null 2>&1 \
        || die "refused: not a certificate request"
    openssl req -in "$work/request" -noout -text 2> /dev/null | grep -q 'NIST CURVE: P-256$' \
        || die "refused: the request's key is not EC P-256"
    # A key whose certificate was revoked may be in other hands. By key, not by name: a node that
    # was removed may be added again, and makes a new one.
    public=$(openssl req -in "$work/request" -noout -pubkey | ca_public) && [ -n "$public" ] \
        || die "refused: the request's key cannot be read"
    awk -F '\t' '$1 == "R" { print $4 }' index.txt > "$work/revoked"
    while read -r serial; do
        # It becomes a file name, and a restored index comes from outside.
        case "$serial" in "" | *[!0-9A-F]*) die "the authority's index is damaged" ;; esac
        held=$(openssl x509 -in "issued/$serial.pem" -noout -pubkey | ca_public) && [ -n "$held" ] \
            || die "a revoked certificate is missing; restore @CLUSTER_CA_DIR@ from the backup"
        [ "$held" != "$public" ] || die "refused: this key's certificate was revoked; make a new key"
    done < "$work/revoked"
    # Nothing ends later than the authority that signed it.
    end=$(date -u -d '825 days' +%Y%m%d%H%M%S)
    last=$(ca_date x509 ca.pem -enddate)
    [ "$end" -le "$last" ] || end=$last
    {
        echo "basicConstraints = critical,CA:FALSE"
        echo "keyUsage = critical,digitalSignature"
        echo "extendedKeyUsage = $2"
        echo "subjectAltName = $3"
        echo "authorityKeyIdentifier = keyid"
    } > "$work/profile"
    ca_openssl ca -batch -notext -config "$work/conf" -in "$work/request" -subj "$1" \
        -extfile "$work/profile" -out "$work/certificate" \
        -startdate "$(date -u -d '1 day ago' +%Y%m%d%H%M%SZ)" \
        -enddate "${end}Z"
    cat "$work/certificate"
}
ca_revoke() {
    # Noted until the new list is out: a run that is cut off is finished by the next one, whatever
    # that one was asked to do.
    printf '%s\n' "$1" > revoke.new
    mv -f revoke.new revoke.due
    awk -F '\t' -v s="$1" '$1 == "V" && $6 == s { print $4 }' index.txt > "$work/serials"
    while read -r serial; do
        ca_openssl ca -config "$work/conf" -revoke "issued/$serial.pem"
    done < "$work/serials"
    ca_crl
    rm -f revoke.due
}

# Pinned by `sudo ragon-admin host root-helper install` (spec §6.2 rule 1): the only copies of
# this content a verb may trust. Never read from a file the node's user can write.
@PINS@

[ $# -ge 1 ] || usage
verb=$1
shift
case "$verb" in
    probe | sysstat | earlyoom | swap | docker-group | bubblewrap | bwrap-profile | emergency-check)
        [ $# -eq 0 ] || usage
        ;;
    cluster-ca)
        [ $# -ge 1 ] || usage
        case "$1" in
            init | trust | revoke-primary | backup-key | export | check-import | import)
                [ $# -eq 1 ] || usage
                ;;
            sign-node | revoke-node)
                [ $# -eq 2 ] || usage
                case "$2" in "" | -* | *- | *[!A-Za-z0-9-]*) usage ;; esac
                [ ${#2} -le 63 ] || usage
                ;;
            sign-primary)
                [ $# -ge 2 ] && [ $# -le 17 ] || usage
                left=$#
                for name in "$@"; do
                    left=$((left - 1))
                    case "$name" in
                        "" | [!a-z0-9]* | *[!a-z0-9] | *[!a-z0-9.-]* | *..* | *.-* | *-.*) usage ;;
                        *@NODE_SUFFIX@)
                            # The primary's own node name, last and never alone. Its id is not held
                            # against the pinned one, which a restored backup leaves behind.
                            [ $# -ge 3 ] && [ "$left" -eq 0 ] || usage
                            label=${name%@NODE_SUFFIX@}
                            case "$label" in *.*) usage ;; esac
                            [ ${#label} -le 63 ] || usage
                            ;;
                    esac
                    [ ${#name} -le 253 ] || usage
                done
                ;;
            *) usage ;;
        esac
        ;;
    mdns-service)
        [ $# -eq 1 ] || usage
        case "$1" in on | off) ;; *) usage ;; esac
        ;;
    bridge-unit)
        [ $# -eq 2 ] || usage
        case "$1" in install | remove) ;; *) usage ;; esac
        case "$2" in "" | [!a-z]* | *[!a-z0-9-]*) usage ;; esac
        [ ${#2} -le 32 ] || usage
        ;;
    desktop-profile)
        [ $# -eq 1 ] && [ "$1" = load ] || usage
        ;;
    package)
        [ $# -eq 2 ] && [ "$1" = install ] || usage
        case "$2" in "" | [!a-z0-9]* | *[!a-z0-9+.-]*) usage ;; esac
        [ ${#2} -le 64 ] || usage
        ;;
    power)
        [ $# -ge 1 ] && [ $# -le 2 ] || usage
        case "$1" in reboot | poweroff) ;; *) usage ;; esac
        [ $# -eq 1 ] || [ "$2" = --force ] || usage
        ;;
    overlay-client)
        [ $# -eq 2 ] && [ "$1" = install ] || usage
        case "$2" in *[!0-9a-f]*) usage ;; esac
        [ ${#2} -eq 64 ] || usage
        ;;
    primary-key)
        [ $# -eq 2 ] && [ "$1" = set ] || usage
        [ "$(printf '%s\n' "$2" | wc -l)" -eq 1 ] || usage
        printf '%s\n' "$2" | grep -Eqx @KEY_PATTERN@ || usage
        ;;
    update-rollback)
        [ $# -eq 1 ] || usage
        case "$1" in "" | [!A-Za-z0-9]* | *[!A-Za-z0-9._-]*) usage ;; esac
        [ ${#1} -le 128 ] || usage
        ;;
    sysctl)
        [ $# -eq 1 ] || usage
        case "$1" in
@SYSCTL_CASES@
            *) usage ;;
        esac
        ;;
    *) usage ;;
esac
[ "$(id -u)" = 0 ] || die "must run as root (through sudo)"

case "$verb" in
    probe)
        echo ok
        ;;
    sysstat)
        apt-get install -y sysstat
        sed -i 's/^ENABLED=.*/ENABLED="true"/' /etc/default/sysstat
        systemctl enable --now sysstat
        ;;
    earlyoom)
        command -v earlyoom >/dev/null || apt-get install -y earlyoom
        printf '%s\n' @EARLYOOM_LINE@ > @EARLYOOM_DEFAULTS@
        systemctl enable earlyoom
        systemctl restart earlyoom
        ;;
    swap)
        f=@SWAP_FILE@
        [ ! -L "$f" ] || die "$f is a symbolic link"
        have_kb=$(df -Pk / | awk 'NR == 2 { print $4 }')
        [ -e "$f" ] && have_kb=$((have_kb + $(du -k --apparent-size "$f" | cut -f1)))
        [ "$have_kb" -ge @SWAP_NEED_KB@ ] || die "not enough free disk for a @SWAP_SIZE@ swap file"
        if awk -v f="$f" '$1 == f { found = 1 } END { exit !found }' /proc/swaps; then
            used_kb=$(awk -v f="$f" '$1 == f { print $4 }' /proc/swaps)
            free_kb=$(awk '$1 == "MemAvailable:" { print $2 }' /proc/meminfo)
            [ "$used_kb" -le $((free_kb - 4194304)) ] || die "what is swapped out would not fit back into memory"
            swapoff "$f"
        elif [ -e "$f" ]; then
            grep -Eq "^$f[[:space:]]+[^[:space:]]+[[:space:]]+swap([[:space:]]|\$)" @FSTAB@ \
                || [ "$(blkid -p -o value -s TYPE "$f" || true)" = swap ] \
                || die "$f exists but is not a swap file"
        fi
        fallocate -l @SWAP_SIZE@ "$f"
        chmod 600 "$f"
        mkswap "$f"
        swapon "$f"
        if ! grep -q "^$f[[:space:]]" @FSTAB@; then
            {
                if [ -n "$(tail -c 1 @FSTAB@)" ]; then printf '\n'; fi
                printf '%s\n' "$f none swap sw 0 0"
            } >> @FSTAB@
        fi
        ;;
    sysctl)
        name=$1
        case "$name" in
@SYSCTL_VALUES@
        esac
        [ "$(sysctl -n "$name")" -ge "$wanted" ] && exit 0
        line="$name=$wanted"
        sysctl -w "$line"
        grep -qx "$line" @SYSCTL_FILE@ 2>/dev/null || echo "$line" >> @SYSCTL_FILE@
        ;;
    docker-group)
        user=${SUDO_USER:-}
        case "$user" in
            "" | root | [!a-z_]* | *[!a-z0-9_-]*) die "run it through sudo as the node's user" ;;
        esac
        id "$user" >/dev/null
        usermod -aG docker "$user"
        ;;
    bubblewrap)
        apt-get install -y bubblewrap
        ;;
    bwrap-profile)
        [ "$(readlink -f "$(command -v bwrap)")" = @BWRAP@ ] || die "bwrap is not @BWRAP@"
        for other in @APPARMOR_DIR@/*; do
            [ "$other" = @PROFILE_PATH@ ] && continue
            [ -f "$other" ] || continue
            attaches='^[[:space:]]*profile[[:space:]]+[^[:space:]]+[[:space:]]+"?@BWRAP@"?([[:space:]]|$)'
            if grep -Eq "$attaches" "$other"; then
                die "$other already attaches to @BWRAP@; run ragon-admin host setup in a terminal"
            fi
        done
        staged=$(mktemp)
        cat > "$staged" <<'@PROFILE_END@'
@PROFILE@@PROFILE_END@
        install -m 644 -o root -g root "$staged" @PROFILE_PATH@
        rm -f "$staged"
        apparmor_parser -r @PROFILE_PATH@
        ;;
    cluster-ca)
        # No ticket: the primary's own service asks, on the machine that holds the authority.
        ca_open
        step=$1
        # Before ca_init, which would make a new authority where there is none.
        case "$step" in
            check-import | import)
                ca_unseal
                [ "$step" = import ] || { cat "$work/found/ca.pem"; exit 0; }
                ca_import
                ;;
        esac
        ca_init
        case "$step" in
            backup-key)
                ca_backup_key
                cat ca.pem
                [ ! -s backup.pem ] || cat backup.pem
                exit 0
                ;;
            export)
                ca_export
                cat ca.pem backup.pem "$work/sealed"
                exit 0
                ;;
            sign-node)
                ca_sign "/O=ragon-node/CN=$2" serverAuth "DNS:$2@NODE_SUFFIX@"
                ;;
            sign-primary)
                shift
                names=
                for name in "$@"; do names="$names${names:+,}DNS:$name"; done
                ca_sign "/O=ragon-primary/CN=ragon-primary" serverAuth,clientAuth "$names"
                ;;
            revoke-node) ca_revoke "/O=ragon-node/CN=$2" ;;
            revoke-primary) ca_revoke "/O=ragon-primary/CN=ragon-primary" ;;
        esac
        case "$step" in sign-*) ;; *) cat ca.pem crl.pem ;; esac
        ;;
    emergency-check)
        # No ticket: it runs when the primary is down, and compares a code with the root-owned
        # file the real sudo wrote (hash, expiry), uses it up and says only match or no match.
        code=$(head -c 256 | tr -d '\n')
        install -d -m 0700 -o root -g root @STATE_DIR@
        exec 8>> @EMERGENCY_FILE@.lock
        flock 8
        [ -f @EMERGENCY_FILE@ ] && [ ! -L @EMERGENCY_FILE@ ] || { echo "no match"; exit 1; }
        read -r want expires < @EMERGENCY_FILE@ || true
        now=$(date +%s)
        case "$expires" in "" | *[!0-9]*) expires=0 ;; esac
        if [ "$expires" -lt "$now" ]; then
            rm -f @EMERGENCY_FILE@ @EMERGENCY_FAILS@
            echo "no match"
            exit 1
        fi
        # The attempt is counted and written before the code is compared, under the lock, so
        # parallel calls cannot share one count; a count that cannot be written refuses.
        fails=$(cat @EMERGENCY_FAILS@ 2>/dev/null || echo 0)
        case "$fails" in "" | *[!0-9]*) fails=0 ;; esac
        fails=$((fails + 1))
        tmp=@EMERGENCY_FAILS@.new
        if ! { echo "$fails" > "$tmp" && mv -f "$tmp" @EMERGENCY_FAILS@; } 2>/dev/null; then
            rm -f "$tmp" 2>/dev/null || true
            echo "no match"
            exit 1
        fi
        have=$(printf '%s' "$code" | sha256sum | cut -d' ' -f1)
        if [ -n "$code" ] && [ "$have" = "$want" ] && [ "$fails" -le 5 ]; then
            rm -f @EMERGENCY_FILE@ @EMERGENCY_FAILS@
            echo match
            exit 0
        fi
        if [ "$fails" -ge 5 ]; then
            rm -f @EMERGENCY_FILE@ @EMERGENCY_FAILS@
        fi
        echo "no match"
        exit 1
        ;;
    mdns-service)
        work=$(mktemp -d)
        need_ticket mdns-service "$@"
        case "$1" in
            on)
                pinned_mdns_service > "$work/service"
                [ -s "$work/service" ] || die "no service file is pinned"
                service_user
                install -m 0644 -o "$user" -g root "$work/service" @SERVICE_PATH@
                ;;
            off)
                rm -f @SERVICE_PATH@
                ;;
        esac
        systemctl reload avahi-daemon
        ;;
    bridge-unit)
        work=$(mktemp -d)
        need_ticket bridge-unit "$@"
        unit="ragon-signal@$2.service"
        if [ "$1" = remove ]; then
            systemctl disable --now "$unit" || true
            exit 0
        fi
        service_user
        home=$(getent passwd "$user" | cut -d: -f6)
        [ -n "$home" ] && [ -d "$home" ] || die "no home folder for $user"
        for rel in @RELEASE_BIN@ @RELEASE_SUMS@ @RELEASE_SUMS@.sig; do
            [ -f "$home/$rel" ] && [ ! -L "$home/$rel" ] || die "$home/$rel is missing or a link"
        done
        # Copies first: what is checked is what is installed, whatever the user does after.
        head -c 268435456 < "$home/"@RELEASE_BIN@ > "$work/binary"
        head -c 1048576 < "$home/"@RELEASE_SUMS@ > "$work/sums"
        head -c 65536 < "$home/"@RELEASE_SUMS@.sig > "$work/sums.sig"
        : > "$work/release-signers"
        pinned_release_keys | while read -r type blob _; do
            [ -n "$type" ] && echo "release namespaces=\"ragon-release\" $type $blob"
        done > "$work/release-signers"
        [ -s "$work/release-signers" ] || die "no release key is pinned"
        ssh-keygen -Y verify -f "$work/release-signers" -I release -n ragon-release \
            -s "$work/sums.sig" < "$work/sums" > /dev/null 2>&1 \
            || die "SHA256SUMS is not signed by the release key"
        want=$(awk '$2 == "ragon-signal" || $2 == "*ragon-signal" { print $1; exit }' "$work/sums")
        have=$(sha256sum "$work/binary" | cut -d' ' -f1)
        [ -n "$want" ] && [ "$want" = "$have" ] || die "the bridge binary is not the one SHA256SUMS lists"
        pinned_bridge_unit > "$work/unit"
        install -D -m 0755 -o root -g root "$work/binary" @BRIDGE_BINARY@
        install -m 0644 -o root -g root "$work/unit" @BRIDGE_UNIT_PATH@
        systemctl daemon-reload
        systemctl enable --now "$unit"
        ;;
    desktop-profile)
        work=$(mktemp -d)
        need_ticket desktop-profile "$@"
        pinned_desktop_profile > "$work/profile"
        [ -s "$work/profile" ] || die "no desktop profile is pinned"
        install -m 0644 -o root -g root "$work/profile" @DESKTOP_PROFILE_PATH@
        apparmor_parser -r @DESKTOP_PROFILE_PATH@
        ;;
    package)
        work=$(mktemp -d)
        need_ticket package "$@"
        listed "$2" || die "$2 is not on the helper's package list"
        apt-get install -y "$2"
        ;;
    power)
        work=$(mktemp -d)
        need_ticket power "$@"
        if [ "${2:-}" != --force ] && { other_job_running || user_job_running; }; then
            die "refused: a job is running (the ticket does not name --force)"
        fi
        systemctl "$1"
        ;;
    overlay-client)
        work=$(mktemp -d)
        need_ticket overlay-client "$@"
        [ -s "$work/payload" ] || die "no CA on standard input"
        [ "$(grep -c 'BEGIN CERTIFICATE' "$work/payload")" -eq 1 ] || die "the CA is not one certificate"
        [ "$(head -n1 "$work/payload")" = "-----BEGIN CERTIFICATE-----" ] \
            || die "the CA is not a PEM certificate"
        [ "$(sha256sum "$work/payload" | cut -d' ' -f1)" = "$2" ] \
            || die "refused: the CA is not the one the ticket names"
        listed @OVERLAY_PACKAGE@ || die "the overlay client is not on the helper's package list"
        apt-get install -y @OVERLAY_PACKAGE@
        install -D -m 0644 -o root -g root "$work/payload" @OVERLAY_CA_PATH@
        ;;
    primary-key)
        work=$(mktemp -d)
        need_ticket primary-key "$@"
        awk -v key="$2" '
            /^pinned_ticket_key\(\) \{$/ { print; getline; print; print key; skip = 1; next }
            skip && $0 == "@PIN_END@" { skip = 0 }
            skip { next }
            { print }
        ' @HELPER_PATH@ > "$work/helper"
        sh -n "$work/helper"
        staged=@HELPER_PATH@.$$.tmp
        install -m 0755 -o root -g root "$work/helper" "$staged"
        mv -f "$staged" @HELPER_PATH@
        ;;
    update-rollback)
        work=$(mktemp -d)
        need_ticket update-rollback "$@"
        [ -x @RESCUE_PATH@ ] || die "this node keeps no previous version"
        systemd-run --quiet --collect --unit=@RESCUE_UNIT@ @RESCUE_PATH@ --rollback --yes "--to=$1" "--job=$job"
        ;;
esac
"""


class HostRootHelper:
    """Renders the root helper a role node's sudoers allows, and installs, removes and reports it.

    The paths and the root ids are class attributes so a test points them at its own folder and
    user; the product never changes them.
    """

    helper_path: str = HELPER_PATH
    sudoers_path: str = SUDOERS_PATH
    desktop_release_binary: Path = DESKTOP_RELEASE_BINARY
    root_uid: int = 0
    root_gid: int = 0
    # The folder chain is checked from each file's folder up to this one, inclusive.
    trust_root: str = "/"

    @classmethod
    def render(
        cls,
        ticket_key: str | None = None,
        desktop_profile: str = "",
        node_id: str | None = None,
        mdns_service: str = "",
    ) -> str:
        """Return the helper script, with host setup's values and the pinned content written in.

        Args:
            ticket_key: The primary's `admin-ticket` OpenSSH public key; None pins none, and
                every verb that needs a ticket is then refused.
            desktop_profile: The desktop sandbox profile text; empty pins none.
            node_id: The node's id, which a ticket must name; None pins none (every ticket verb
                is then refused).
            mdns_service: The text `mdns-service on` writes; empty pins none.

        Returns:
            str: The file installed at `HELPER_PATH`.

        Raises:
            HelperRefusedError: A ticket key that is not one OpenSSH public key line, or pinned
                content that holds the block's end marker.
        """
        from dreamference.chat.desktop_installer import APPARMOR_PROFILE_PATH
        from dreamference.node.cluster_tls import NODE_SUFFIX
        from dreamference.node.node_service_file import NodeServiceFile
        from dreamference.vllm_server.host_safety_setup import (
            EARLYOOM_DEFAULTS,
            FSTAB,
            SWAP_DISK_MARGIN_GB,
            SWAP_FILE,
            SYSCTL_FILE,
        )
        from dreamference.vllm_server.sandbox_prerequisite import (
            APPARMOR_DIR,
            PROFILE_PATH,
            SandboxPrerequisite,
        )
        from dreamference.vllm_server.vllm_server_manager import (
            EARLYOOM_ARGS,
            MIN_SWAP_GB,
            WATERMARK_SCALE_FACTOR,
            VLLMServerManager,
        )

        sysctls = {
            "vm.min_free_kbytes": VLLMServerManager.min_free_kbytes(),
            "vm.watermark_scale_factor": WATERMARK_SCALE_FACTOR,
        }
        values = {
            "VERBS": "|".join(VERB_USAGE.get(verb, verb) for verb in VERBS),
            "SYSCTL_CASES": "\n".join(f"            {name}) ;;" for name in sysctls),
            "SYSCTL_VALUES": "\n".join(
                f"            {name}) wanted={int(value)} ;;" for name, value in sysctls.items()
            ),
            "EARLYOOM_LINE": shlex.quote(f'EARLYOOM_ARGS="{EARLYOOM_ARGS}"'),
            "EARLYOOM_DEFAULTS": shlex.quote(EARLYOOM_DEFAULTS),
            "SWAP_FILE": shlex.quote(SWAP_FILE),
            "SWAP_SIZE": f"{MIN_SWAP_GB:.0f}G",
            "SWAP_NEED_KB": str(int((MIN_SWAP_GB + SWAP_DISK_MARGIN_GB) * 1024 * 1024)),
            "FSTAB": shlex.quote(FSTAB),
            "SYSCTL_FILE": shlex.quote(SYSCTL_FILE),
            "BWRAP": BWRAP,
            "RESCUE_PATH": shlex.quote(RESCUE_PATH),
            "RESCUE_UNIT": RESCUE_UNIT,
            "APPARMOR_DIR": shlex.quote(APPARMOR_DIR),
            "PROFILE_PATH": shlex.quote(PROFILE_PATH),
            "PROFILE": SandboxPrerequisite.profile_text(BWRAP),
            "PROFILE_END": PROFILE_END,
            "PIN_END": PIN_END,
            "HELPER_PATH": shlex.quote(cls.helper_path),
            "KEY_PATTERN": shlex.quote(SSH_PUBLIC_KEY_ERE),
            "STATE_DIR": shlex.quote(STATE_DIR),
            "USED_IDS": shlex.quote(USED_IDS),
            "EMERGENCY_FILE": shlex.quote(EMERGENCY_FILE),
            "EMERGENCY_FAILS": shlex.quote(EMERGENCY_FAILS),
            "CLUSTER_CA_DIR": shlex.quote(CLUSTER_CA_DIR),
            "NODE_SUFFIX": NODE_SUFFIX,
            "JOB_MARKER": shlex.quote(JOB_MARKER),
            "SERVICE_PATH": shlex.quote(str(NodeServiceFile.service_path)),
            "BRIDGE_BINARY": shlex.quote(BRIDGE_BINARY),
            "BRIDGE_UNIT_PATH": shlex.quote(BRIDGE_UNIT_PATH),
            "DESKTOP_PROFILE_PATH": shlex.quote(
                DESKTOP_RELEASE_PROFILE_PATH
                if cls._normalized_desktop_profile(desktop_profile) == DESKTOP_RELEASE_PROFILE
                else APPARMOR_PROFILE_PATH
            ),
            "OVERLAY_CA_PATH": shlex.quote(OVERLAY_CA_PATH),
            "OVERLAY_PACKAGE": shlex.quote(OVERLAY_PACKAGE),
            "RELEASE_BIN": shlex.quote(RELEASE_BIN),
            "RELEASE_SUMS": shlex.quote(RELEASE_SUMS),
        }
        text = TEMPLATE
        for key, value in values.items():
            text = text.replace(f"@{key}@", value)
        if PROFILE_END in values["PROFILE"] or re.search(r"@(?!PINS@)[A-Z_]+@", text):
            raise ValueError("the helper's template was not filled")
        # Last, so nothing in the pinned text is ever taken for a placeholder.
        return text.replace(
            "@PINS@", cls._render_pins(ticket_key, desktop_profile, node_id, mdns_service)
        )

    @classmethod
    def pins(
        cls,
        ticket_key: str | None,
        desktop_profile: str,
        node_id: str | None = None,
        mdns_service: str = "",
    ) -> dict[str, str]:
        """Return the pinned content by name, as `render` writes it.

        Args:
            ticket_key: See `render`.
            desktop_profile: See `render`.
            node_id: See `render`.
            mdns_service: See `render`.

        Returns:
            dict[str, str]: One text per name of `PINS`, each empty or ending in a newline.

        Raises:
            HelperRefusedError: See `render`.
        """
        from dreamference.hardware.adapter_signature import RELEASE_KEYS

        if ticket_key is not None and not SSH_PUBLIC_KEY.fullmatch(ticket_key.strip()):
            raise HelperRefusedError("ticket_key")
        if node_id is not None and not NODE_ID.fullmatch(node_id):
            raise ValueError(f"not a node id: {node_id!r}")
        texts = {
            "release_keys": "".join(f"{key}\n" for key in RELEASE_KEYS),
            "ticket_key": "" if ticket_key is None else ticket_key.strip() + "\n",
            "desktop_profile": cls._normalized_desktop_profile(desktop_profile),
            "packages": "".join(f"{name}\n" for name in PACKAGES),
            "node_id": "" if node_id is None else node_id + "\n",
            "mdns_service": mdns_service.rstrip("\n") + "\n" if mdns_service else "",
            "bridge_unit": BRIDGE_UNIT_TEXT,
        }
        for name, text in texts.items():
            if PIN_END in text.splitlines() or NUL in text:
                raise HelperRefusedError("pin_text", name=name)
        return texts

    @staticmethod
    def _normalized_desktop_profile(desktop_profile: str) -> str:
        return desktop_profile.rstrip("\n") + "\n" if desktop_profile else ""

    @classmethod
    def _render_pins(
        cls,
        ticket_key: str | None,
        desktop_profile: str,
        node_id: str | None,
        mdns_service: str,
    ) -> str:
        blocks = [
            f"pinned_{name}() {{\n    cat <<'{PIN_END}'\n{text}{PIN_END}\n}}"
            for name, text in cls.pins(ticket_key, desktop_profile, node_id, mdns_service).items()
        ]
        return "\n".join(blocks)

    @classmethod
    def installed_pins(cls, text: str) -> dict[str, str]:
        """Read the pinned content back from a helper's text.

        Args:
            text: An installed helper.

        Returns:
            dict[str, str]: The pinned texts by name; a name the copy does not pin is absent.
        """
        return {
            match.group(1): match.group(2)
            for match in PIN_BLOCK.finditer(text)
            if match.group(1) in PINS
        }

    @classmethod
    def fingerprints(cls, pinned: dict[str, str]) -> dict[str, list[str] | str | None]:
        """Return what `status` shows of the pinned content: key fingerprints and text digests.

        Keys are shown as `ssh-keygen -l` does (`SHA256:` and the unpadded base64 of the key
        blob's SHA-256); the profile and the package list as `sha256:` and their hex digest.

        Args:
            pinned: The pinned texts by name (`installed_pins`).

        Returns:
            dict[str, list[str] | str | None]: `release_keys` (a list), `ticket_key`,
            `desktop_profile` and `packages`; None for what is not pinned; a key that cannot be
            read shows as "unreadable". The node id, the service file and the bridge unit are
            pinned too and read by `installed_pins`; the command module shows only these four.
        """

        def key_print(line: str) -> str:
            try:
                blob = base64.b64decode(line.split()[1], validate=True)
            except (ValueError, binascii.Error):
                return UNREADABLE_KEY
            digest = base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")
            return f"SHA256:{digest}"

        def text_print(text: str | None) -> str | None:
            if not text:
                return None
            return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()

        keys = [
            line
            for line in pinned.get("release_keys", "").splitlines()
            if SSH_PUBLIC_KEY.fullmatch(line)
        ]
        ticket = pinned.get("ticket_key", "").strip()
        return {
            "release_keys": [key_print(line) for line in keys],
            "ticket_key": key_print(ticket) if SSH_PUBLIC_KEY.fullmatch(ticket) else None,
            "desktop_profile": text_print(pinned.get("desktop_profile")),
            "packages": text_print(pinned.get("packages")),
        }

    @classmethod
    def desktop_profile(cls) -> str:
        """Return the built-in profile for a trusted system desktop release.

        Returns:
            str: The AppArmor profile text, or "" when the system binary is absent or unsafe.
        """
        binary = cls.desktop_release_binary
        try:
            cls._trusted_directory(binary.parent)
            info = binary.lstat()
        except (HelperRefusedError, OSError):
            return ""
        if (
            stat.S_ISREG(info.st_mode)
            and info.st_uid == cls.root_uid
            and info.st_mode & stat.S_IXOTH
            and not info.st_mode & (stat.S_IWGRP | stat.S_IWOTH)
        ):
            return DESKTOP_RELEASE_PROFILE
        return ""

    @classmethod
    def user_node_id(cls, user: str) -> str | None:
        """Return the node id in `user`'s `node-id` file, or None when there is none to pin.

        Args:
            user: The node's account.

        Returns:
            str | None: The id when the file holds one valid id.
        """
        import pwd

        try:
            home = Path(pwd.getpwnam(user).pw_dir)
            with (home / ".config" / "dreamference" / "node-id").open(encoding="utf-8") as handle:
                found = handle.read(256).strip()
        except (KeyError, OSError, UnicodeDecodeError):
            return None
        return found if NODE_ID.fullmatch(found) else None

    @classmethod
    def mdns_service_text(cls, node_id: str) -> str:
        """Return the service file `mdns-service on` writes: stopped, with the model port only.

        `server start` rewrites it in place afterwards, as it does the file `node enable` makes.

        Args:
            node_id: The node's id.

        Returns:
            str: The Avahi service file's text.
        """
        from dreamference import __version__
        from dreamference.config.ports import DEFAULT_MODEL_PORT
        from dreamference.node.node_service_file import NodeServiceFile

        return NodeServiceFile.render(DEFAULT_MODEL_PORT, node_id, __version__, "stopped")

    @classmethod
    def install(
        cls,
        user: str,
        ticket_key: str | None = None,
        desktop_profile: str | None = None,
        node_id: str | None = None,
    ) -> list[str]:
        """Install the helper, then the drop-in that lets `user` run it (and nothing else) as root.

        The helper goes first, so the drop-in never names a file that is not there yet. A file
        is kept only when its text is as rendered and it is safe (`_installed`); every folder up
        to `/` must be root's alone before anything is written or kept.

        Args:
            user: The node's account (sudo's `SUDO_USER`).
            ticket_key: The primary's `admin-ticket` public key to pin; None keeps the one the
                installed (safe) copy pins, if any.
            desktop_profile: The desktop sandbox profile text to pin; None renders this node's.
            node_id: The node's id to pin (the id a ticket must name); None keeps the installed
                (safe) copy's, else reads `user`'s `node-id` file.

        Returns:
            list[str]: The paths written; empty when both were already as rendered.

        Raises:
            HelperRefusedError: A refused user name, an untrusted folder, or a failed check.
            OSError: A write the system refused.
        """
        from dreamference.node.node_role_provisioner import NodeRoleProvisioner

        if user == ROOT:
            raise HelperRefusedError("root_user")
        try:
            sudoers = NodeRoleProvisioner.render_sudoers(user)
        except ValueError as error:
            raise HelperRefusedError("user_name", user=user) from error
        for path in (cls.helper_path, cls.sudoers_path):
            cls._trusted_directory(Path(path).parent)
        text, safe = cls._installed(cls.helper_path, 0o755)
        kept = cls.installed_pins(text) if text is not None and safe else {}
        if ticket_key is None:
            ticket_key = kept.get("ticket_key", "").strip() or None
        if node_id is None:
            node_id = kept.get("node_id", "").strip() or cls.user_node_id(user)
        if desktop_profile is None:
            desktop_profile = cls.desktop_profile()
        wanted = cls.render(
            ticket_key, desktop_profile, node_id, cls.mdns_service_text(node_id) if node_id else ""
        )
        changed = []
        if not safe or text != wanted:
            cls._write(cls.helper_path, wanted, 0o755, [SH, "-n"])
            changed.append(cls.helper_path)
        # Checked again after the write: the drop-in is written only for a safe, current helper.
        text, safe = cls._installed(cls.helper_path, 0o755)
        if not safe or text != wanted:
            raise HelperRefusedError("helper_unsafe", path=cls.helper_path)
        current, safe = cls._installed(cls.sudoers_path, 0o440)
        if not safe or current != sudoers:
            cls._write(cls.sudoers_path, sudoers, 0o440, [VISUDO, "-cf"])
            changed.append(cls.sudoers_path)
        return changed

    @classmethod
    def broad_grants(cls, folder: str | None = None) -> list[str]:
        """List the sudoers files that grant `NOPASSWD: ALL` (as the role run warns; root reads).

        Args:
            folder: The sudoers folder; the drop-in's own folder when None.

        Returns:
            list[str]: The files, sorted; never changed here.
        """
        from dreamference.node.node_role_provisioner import NOPASSWD_ALL

        # NOPASSWD_ALL is grep -E with POSIX classes; Python's re reads [[:space:]] differently.
        pattern = re.compile(NOPASSWD_ALL.replace("[[:space:]]", r"\s"))
        base = Path(folder or Path(cls.sudoers_path).parent)
        found = []
        for path in sorted([base.parent / "sudoers", *(base.iterdir() if base.is_dir() else [])]):
            try:
                lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
            except OSError:
                continue
            if any(pattern.search(line) for line in lines):
                found.append(str(path))
        return found

    @classmethod
    def remove(cls) -> list[str]:
        """Remove the drop-in, then the helper: the grant goes before the file it names.

        Returns:
            list[str]: The paths removed; empty when neither was there.

        Raises:
            ValueError: A path that is there but is not a regular file.
        """
        removed = []
        for path in (cls.sudoers_path, cls.helper_path):
            target = Path(path)
            try:
                mode = target.lstat().st_mode
            except FileNotFoundError:
                continue
            if not stat.S_ISREG(mode):
                raise HelperRefusedError("not_regular", path=path)
            target.unlink()
            removed.append(path)
        return removed

    @classmethod
    def status(cls) -> dict[str, Any]:
        """Report the helper without root: whether it is there, current, allowed, and its verbs.

        Returns:
            dict[str, Any]: `installed`, `current` (None when absent), `verbs` (read from the
            installed copy's usage line), `sudoers` (None when this user may not look),
            `works` (`sudo -n <helper> probe` succeeds), `path`, `safe` (a regular file owned
            by root, mode 0755, in folders only root may write; None when absent; `current` is
            False when it is not) and `pins` (the fingerprints of the pinned content).
        """
        text, safe = cls._installed(cls.helper_path, 0o755)
        if safe:
            try:
                cls._trusted_directory(Path(cls.helper_path).parent)
            except (ValueError, OSError):
                safe = False
        installed = text is not None
        pinned = cls.installed_pins(text) if text is not None else {}
        verbs: list[str] = []
        if text is not None and (match := USAGE_LINE.search(text)):
            verbs = [usage.split()[0] for usage in match.group(1).split("|") if usage.split()]
        # sudoers.d is root:root 0750 on Ubuntu: a user who may not look gets None, not False.
        sudoers: bool | None
        try:
            Path(cls.sudoers_path).stat()
            sudoers = True
        except FileNotFoundError:
            sudoers = False
        except OSError:
            sudoers = None
        current: bool | None = None
        if text is not None:
            try:
                rendered = cls.render(
                    pinned.get("ticket_key", "").strip() or None,
                    pinned.get("desktop_profile", ""),
                    pinned.get("node_id", "").strip() or None,
                    pinned.get("mdns_service", ""),
                )
            except ValueError:
                rendered = None
            current = safe and text == rendered
        return {
            "path": cls.helper_path,
            "installed": installed,
            "safe": safe if installed else None,
            "current": current,
            "pins": cls.fingerprints(pinned) if installed else None,
            "verbs": verbs,
            "sudoers": sudoers,
            "works": installed and cls.probe(),
        }

    @classmethod
    def probe(cls) -> bool:
        """Return True when `sudo -n <helper> probe` succeeds: sudo runs it without asking.

        Returns:
            bool: Whether the probe exited 0.
        """
        try:
            return (
                subprocess.run(
                    ["sudo", "-n", cls.helper_path, "probe"],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=SUDO_PROBE_TIMEOUT_S,
                    check=False,
                ).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def supported(cls) -> bool:
        """Return True on Linux, the only system the helper's commands are written for.

        Returns:
            bool: Whether this machine can take the helper.
        """
        return sys.platform.startswith("linux")

    @classmethod
    def _installed(cls, path: str, mode: int) -> tuple[str | None, bool]:
        """Read a file without following a link, and say whether it is safe as installed.

        Safe: a regular file owned by root with exactly `mode`. The text and the check come
        from the same open file, so a swap between them changes nothing.
        """
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except OSError:
            # Absent, a link (ELOOP), or not readable by this user (the 0440 drop-in).
            return None, False
        with os.fdopen(fd, "rb") as handle:
            info = os.fstat(handle.fileno())
            safe = (
                stat.S_ISREG(info.st_mode)
                and info.st_uid == cls.root_uid
                and stat.S_IMODE(info.st_mode) == mode
            )
            if not stat.S_ISREG(info.st_mode):
                return None, False
            try:
                return handle.read().decode("utf-8"), safe
            except (OSError, UnicodeDecodeError):
                return None, False

    @classmethod
    def _trusted_directory(cls, directory: Path) -> None:
        """Refuse unless every folder from `directory` up to `trust_root` is root's alone.

        sudo checks the drop-in's owner and mode but none of the folders above the helper, so a
        folder the node's user may write anywhere on the way lets it swap the helper.
        """
        folder = Path(directory).absolute()
        top = Path(cls.trust_root).absolute()
        while True:
            info = folder.lstat()
            reason = cls.folder_refusal(stat.S_ISDIR(info.st_mode), info.st_uid, info.st_mode)
            if reason:
                raise HelperRefusedError(reason, path=str(folder))
            if folder == top or folder.parent == folder:
                return
            folder = folder.parent

    @classmethod
    def folder_refusal(cls, is_directory: bool, uid: int, mode: int) -> str | None:
        """Say why one folder on the way to the helper is not root's alone (None when it is).

        The one rule behind `_trusted_directory`, also used by the role run, which reads the
        same facts over ssh.

        Args:
            is_directory: True for a real folder (a link to one is not).
            uid: Its owner.
            mode: Its permission bits.

        Returns:
            str | None: The refusal code, or None when the folder is trusted.
        """
        if not is_directory or uid != cls.root_uid:
            return "folder_owner"
        if mode & (stat.S_IWGRP | stat.S_IWOTH):
            return "folder_writable"
        return None

    @classmethod
    def _write(cls, path: str, text: str, mode: int, check: list[str]) -> None:
        target = Path(path)
        cls._trusted_directory(target.parent)
        if (target.exists() or target.is_symlink()) and not stat.S_ISREG(target.lstat().st_mode):
            raise HelperRefusedError("not_regular", path=path)
        # A name with a dot: sudo skips such files in sudoers.d if one were ever left behind.
        staged = target.parent / f".{target.name}.{os.getpid()}.tmp"
        fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                handle.write(text)
                handle.flush()
                os.fchown(handle.fileno(), cls.root_uid, cls.root_gid)
                os.fchmod(handle.fileno(), mode)
                os.fsync(handle.fileno())
            result = subprocess.run(
                [*check, str(staged)],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode != 0:
                detail = (result.stderr or result.stdout).strip().splitlines()
                raise HelperRefusedError(
                    "check", check=" ".join(check), path=path, detail=detail[-1] if detail else ""
                )
            staged.rename(target)
        except BaseException:
            staged.unlink(missing_ok=True)
            raise
