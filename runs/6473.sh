#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none
set -euo pipefail

root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || printf unknown)}
platform=${RUN_PLATFORM:-linux}
result=FAIL
trap 'printf "RUN-RESULT issue=6473 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [[ $result == PASS ]] || exit 1' EXIT

cd "$root/ide/jetbrains"
./gradlew --no-daemon :core:test --tests 'ai.dreamference.ragon.ide.ComposerTest.stopInterruptsOnlyTheRunningTurn'
result=PASS
