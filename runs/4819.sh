#!/usr/bin/env bash
# Proof of #4819 (a retried message saves its attachment once); the steps stand in runs/4812.sh.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
RAGON_PROOF_ISSUE=4819 exec bash "$(dirname "$0")/4812.sh"
