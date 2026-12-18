#!/usr/bin/env bash
# Rust coverage on the build host (never on the primary machine: scripts/coverage.py rust copies the
# trees here and calls this). One `cargo llvm-cov` over the launcher and every leaf crate that is a
# member of the exported Codex workspace, then one run per crate that has its own lockfile or is
# built from a copy of its folder. Writes JSON summaries into $W/out; failures are recorded, not fatal.
# Usage: coverage_rust_remote.sh <work dir>   (holds src/ = the export, v8/, repo/<crate>/)
set -u
export PATH="$HOME/.cargo/bin:$PATH"
W="$1"
# COVERAGE_ONLY="crate crate": re-measure just those crates (names as below, "workspace" for the
# launcher and the leaf crates of the Codex workspace), keeping earlier output.
OUT="$W/out"; [ -n "${COVERAGE_ONLY:-}" ] || rm -rf "$OUT"; mkdir -p "$OUT"
V="$(ls -d "$W"/v8/*/ | head -1)"
export RUSTY_V8_ARCHIVE="$(ls "$V"librusty_v8_*.a.gz | head -1)"
export RUSTY_V8_SRC_BINDING_PATH="$(ls "$V"src_binding_*.rs | head -1)"
scope() { systemd-run --user --scope --quiet -p MemoryMax=14G -p MemoryHigh=12G -p MemorySwapMax=0 nice -n 10 "$@"; }

if [ -z "${COVERAGE_ONLY:-}" ] || [[ " $COVERAGE_ONLY " == *" workspace "* ]]; then
  cd "$W/src/codex-rs" || exit 2
  PK=$(cargo metadata --format-version 1 --no-deps 2>/dev/null | python3 -c "
import json, sys
d = json.load(sys.stdin)
print(' '.join('-p ' + p['name'] for p in d['packages'] if '/codex-rs/ragon/' in p['manifest_path'] or p['manifest_path'].endswith('/codex-rs/ragon/Cargo.toml')))")
  [ -n "$PK" ] || { echo "no ragon packages found in the export" > "$OUT/workspace.log"; exit 2; }
  export CARGO_TARGET_DIR="$W/target"
  # The release profile has thin LTO, which makes llvm-cov report "mismatched data" and ~0 % for the launcher.
  export CARGO_PROFILE_RELEASE_LTO=off
  # Stale profile data or objects of an earlier run make llvm-cov report "mismatched data" and 0 % for a crate.
  cargo llvm-cov clean --workspace > "$OUT/workspace.log" 2>&1
  # shellcheck disable=SC2086
  scope cargo llvm-cov --release --no-report --ignore-run-fail -j 3 $PK >> "$OUT/workspace.log" 2>&1
  echo "tests exit $?" >> "$OUT/workspace.log"
  cargo llvm-cov report --release --json --summary-only --output-path "$OUT/workspace.json" >> "$OUT/workspace.log" 2>&1

fi

# Standalone crates: each in its own folder and target directory (web, code and docs have their own
# lockfiles; the others are tested from a copy of their folder, AGENTS.md).
for crate in ragon-web-rs ragon-code-rs ragon-docs-rs ragon-rs/automations ragon-rs/automations-cli ragon-rs/automations-runner ragon-rs/automations-sched ragon-rs/profile ragon-rs/image-search ragon-rs/names ragon-rs/search-service; do
  name="${crate//\//-}"
  if [ -n "${COVERAGE_ONLY:-}" ] && [[ " $COVERAGE_ONLY " != *" $crate "* ]]; then continue; fi
  cd "$W/repo/$crate" || continue
  export CARGO_TARGET_DIR="$W/target-$name"
  lock=""; [ -f Cargo.lock ] && lock="--locked"
  # shellcheck disable=SC2086
  scope cargo llvm-cov --release $lock --ignore-run-fail --json --summary-only --output-path "$OUT/$name.json" -j 3 > "$OUT/$name.log" 2>&1
  echo "exit $?" >> "$OUT/$name.log"
done
echo finished > "$OUT/DONE"
