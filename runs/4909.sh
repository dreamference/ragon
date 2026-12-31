#!/usr/bin/env bash
# est_minutes=15
# platform=linux,mac
# needs=none
# kit=none
exec bash "$(dirname -- "${BASH_SOURCE[0]}")/4901.sh" 4909 \
    'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
