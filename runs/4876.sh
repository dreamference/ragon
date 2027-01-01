#!/usr/bin/env bash
# est_minutes=20 needs=model,clean-install platform=spark,mac scope=shared kit=none tools=python3.11
# Embeddings, speech to text and text to speech on an installed node's own HTTPS address, with the key of an account (#4876).
# Run it on a node with a model. It switches claude_api on, starts the node with `ragon-admin server start`, makes an
# account and a key of its own and makes one call per service with the released OpenAI SDK. The account and the switch are
# put back at the end; the services stay until the node's next start.
# It fails on a Mac until Ragon has an embedding and a text-to-speech service there. The speed of the main model beside the
# services is not measured. RUN_RAGON_ADMIN names another ragon-admin than the installed one.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4876 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model,clean-install' || exit 1
admin=${RUN_RAGON_ADMIN:-$HOME/.local/bin/ragon-admin}
[[ -x $admin ]] || block_run 'no installed ragon-admin on this machine'
prepare_run_python openai==3.76.1 > /dev/null || exit 1
"$RUN_PYTHON" "$RUN_REPO/runs/4876.py" --admin "$admin" --work "$fixture" 2>&1 | tee "$RUN_EVIDENCE/services.log"
finish_run
