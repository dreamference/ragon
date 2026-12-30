#!/usr/bin/env bash
# The forge's backup on a Mac node, run nightly by the backup LaunchDaemon (M2):
#
#   backup.sh <forgejo binary> <data dir> <backup dir>     DRY_RUN=1 prints the steps only
#
# As on Linux (docs/dev/forge.md): `forgejo dump` plus a consistent SQLite snapshot through
# SQLite's own backup API, into <backup dir>/forge-<UTC time>/, mode 0700. Only the newest KEEP
# sets stay (default 3); nothing else in <backup dir> is touched. A failed dump leaves no set.
set -euo pipefail
bin="${1:?forgejo binary}"
data="${2:?data dir}"
dest="${3:?backup dir}"
keep="${KEEP:-3}"
if ! [[ "$keep" =~ ^[1-9][0-9]{0,8}$ ]]; then
    echo "::error::KEEP must be a positive backup count" >&2
    exit 1
fi
stamp="$(date -u +%Y%m%d-%H%M%S)"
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
# Take the ref inventory on both sides of the dump. Only a stable, readable inventory can
# describe a restorable set. Keep this daemon standalone beside the native forge binary.
write_metadata() {
    python3 - "$data" "$stage" "$name" "$1" <<'PYTHON'
import json
import subprocess
import sys
import time
from pathlib import Path

data, stage = map(Path, sys.argv[1:3])
name, phase = sys.argv[3:]
refs = {}
repositories = {}
for repo in sorted((data / "git/repositories").glob("*/*.git")):
    lines = subprocess.check_output(
        ["git", "-C", str(repo), "for-each-ref", "--format=%(refname) %(objectname)"],
        text=True,
    )
    full_name = f"{repo.parent.name}/{repo.stem}"
    refs[full_name] = dict(line.split(" ", 1) for line in lines.splitlines())
    repositories[full_name] = repo

before = stage / "before.json"
if phase == "before":
    before.write_text(json.dumps(refs), encoding="utf-8")
    raise SystemExit(0)
if refs != json.loads(before.read_text(encoding="utf-8")):
    raise SystemExit("A push landed during the dump, so no backup set was kept.")

config = Path.home() / ".config/dreamference"
secrets = {}
for key in ("owner-password", "admin-password", "admin-token", "mirror-token",
            "repositories.json", "github-mirror.json"):
    path = config / "forge" / key
    if path.is_file():
        value = path.read_text(encoding="utf-8").strip()
        if value:
            secrets[key] = value
denylist = config / "anonymity-denylist.txt"
if denylist.is_file():
    secrets["anonymity-denylist"] = denylist.read_text(encoding="utf-8")
node_id = config / "node-id"
manifest = {
    "set": name,
    "node": node_id.read_text(encoding="utf-8").strip() if node_id.is_file() else "",
    "taken": int(time.time()),
    "refs": refs,
}
folder = stage / name
bundles = folder / "bundles"
for full_name, repo in repositories.items():
    if not refs[full_name]:
        continue
    size = sum(path.stat().st_size for path in repo.rglob("*") if path.is_file())
    if size < 200 * 1000**2:
        bundles.mkdir(exist_ok=True)
        owner, short_name = full_name.split("/", 1)
        subprocess.run(
            ["git", "-C", str(repo), "bundle", "create", "--quiet",
             str(bundles / f"{owner}__{short_name}.bundle"), "--all"],
            check=True,
        )
(folder / "secrets.json").write_text(json.dumps(secrets), encoding="utf-8")
(folder / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
PYTHON
}

write_metadata before
FORGEJO_WORK_DIR="$data" "$bin" dump --config "$data/custom/conf/app.ini" --file "$stage/$name/dump.tar.gz" --type tar.gz
[[ -f "$stage/$name/dump.tar.gz" ]] || { echo "Forgejo did not write the dump." >&2; exit 1; }
if [[ -f "$data/data/forgejo.db" ]]; then
    db="$(cd -- "$data/data" && pwd -P)/forgejo.db"
    (cd -- "$stage/$name" && sqlite3 "$db" ".backup forgejo.db")
fi
write_metadata after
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
    [[ -d "$path" && ! -L "$path" ]] || return 1
    if [[ "$stamp" == *Z ]]; then
        [[ -f "$path/dump.zip" && ! -L "$path/dump.zip" ]] || return 1
        stamp="${stamp%Z}"
        stamp="${stamp/T/-}"
    else
        [[ -f "$path/dump.tar.gz" && ! -L "$path/dump.tar.gz" &&
            -f "$path/manifest.json" && ! -L "$path/manifest.json" ]] || return 1
    fi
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
    day="$pair$pair$pair$pair"
    clock="$pair$pair$pair"
    find . ! -name . -prune -type d \
        \( -name "forge-$day-$clock" -o -name "forge-${day}T${clock}Z" \) -print |
        while IFS= read -r candidate; do
            if is_backup_set "$candidate"; then
                stamp="${candidate##*/forge-}"
                printf '%s %s\n' "${stamp//[-TZ]/}" "$candidate"
            fi
        done | LC_ALL=C sort -r | tail -n "+$((keep + 1))" |
        while read -r _ old; do
            if is_backup_set "$old"; then
                rm -rf -- "$old"
            fi
        done
)
echo "Backup set $set_dir"
