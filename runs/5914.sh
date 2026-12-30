#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git,npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=5914 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5914-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5914 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs
cat > "$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
test=chat_repos::tests::repo_commit_refuses_unmerged_index
(
    cd "$fixture/source/ragon-rs"
    cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --lib -- "$test" --exact
) > "$RUN_EVIDENCE/web.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/web.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/web.log" "$test"

for surface in electron ui; do
    case "$surface" in
        electron) test=src/git.test.ts ;;
        ui) test=src/ReviewPaneGit.test.tsx ;;
    esac
    (
        cd "$fixture/source/desktop/$surface"
        npm ci --ignore-scripts --no-audit --no-fund
        node_modules/.bin/vitest run "$test" -t '#5914' --reporter=json --outputFile="$RUN_EVIDENCE/$surface.json"
        expect_vitest_passes "$RUN_EVIDENCE/$surface.json" 1 '#5914'
    ) > "$RUN_EVIDENCE/$surface.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/$surface.log"; exit 1; }
done
finish_run
