#!/usr/bin/env bash
# G12 (sidecars): the live sidecar conformance suites, run for real against this node's sidecars
# (search, image, speech, forge, web), failing on a skip. Needs the arming of scripts/release_check_suites.py.
# Prints the evidence keys only when the suites passed.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
python3 "$here/../release_check_suites.py" --only sidecars >&2
printf 'search_ok=1\nvoice_ok=1\nimages_ok=1\n'
