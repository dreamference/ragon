#!/usr/bin/env bash
# Written by `ragon-admin forge`; rewritten at every start, edits are lost.
# The forge's anonymity check (specs/DREAMFERENCE_RAGON_FORGEJO.md §3.2).
set -u
dir=C:/ProgramData/Ragon/forge/data/ragon
if [ -e "$dir/frozen" ]; then
  echo "The forge is frozen while its role moves to another node: push again in a few minutes."
  exit 1
fi
zero=0000000000000000000000000000000000000000
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
: > "$work/added"; : > "$work/meta"
has_refs=$(git for-each-ref --count=1 --format=x refs/heads refs/tags)
while read -r old new ref; do
  [ "$new" = "$zero" ] && continue
  if [ -n "$has_refs" ] && [ -n "$(git rev-list --max-parents=0 "$new" --not --all | head -n 1)" ]; then
    echo "Refused by the forge: $ref brings a root commit this repository does not have,"
    echo "an unrelated or pre-rewrite history. Rebase the work onto the forge's branches."
    exit 1
  fi
  if [ "$(git cat-file -t "$new")" = tag ]; then git cat-file -p "$new" >> "$work/meta"; fi
  git log --format="commit %H%n%an <%ae>%n%cn <%ce>%n%B" "$new" --not --all >> "$work/meta" || exit 1
  git log -p --cc --no-color --no-ext-diff --no-renames --format= "$new" --not --all \
    | awk -v exempt='tests/test_anonymity.py' 'BEGIN { n = split(exempt, names, " "); for (i = 1; i <= n; i++) skip_name[names[i]] = 1 }
/^diff (--git|--cc) / { file = ""; skipping = 0; header = 1; next }
header && /^@@/ { header = 0; next }
header && /^\+\+\+ / { path = substr($0, 5); if (path == "/dev/null") { file = ""; next }
  sub(/^b\//, "", path); file = path; skipping = (file in skip_name); if (!skipping) print file; next }
!header && /^\+/ { if (!skipping && file != "") print file ": " substr($0, 2) }
' >> "$work/added" || exit 1
done
cd "$work" || exit 1
git grep --no-index -q -P -f "$dir/anonymity-full.pcre" -- added meta
status=$?
if [ "$status" -eq 0 ]; then
  echo "Refused by the forge's anonymity check: the push adds an identifier (a denylist entry,"
  echo "a real-looking address or a home path). Replace it with a placeholder and push again:"
  git grep --no-index -n -P -f "$dir/anonymity-full.pcre" -- added meta | cut -c1-160 | head -n 20
  exit 1
fi
if [ "$status" -ne 1 ]; then echo "The forge's anonymity check could not run; push refused."; exit 1; fi
exit 0
