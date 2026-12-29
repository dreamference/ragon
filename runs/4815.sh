#!/usr/bin/env bash
# Proof of #4815 (the desktop app attaches to a question made in the browser); the steps stand in runs/4812.sh.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
RAGON_PROOF_ISSUE=4815 exec bash "$(dirname "$0")/4812.sh"
