#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
export RUSTC_WRAPPER=/fixture/bin/sccache
start_run 5175 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! bash -c 'test "$TMPDIR" = "$1" && test -z "${RUSTC_WRAPPER:-}"' -- "$fixture"; then
    echo 'The run fixture passed its disposable TMPDIR to a potential sccache launch' >&2
    exit 1
fi
finish_run
