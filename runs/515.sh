#!/usr/bin/env bash
# Run script of tracker #515: the public page's revocation journal (PW-30), `web public unlock`
# (PW-53) and the access log (PW-47), by their own tests. No person, no relay box, no network.
# est_minutes=25
# The web crate builds inside the patched Codex workspace: set RAGON_CARGO_DIR to that export's
# codex-rs folder, made from this checkout (`run-job build` on a build host makes one).
set -u
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
python="${PYTHON:-python3}"
result=PASS
"$python" -m pytest -q tests/test_remote_public_web_cli.py tests/test_admin_reference.py || result=FAIL
(cd "${RAGON_CARGO_DIR:?the codex-rs folder of the export}" &&
    cargo test --release -p ragon-web-server --test public_signin --test public_signin_ws --test public_wiring) || result=FAIL
echo "RUN-RESULT issue=515 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
