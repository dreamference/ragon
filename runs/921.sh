#!/usr/bin/env bash
# est_minutes=15
# Issue 921: embeddings, speech to text and text to speech answer the released OpenAI SDK behind one address and key,
# and a stopped one answers with a clear error.
# Run it on a DGX Spark that serves. This checkout's gate and the real service containers run beside the node, whose
# model server, gate and settings are not touched. The box is put back at the end, also when the run is killed.
# Not shown: the node's own address and key, and a start of the node with the switch on.
# RUN_HEAD names the commit when this is an exported tree. STATE is a new folder for the results.
set -u
cd "$(dirname "$0")/.." || exit 1
repo=$PWD
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD 2>/dev/null || echo "${RUN_HEAD:-unknown}")
result=FAIL
trap 'echo "RUN-RESULT issue=921 result=$result platform=$platform head=$head needs=model"' EXIT
[[ $platform == linux ]] || { echo "The embedding and text-to-speech services run on a Linux node only." >&2; exit 1; }
venv=$repo/.venv-921
if [[ ! -x $venv/bin/python ]]; then python3 -m venv "$venv" || exit 1; fi
"$venv/bin/pip" install -q --disable-pip-version-check -e "$repo[sdk]" || exit 1
state=${STATE:-$repo/run-921-$(date -u +%H%M%S)}
"$venv/bin/python" runs/921/beside.py run "$state" --repo "$repo" --minutes 30 --ready 120 && result=PASS
[[ $result == PASS && -e $state/restored ]] || { result=FAIL; exit 1; }
