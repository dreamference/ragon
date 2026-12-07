#!/usr/bin/env bash
# Runs upstream's own test suite on macOS, in the pinned source (M2):
#
#   scripts/macos/forge/test_upstream.sh <work dir>        DRY_RUN=1 prints the command only
#
# `make test-sqlite` is upstream's SQLite-backed target, the database the node uses. Needs the
# toolchain build.sh left in <work dir>. A failing test fails the job; nothing is skipped here.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
work="${1:?work dir}"
refuse_unpinned
export GOROOT="$work/go" GOTOOLCHAIN=local TZ=UTC
export PATH="$work/go/bin:$PATH"
step make -C "$work/forgejo-src" test-sqlite TAGS="$FORGE_TAGS"
