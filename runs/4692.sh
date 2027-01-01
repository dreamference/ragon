#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u

cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
finish() {
    printf 'RUN-RESULT issue=4692 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$platform" "$head"
}
trap finish EXIT

command -v openssl >/dev/null || exit 1
interpreter=${PYTHON:-python3}
if [[ -z ${PYTHON:-} && -x .venv/bin/python ]]; then
    interpreter=.venv/bin/python
fi
"$interpreter" -m pytest -q \
    tests/test_absent_tools.py::test_https_image_and_stand_in_primary_tests_handle_libressl_without_addext \
    tests/test_remote_conform_t1.py::test_the_server_certificate_passes_the_strict_check || exit 1
result=PASS
