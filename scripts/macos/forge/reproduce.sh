#!/usr/bin/env bash
# Passes only when two builds of the pinned forge are byte-identical (M2: reproducible):
#
#   scripts/macos/forge/reproduce.sh <first out dir> <second out dir>
set -euo pipefail
a="${1:?first out dir}"
b="${2:?second out dir}"
sum_a="$(awk '{print $1}' "$a/forgejo.sha256")"
sum_b="$(awk '{print $1}' "$b/forgejo.sha256")"
[[ "$sum_a" =~ ^[0-9a-f]{64}$ ]] || { echo "::error::no sha-256 in $a/forgejo.sha256"; exit 1; }
if [[ "$sum_a" != "$sum_b" ]]; then
    echo "::error::the two builds differ: $sum_a and $sum_b"
    exit 1
fi
echo "Reproducible: $sum_a"
