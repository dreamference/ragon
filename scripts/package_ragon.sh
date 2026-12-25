#!/usr/bin/env bash
# Packages the installed ragon binaries as release assets for one target:
#
#   scripts/package_ragon.sh <target> <bin dir> <out dir>
#
# Writes <name>-<target>.gz for ragon, codex-code-mode-host, ragon-search, ragon-fetch,
# ragon-code and ragon-rescue, and for ragon-docs, ragon-signal, ragon-delegate, ragon-node-monitor,
# ragon-automations (Linux only), ragon-automation-run-one, ragon-primary-watchdog and ragon-name (Linux
# and macOS) where they were built, ragon-telemetry-export for a Mac, and ragon-<target>.sha256sums
# covering them: the names and the checksum file that
# install.sh and `ragon update` (ragon-rs/src/update.rs) look for. Portable between Linux and
# macOS (sha256sum or shasum).
set -euo pipefail

target="${1:?target triple}"
bin="${2:?bin directory}"
out="${3:?output directory}"

mkdir -p "$out"
# The update rollback cannot be set up without ragon-rescue.
names=(ragon codex-code-mode-host ragon-search ragon-fetch ragon-code ragon-rescue)
files=()
for name in "${names[@]}"; do
    [ -x "$bin/$name" ] || { echo "missing $bin/$name" >&2; exit 1; }
    gzip -9 -c "$bin/$name" > "$out/$name-$target.gz"
    files+=("$name-$target.gz")
done
# The local file index, the Signal bridge, the delegation plugin's server and the automations CLI
# are built on Linux only, the automations runner, the public name program and the primary's watchdog on Linux and macOS, and
# the telemetry exporter on a Mac; elsewhere the release simply does not carry them.
for name in ragon-docs ragon-signal ragon-delegate ragon-node-monitor ragon-automation-run-one ragon-automations ragon-primary-watchdog ragon-telemetry-export ragon-name; do
    if [ -x "$bin/$name" ]; then
        gzip -9 -c "$bin/$name" > "$out/$name-$target.gz"
        files+=("$name-$target.gz")
    fi
done

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$out" && sha256sum "${files[@]}" > "ragon-$target.sha256sums")
else
    (cd "$out" && shasum -a 256 "${files[@]}" > "ragon-$target.sha256sums")
fi
ls -l "$out"
