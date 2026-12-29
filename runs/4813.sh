#!/usr/bin/env bash
# Proof of #4813 (an Ask file can be saved in the browser); the steps stand in runs/4812.sh.
# est_minutes=25 needs=none platform=linux,spark,mac scope=shared kit=none
RAGON_PROOF_ISSUE=4813 exec bash "$(dirname "$0")/4812.sh"
