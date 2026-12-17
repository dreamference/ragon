#!/usr/bin/env bash
# Written by `ragon-admin forge`; rewritten at every start, edits are lost.
# The forge's anonymity check (specs/DREAMFERENCE_RAGON_FORGEJO.md §3.2).
set -u
dir=C:/ProgramData/Ragon/forge/data/ragon
if [ -e "$dir/frozen" ]; then
  echo "The forge is frozen while its role moves to another node: push again in a few minutes."
  exit 1
fi
exit 0
