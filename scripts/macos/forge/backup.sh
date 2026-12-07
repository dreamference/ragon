#!/usr/bin/env bash
# The forge's backup on a Mac node, run nightly by the backup LaunchDaemon (M2):
#
#   backup.sh <forgejo binary> <data dir> <backup dir>     DRY_RUN=1 prints the steps only
#
# As on Linux (docs/dev/forge.md): `forgejo dump` plus a consistent SQLite snapshot through
# SQLite's own backup API, into <backup dir>/forge-<UTC time>/, mode 0700. Only the newest KEEP
# sets stay (default 3); nothing else in <backup dir> is touched. A failed dump leaves no set.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
bin="${1:?forgejo binary}"
data="${2:?data dir}"
dest="${3:?backup dir}"
keep="${KEEP:-3}"
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
set_dir="$dest/forge-$stamp"
tmp="$dest/.forge-$stamp.partial"
db="$data/data/forgejo.db"

step umask 077
step mkdir -p "$tmp"
export FORGEJO_WORK_DIR="$data"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ $bin dump --config $data/custom/conf/app.ini --file $tmp/dump.zip --type zip"
    echo "+ sqlite3 $db \".backup '$tmp/forgejo.db'\""
    echo "+ mv $tmp $set_dir; keep the newest $keep sets under $dest"
    exit 0
fi
umask 077
mkdir -p "$tmp"
if ! "$bin" dump --config "$data/custom/conf/app.ini" --file "$tmp/dump.zip" --type zip; then
    rm -rf "$tmp"
    echo "::error::forgejo dump failed; no backup set written"
    exit 1
fi
if [[ -f "$db" ]] && ! sqlite3 "$db" ".backup '$tmp/forgejo.db'"; then
    rm -rf "$tmp"
    echo "::error::the SQLite snapshot failed; no backup set written"
    exit 1
fi
mv "$tmp" "$set_dir"
# Newest first; the sets are named by UTC time, so a name sort is a time sort.
# shellcheck disable=SC2012
ls -1d "$dest"/forge-* 2> /dev/null | sort -r | tail -n +"$((keep + 1))" | while read -r old; do
    rm -rf "$old"
done
echo "Backup set $set_dir"
