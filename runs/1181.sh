#!/bin/sh
# Tracker #1181: in a Telegram group with topics the answer appears in the topic of its question,
# whatever is tagged afterwards and also when the bridge restarts meanwhile. A stand-in Bot API and
# a stand-in agent on loopback; no Telegram account, model or GPU. Run from a committed checkout or
# its export, on a build host with cargo; CARGO_TARGET_DIR is kept when set. The bridge crates are
# built from a copy, because ragon-rs/ itself is no workspace.
# est_minutes=8
set -u
cd "$(dirname "$0")/.." || exit 2
head=$(git rev-parse HEAD 2>/dev/null || cat .ragon-commit 2>/dev/null || echo unknown)
work=$(mktemp -d) || exit 2
trap 'rm -rf "$work"' EXIT
result=FAIL
if mkdir "$work/tests" && cp -R ragon-rs "$work/" && cp -R tests/fixtures "$work/tests/"; then
    # As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
    for manifest in "$work"/ragon-rs/*/Cargo.toml; do
        sed '/^\[workspace\]$/d' "$manifest" > "$work/manifest" && cat "$work/manifest" > "$manifest"
    done
    printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$work/ragon-rs/Cargo.toml"
    cp codex-patches/Cargo.lock "$work/ragon-rs/"
    if (cd "$work/ragon-rs" && cargo test --release --target-dir "${CARGO_TARGET_DIR:-$work/target}" -p ragon-chat --test telegram_topics) > "$work/log" 2>&1 \
        && grep -q '^test result: ok\. [1-9]' "$work/log"; then
        result=PASS
    fi
    tail -n 40 "$work/log"
fi
echo "RUN-RESULT issue=1181 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
