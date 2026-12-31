#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo
set -u
root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)} || exit 1
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
case "$(uname -s)" in
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
platform=${RUN_PLATFORM:-$platform}
# The crate and those it takes by path, without the launcher's manifest above them: that one
# inherits from the Codex workspace, and cargo stops at it.
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
cp -R "$root/ragon-rs" "$fixture/" || exit 1
rm "$fixture/ragon-rs/Cargo.toml" || exit 1
cd "$fixture/ragon-rs/supervisor" || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
test=an_exporter_that_cannot_be_started_is_told_without_its_path
# A filter that matches no test succeeds, so the test must be seen to pass.
if cargo test -j "${CARGO_BUILD_JOBS:-4}" --lib "$test" >"$fixture/log" 2>&1 && grep -q "$test \.\.\. ok" "$fixture/log"; then
    result=PASS
    rc=0
else
    cat "$fixture/log"
    result=FAIL
    rc=1
fi
printf 'RUN-RESULT issue=1405 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
