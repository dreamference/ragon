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
if ! [[ "$keep" =~ ^[1-9][0-9]{0,8}$ ]]; then
    echo "::error::KEEP must be a positive backup count" >&2
    exit 1
fi
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
name="forge-$stamp"
set_dir="$dest/$name"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ stage forgejo dump and sqlite3 .backup in a private directory under $dest"
    echo "+ publish $set_dir exclusively and keep the newest $keep sets"
    exit 0
fi
umask 077
mkdir -p -- "$dest"
stage="$(mktemp -d "$dest/.forge.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
mkdir -- "$stage/$name"
if [[ -e "$set_dir" || -L "$set_dir" ]]; then
    echo "::error::backup set already exists: $name" >&2
    exit 1
fi
FORGEJO_WORK_DIR="$data" "$bin" dump --config "$data/custom/conf/app.ini" --file "$stage/$name/dump.zip" --type zip
if [[ -f "$data/data/forgejo.db" ]]; then
    db="$(cd -- "$data/data" && pwd -P)/forgejo.db"
    (cd -- "$stage/$name" && sqlite3 "$db" ".backup forgejo.db")
fi
# The source basename is the final name. Target its parent so an existing
# timestamp can never turn into the destination parent on a retry.
mv -n -- "$stage/$name" "$dest/"
if [[ -d "$stage/$name" ]]; then
    echo "::error::another backup published $name" >&2
    exit 1
fi

# Only a completed set with a possible UTC date is eligible for deletion.
is_backup_set() {
    local path="$1" stamp="${1##*/forge-}" days=31
    [[ -d "$path" && ! -L "$path" && -f "$path/dump.zip" && ! -L "$path/dump.zip" ]] || return 1
    local year=$((10#${stamp:0:4})) month=$((10#${stamp:4:2})) day=$((10#${stamp:6:2}))
    (( year && month >= 1 && month <= 12 )) || return 1
    case "$month" in
        2) days=$((28 + (year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)))) ;;
        4|6|9|11) days=30 ;;
    esac
    (( day >= 1 && day <= days && 10#${stamp:9:2} < 24 && 10#${stamp:11:2} < 60 && 10#${stamp:13:2} < 60 ))
}

# Restrict find to exact timestamp directory names before sorting. Reading
# from the backup root keeps arbitrary characters in its path out of the list.
(
    cd -- "$dest"
    pair='[0-9][0-9]'
    name_pattern="forge-$pair$pair$pair${pair}T$pair$pair${pair}Z"
    find . ! -name . -prune -type d -name "$name_pattern" -print |
        while IFS= read -r candidate; do
            if is_backup_set "$candidate"; then printf '%s\n' "$candidate"; fi
        done | LC_ALL=C sort -r | tail -n "+$((keep + 1))" |
        while IFS= read -r old; do
            if is_backup_set "$old"; then
                rm -rf -- "$old"
            fi
        done
)
echo "Backup set $set_dir"
