#!/usr/bin/env bash
# Verify that the phone picker and open pull request lookup read past page 200.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
export PATH="$PATH:$HOME/.cargo/bin"

repo="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
head="${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}"
platform="${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}"
result=FAIL
work=
finish() {
    if [[ -n "$work" ]]; then rm -rf -- "$work" || true; fi
    echo "RUN-RESULT issue=4787 result=$result platform=$platform head=$head needs=none"
    if [[ "$result" == PASS ]]; then exit 0; fi
    exit 1
}
trap finish EXIT
work=$(mktemp -d)
# The tests start their own loopback forge with two entries per page.
cp -R "$repo/ragon-rs" "$work/"
mv "$work/ragon-rs/Cargo.toml" "$work/ragon-rs/Cargo.toml.workspace-off"
cargo test --manifest-path "$work/ragon-rs/web/Cargo.toml" --lib -- --exact \
    chat_repos::tests::phone_repository_picker_includes_repositories_after_page_two_hundred \
    chat_repos::tests::forge_lists_are_read_to_the_end_when_the_forge_caps_pages_below_fifty \
    | tee "$work/test.log"
if ! grep -q '^test result: ok\. 2 passed;' "$work/test.log"; then exit 1; fi
result=PASS
