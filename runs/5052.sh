#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Website live-controls checks.
set -euo pipefail
exec bash "$(dirname "$0")/5032.sh" 5052
