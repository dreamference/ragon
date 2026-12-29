#!/usr/bin/env bash
# Proof of #4817 (a question whose folder cannot be read is named); the steps stand in runs/4812.sh.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
RAGON_PROOF_ISSUE=4817 exec bash "$(dirname "$0")/4812.sh"
