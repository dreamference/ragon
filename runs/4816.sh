#!/usr/bin/env bash
# Proof of #4816 (the Ask command's deadline covers sign-in and connection); the steps stand in runs/4812.sh.
# est_minutes=20 needs=none platform=linux,spark,mac scope=shared kit=none
RAGON_PROOF_ISSUE=4816 exec bash "$(dirname "$0")/4812.sh"
