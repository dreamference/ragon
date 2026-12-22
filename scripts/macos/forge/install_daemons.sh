#!/usr/bin/env bash
# Installs the forge's two LaunchDaemons: the forge itself and its nightly backup (M1, M2):
#
#   install_daemons.sh --bin PATH --data DIR --backups DIR --log DIR [--root DIR] [--dry-run]
#
# Renders the two plist templates next to this script into <root>/Library/LaunchDaemons (root
# defaults to /; tests pass a scratch root and --dry-run, and nothing is loaded then), checks each
# with plutil when it is there, sets root:wheel 0644 as launchd requires, and bootstraps them into
# the system domain. Run by the node installer as root; this script never creates the role account.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
bin="" data="" backups="" log="" root="" dry=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin) bin="$2"; shift 2 ;;
        --data) data="$2"; shift 2 ;;
        --backups) backups="$2"; shift 2 ;;
        --log) log="$2"; shift 2 ;;
        --root) root="$2"; shift 2 ;;
        --dry-run) dry=1; shift ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
for v in bin data backups log; do
    [[ -n "${!v}" ]] || { echo "--$v is required" >&2; exit 2; }
    [[ "${!v}" == /* ]] || { echo "--$v must be an absolute path" >&2; exit 2; }
    # The values go into XML and a sed program: only plain path characters, no .. or symlink leaf.
    [[ "${!v}" =~ ^[A-Za-z0-9._/\ -]+$ ]] || { echo "--$v has a character a daemon path cannot carry" >&2; exit 2; }
    [[ "/${!v}/" != */../* ]] || { echo "--$v must not contain .." >&2; exit 2; }
    [[ ! -L "${!v}" ]] || { echo "--$v must not be a symlink" >&2; exit 2; }
done
if [[ -n "$root" ]]; then
    [[ "$root" == /* && "/$root/" != */../* ]] || {
        echo "--root must be an absolute path without .." >&2
        exit 2
    }
fi
target="${root%/}/Library/LaunchDaemons"
render() {
    sed -e "s|@BIN@|$bin|g" -e "s|@DATA@|$data|g" -e "s|@BACKUPS@|$backups|g" \
        -e "s|@LOG@|$log|g" -e "s|@BACKUP_SCRIPT@|$(dirname "$bin")/backup.sh|g" "$1"
}
for label in ai.dreamference.ragon-forge ai.dreamference.ragon-forge-backup; do
    out="$target/$label.plist"
    if [[ "$dry" == "1" && -z "$root" ]]; then
        echo "+ render $label.plist to $out"
        echo "+ launchctl bootstrap system $out"
        continue
    fi
    [[ ! -L "${root%/}/Library" && ! -L "$target" && ! -L "$out" ]] || {
        echo "refusing symlink target at $out" >&2
        exit 2
    }
    mkdir -p "$target"
    # Render beside the target and lint that copy: a template that fails the lint must not replace
    # the plist an earlier install left, which launchd loads at the next boot.
    staged="$out.new.$$"
    trap 'rm -f "$staged"' EXIT
    render "$here/$label.plist" > "$staged"
    if command -v plutil > /dev/null; then plutil -lint "$staged" > /dev/null; fi
    mv -f "$staged" "$out"
    if [[ "$dry" == "1" ]]; then
        echo "rendered $out (not loaded: dry run)"
        continue
    fi
    chown root:wheel "$out"
    chmod 644 "$out"
    launchctl bootout "system/$label" 2> /dev/null || true
    launchctl bootstrap system "$out"
done
