#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
platform="$(uname -s)-$(uname -m)"
case "$platform" in
    MINGW*|MSYS*|CYGWIN*|Windows*) platform="Windows-$(uname -m)" ;;
esac
if [[ "${CARGO_BUILD_TARGET:-}" == *-pc-windows-* ]]; then
    platform="Windows-${CARGO_BUILD_TARGET%%-*}"
fi
if [[ "$platform" == Windows-* ]] && fixture=$(mktemp -d); then
    trap 'rm -rf -- "$fixture"' EXIT
    mkdir "$fixture/log" &&
        cp -R ragon-rs/log/{Cargo.toml,src,tests} "$fixture/log/" &&
        cp -R ragon-rs/vectors "$fixture/" &&
        "${CARGO:-cargo}" test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/log/Cargo.toml" --test behaviour windows_rotation_ &&
        result=PASS
fi
printf 'RUN-RESULT issue=5799 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
