# Shared by the forge scripts: loads the pin and runs or prints a step. Sourced, never run.
# DRY_RUN=1 prints every command with a "+ " prefix and changes nothing.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=forge.pin
# RAGON_FORGE_PIN names another pin file: the tests use it with a local repository.
. "${RAGON_FORGE_PIN:-$here/forge.pin}"

step() {
    if [[ "${DRY_RUN:-0}" == "1" ]]; then
        printf '+'; printf ' %q' "$@"; printf '\n'
    else
        "$@"
    fi
}

refuse_unpinned() {
    for name in FORGE_TAG FORGE_COMMIT GO_VERSION GO_DARWIN_ARM64_SHA256; do
        [[ -n "${!name:-}" && "${!name}" != *UNSET* ]] || { echo "::error::$name is not pinned in forge.pin"; return 1; }
    done
    [[ "$FORGE_COMMIT" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::FORGE_COMMIT is not a 40-character sha"; return 1; }
    [[ "$GO_DARWIN_ARM64_SHA256" =~ ^[0-9a-f]{64}$ ]] || { echo "::error::GO_DARWIN_ARM64_SHA256 is not a sha-256"; return 1; }
}
