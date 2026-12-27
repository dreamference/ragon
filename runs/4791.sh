#!/usr/bin/env bash
# Run script of tracker #4791: opening a repository from a phone never saves over a checkout index
# (or the chats' current repositories) that cannot be read. Shared code, any platform.
# The fixture is the tests' own: a node home with one checkout, a stand-in forge on loopback with two
# repositories, and an index that is unreadable, damaged, or damaged while the request runs.
# Needs cargo and git; no model, node, person or network beyond the crates.
# est_minutes=10
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null || echo unknown)
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
tests="
an_index_that_cannot_be_read_is_never_saved_over_by_an_open
an_index_without_read_permission_keeps_its_checkouts
an_index_damaged_during_an_open_is_kept_and_the_new_worktree_removed
an_index_damaged_during_a_switch_to_main_is_kept
a_thread_is_not_recorded_over_an_index_with_a_record_that_cannot_be_read
current_repositories_that_cannot_be_read_are_never_saved_over
"
names=()
for name in $tests; do names+=("chat_repos::tests::$name"); done
# The crate is tested outside the Codex workspace, from a copy, so the checkout stays as it is.
cp -R ragon-rs "$work/ragon-rs"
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
    -- --exact "${names[@]}") 2>&1 | tee "$work/log" &&
    grep -q "^test result: ok. ${#names[@]} passed" "$work/log"; then
    result=PASS
fi
echo "RUN-RESULT issue=4791 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]') head=$head needs=none"
[ "$result" = PASS ]
