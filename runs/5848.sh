#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s)-$(uname -m)"
result=FAIL
case "$platform" in
    Linux-*|Darwin-*)
        if fixture=$(mktemp -d); then
            trap 'rm -rf -- "$fixture"' EXIT
            mkdir "$fixture/log" &&
                cp -R ragon-rs/log/{Cargo.toml,src,tests} "$fixture/log/" &&
                cp -R ragon-rs/vectors "$fixture/" &&
                "${RUN_PYTHON:-${PYTHON:-python}}" -m pytest -q tests/test_logging_writer.py::test_rotation_write_failure_preserves_retained_archives &&
                "${CARGO:-cargo}" test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/log/Cargo.toml" --test behaviour rotation_write_failure_preserves_retained_archives -- --exact &&
                result=PASS
        fi
        ;;
esac
printf 'RUN-RESULT issue=5848 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
