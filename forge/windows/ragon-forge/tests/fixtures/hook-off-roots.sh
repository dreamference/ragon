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
done
exit 0
