#!/usr/bin/env bash
# est_minutes=3
# Linux proof dependencies: Cargo, the project's Python environment, OpenSSL, libfaketime and lego.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="linux-$(uname -m)"
scratch=$(mktemp -d)
receipt() {
    local code=$? result=FAIL
    trap - EXIT
    if [[ -n "$scratch" ]]; then rm -rf -- "$scratch"; fi
    if [[ "$code" == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=7206 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$code" == 0 ]] || exit 1
}
trap receipt EXIT

if [[ -z "${RAGON_NAMES_TEST_FAKETIME:-}" ]]; then
    for library in /usr/lib/*/faketime/libfaketime.so.1 /usr/lib/faketime/libfaketime.so.1; do
        if [[ -r "$library" ]]; then
            export RAGON_NAMES_TEST_FAKETIME="$library"
            break
        fi
    done
fi
if [[ ! -r "${RAGON_NAMES_TEST_FAKETIME:-}" ]]; then
    echo 'Set RAGON_NAMES_TEST_FAKETIME to the path to libfaketime.so.1.'
    exit 1
fi

if [[ -z "${RAGON_NAMES_TEST_BINARY:-}" ]]; then
    # The parent launcher's manifest needs the Codex workspace.
    cp -R ragon-rs/names ragon-rs/node-locator "$scratch/"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$scratch/target}"
    cargo build --manifest-path "$scratch/names/Cargo.toml" --bin ragon-names-service
    export RAGON_NAMES_TEST_BINARY="$(realpath "$CARGO_TARGET_DIR")/debug/ragon-names-service"
fi
if [[ -z "${PYTHON:-}" && -x .venv/bin/python ]]; then
    PYTHON=.venv/bin/python
fi
case "$(uname -m)" in
    x86_64) arch=amd64 sha=2a35505089e7772c92e1e9ac144df91151ef2eca8568630db0ff91fca06d9bef ;;
    aarch64) arch=arm64 sha=15b14ec2ab14fde69cc8396eb0204c5ce4327e31a486953225a6059b26db3e8c ;;
    *) echo "No pinned Linux lego archive for this architecture"; exit 1 ;;
esac
archive=${RAGON_NAMES_TEST_LEGO_ARCHIVE:-$scratch/lego.tar.gz}
if [[ -z "${RAGON_NAMES_TEST_LEGO_ARCHIVE:-}" ]]; then
    curl -fsSL --max-time 120 -o "$archive" \
        "https://github.com/go-acme/lego/releases/download/v5.5.2/lego_v5.5.2_linux_$arch.tar.gz"
fi
printf '%s  %s\n' "$sha" "$archive" | sha256sum --check --status
tar -xzf "$archive" -C "$scratch" lego
export RAGON_NAMES_TEST_LEGO="$scratch/lego"
"${PYTHON:-python3}" -m pytest -q tests/test_certificate_live_reload.py tests/test_names_renewal.py
