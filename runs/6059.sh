#!/usr/bin/env bash
# Run script of tracker #6059: at the checkout cap, an idle repository checkout gives its place to
# the next one; one that is in use, changed, unpublished or unreadable keeps it. Shared code, any platform.
# The fixture is the test's own: a node home with one checkout, a stand-in forge and a stand-in
# app-server on loopback, and a clock of its own. No model, node, person or network beyond the crates.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -u
export PATH="$PATH:/opt/homebrew/bin:$HOME/.cargo/bin"
repo="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}" || exit 1
head="${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}"
platform="${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}"
source "$repo/runs/common.bash" || exit 1
check_run_tools "$0" || exit 1
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
name=chat_repos::tests::refs_for_pruning_only_release_old_clean_published_checkouts
# The crate is tested outside the Codex workspace, from a copy, so the checkout stays as it is.
cp -R "$repo/ragon-rs" "$work/ragon-rs" && chmod -R u+w "$work/ragon-rs"
cat >"$work/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
result=FAIL
if (cd "$work/ragon-rs/web" && cargo test --release --lib --target-dir "${CARGO_TARGET_DIR:-$work/target}" \
    -- --exact "$name") 2>&1 | tee "$work/log" && expect_cargo_pass "$work/log" "$name"; then
    result=PASS
fi
echo "RUN-RESULT issue=6059 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
