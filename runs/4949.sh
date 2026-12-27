#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none
# covers: the VS Code extension's checks (#4206, #4041, #4057, #3216, #1246) and the editor bridge's (#4140, #4206).
# not here: `ragon ide install` (#4294, #4053), whose tests are built in the patched Codex export
# (cargo test --release -p ragon-launcher ide_install), and the JetBrains plug-in (#4140), which needs
# JDK 21 (cd ide/jetbrains && ./gradlew --no-daemon :core:test :plugin:test).
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)}
platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4949.XXXXXX")
done_all=0
finish() {
    local rc=$? result=FAIL
    trap - EXIT
    rm -rf -- "$fixture" || rc=1
    if [[ $rc == 0 && $done_all == 1 ]]; then result=PASS; else rc=1; fi
    printf 'RUN-RESULT issue=4949 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT
evidence=${RUN_EVIDENCE:-$fixture/evidence}
mkdir -p "$evidence"
export TZ=UTC CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
export PATH="$PATH:$HOME/.cargo/bin:$HOME/.nvm/versions/node/v24.19.0/bin"

mkdir "$fixture/source"
(cd "$repo" && tar --exclude=node_modules --exclude=target --exclude=dist -cf - ide/vscode desktop ragon-rs contracts website/src/languages.json) |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"

# The extension: every test of it, and by name the ones this package added. No package is built here, so the
# checks of a packed one skip themselves (they fail instead when CI is set).
unset CI GITHUB_ACTIONS
(cd desktop/ui && npm ci --ignore-scripts --no-audit --no-fund) > "$evidence/ui-deps.log" 2>&1
(cd ide/vscode && npm ci --ignore-scripts --no-audit --no-fund) > "$evidence/editor-deps.log" 2>&1
(cd ide/vscode && npm run typecheck) > "$evidence/typecheck.log" 2>&1 || { tail -n 20 "$evidence/typecheck.log"; exit 1; }
(cd ide/vscode && npm test -- --reporter=json --outputFile="$evidence/editor.json") > "$evidence/editor.log" 2>&1 ||
    echo 'vitest reported a failure'
node - "$evidence/editor.json" <<'JS'
const result = JSON.parse(require("node:fs").readFileSync(process.argv[2], "utf8"));
const tests = result.testResults.flatMap((file) => file.assertionResults);
const failed = tests.filter((test) => test.status === "failed").map((test) => test.fullName);
const wanted = [
  ["an answer that allows a host while airgapped is on", 4],
  ["a newest list that cannot be read is said in the diff, which takes a decline only", 2],
  ["a sign-in watch that could not start, or that broke, is started again and what it missed is read", 1],
];
const missing = wanted.filter(([name, least]) =>
  tests.filter((test) => test.fullName.includes(name) && test.status === "passed").length < least);
console.log(`editor: ${tests.length} tests, ${failed.length} failed`);
if (!result.success || failed.length || missing.length) {
  console.log(JSON.stringify({ failed: failed.slice(0, 20), missing }, null, 1));
  process.exit(1);
}
JS

# The bridge the JetBrains plug-in talks through. The crate builds outside the Codex workspace.
mv ragon-rs/Cargo.toml ragon-rs/Cargo.toml.workspace
(cd ragon-rs/web && cargo test -j "${CARGO_BUILD_JOBS:-4}" --lib -- ide_bridge approvals) > "$evidence/bridge.log" 2>&1 ||
    { grep -E '^error|FAILED|panicked|^test result' "$evidence/bridge.log" | head -n 20; exit 1; }
for name in \
    an_approval_reaches_the_server_only_for_the_request_its_card_showed \
    an_approval_of_a_replaced_request_is_refused_and_the_new_one_still_waits \
    an_approval_under_a_method_that_is_no_text_is_refused \
    an_answer_that_allows_a_host_is_refused_while_airgapped_is_on \
    an_answer_to_a_child_that_is_still_writing_does_not_stop_the_bridge \
    a_rule_that_lets_a_host_through_is_known_by_either_name; do
    grep -Eq "^test .*::$name \.\.\. ok$" "$evidence/bridge.log" || { echo "did not pass: $name"; exit 1; }
done
grep -E '^test result' "$evidence/bridge.log"
done_all=1
