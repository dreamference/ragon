#!/usr/bin/env bash
# est_minutes=40
# Work package #4952, desktop approvals, scheduled tasks and sign-in messages: #2656, #1193, #1048, #1264,
# #2778, #3932, #1188 and the unit tests of #2178. The tests of the committed head, in a copy of it.
# PARTS picks some: python desktop approval-compat crates launcher. PYTHON names an interpreter with the `dev` extra; the
# desktop part needs Node with npm, the crates Cargo, the launcher part the pinned codex checkout (CODEX).
# WORK_DIR keeps the copy, the builds and the logs. Nothing outside is asked, no model is used.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
pin=$(git ls-tree HEAD codex | awk '{ print $3 }')
codex=$(cd "${CODEX:-codex}" 2>/dev/null && pwd)
all="python desktop approval-compat crates launcher"
parts=${PARTS:-$all}
python=${PYTHON:-python3}
[ -n "${PYTHON:-}" ] || [ ! -x .venv/bin/python ] || python=$PWD/.venv/bin/python
work=${WORK_DIR:-$(mktemp -d)}
tree=$work/tree
result=FAIL
finish() {
    [ -n "${WORK_DIR:-}" ] || rm -rf -- "$work"
    printf 'RUN-RESULT issue=4952 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
    [ "$result" = PASS ] || exit 1
}
trap finish EXIT
rm -rf "$tree" && mkdir -p "$tree" && git archive HEAD | tar -x -m -C "$tree" || exit 1
failed=0

# check NAME COMMAND...: the command succeeds. have TEXT...: each name is a test that ran and was green.
check() {
    local name=$1 code=0
    shift
    "$@" > "$work/out" 2>&1 || code=$?
    if [ "$code" = 0 ]; then echo "ok   $name"; return; fi
    echo "FAIL $name: exit $code"
    grep -E '(FAILED|^FAILED |^ERROR |^error| FAIL |AssertionError|panicked)' "$work/out" | head -n 40
    tail -n "${TAIL:-60}" "$work/out"
    failed=1
}
have() {
    local name
    for name in "$@"; do
        grep -F -- "$name" "$work/out" | grep -Eq '(✓|\.\.\. ok$|PASSED)' || { echo "FAIL not run or not green: $name"; failed=1; }
    done
}

pytests() { (cd "$tree" && PYTHONPATH=$tree "$python" -m pytest -q -rA -p no:cacheprovider --basetemp "$work/pytest" "$@"); }
packages() { (cd "$tree/desktop/$1" && ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund); }
# The time limit is for a build host under load: the git tests take longer than the usual 5 s there.
vitests() { (cd "$tree/$1" && shift && NO_COLOR=1 npx --no-install vitest run --reporter=verbose --testTimeout=60000 --hookTimeout=60000 "$@"); }
types() { (cd "$tree/$1" && npm run typecheck); }
# A crate by itself: without the launcher's manifest above it, which only the exported workspace can read.
crate() {
    local folder=$1
    shift
    (cd "$work/crates/ragon-rs/$folder" && cargo test --target-dir "$work/target-crates" --no-fail-fast "$@")
}
export_workspace() {
    rmdir "$tree/codex" 2>/dev/null
    ln -sfn "$codex" "$tree/codex"
    [ "$(git -C "$codex" rev-parse HEAD)" = "$pin" ] || { echo "CODEX must be at $pin"; return 1; }
    (cd "$tree" && PYTHONPATH=$tree "$python" - "$work/export") <<'PY'
import sys

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
}
launcher() {
    (cd "$tree" && PYTHONPATH=$tree "$python" - "$work/export" "$work/target-launcher" "$@") <<'PY'
import os
import subprocess
import sys

from dreamference.runner.codex_branded_builder import RELEASE_PROFILE_OVERRIDES, CodexBrandedBuilder

export, target, *arguments = sys.argv[1:]
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit("no V8")
command = ["cargo", "test", "--release", "--no-fail-fast", "-p", "ragon-launcher", "--target-dir", target, *arguments]
environment = {**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}
sys.exit(subprocess.run(command, cwd=f"{export}/codex-rs", env=environment, check=False).returncode)
PY
}

saved_approvals() {
    (cd "$tree" && node --input-type=module) <<'JS'
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { registerHooks } from "node:module";

// The app's bundler resolves this TypeScript import without the extension.
registerHooks({
    resolve(specifier, context, nextResolve) {
        return nextResolve(specifier === "./durable" ? "./durable.ts" : specifier, context);
    },
});
const { ApprovalPolicies } = await import("./desktop/electron/src/approval-policies.ts");

const home = fs.mkdtempSync(path.join(os.tmpdir(), "saved-approvals-"));
try {
    const granular = { granular: { sandbox_approval: false, rules: true, skill_approval: true,
        request_permissions: true, mcp_elicitations: true } };
    fs.writeFileSync(path.join(home, "desktop-approval-policies.json"), JSON.stringify({
        plain: "never",
        granular,
    }));
    for (const [threadId, ownPolicy] of Object.entries({ plain: "never", granular })) {
        const policies = new ApprovalPolicies(home);
        policies.incoming({ id: 1, result: { thread: { id: threadId },
            approvalPolicy: "on-request", approvalsReviewer: "auto_review" } });
        const leave = { threadId, permissions: ":workspace" };
        policies.outgoing(2, "thread/settings/update", leave, false);
        assert.deepEqual(leave.approvalPolicy, ownPolicy);
        policies.incoming({ id: 2, result: {} });

        const reopened = new ApprovalPolicies(home);
        const turn = { threadId };
        reopened.outgoing(3, "turn/start", turn, false);
        assert.deepEqual(turn.approvalPolicy, ownPolicy);
        reopened.incoming({ id: 3, result: {} });
        const next = { threadId };
        new ApprovalPolicies(home).outgoing(4, "turn/start", next, false);
        assert.equal(next.approvalPolicy, undefined);
    }
} finally {
    fs.rmSync(home, { recursive: true, force: true });
}
JS
}

for part in $parts; do
    case $part in
    approval-compat)
        check "saved approval policies survive an upgrade and restart (#1048)" saved_approvals
        ;;
    python)
        check "#1193 the account service, #1264 the release job, the parity list" pytests tests/test_accounts_oauth.py \
            tests/test_desktop_real_launcher_gate.py tests/test_desktop_parity.py tests/test_desktop_work.py
        have test_the_desktop_job_runs_the_app_session_against_the_real_launcher
        ;;
    desktop)
        check "packages of the page" packages ui
        check "packages of the main process" packages electron
        check "packages of the extension" sh -c "cd '$tree/ide/vscode' && npm ci --ignore-scripts --no-audit --no-fund"
        for app in desktop/ui desktop/electron ide/vscode; do check "types of $app" types "$app"; done
        check "the page" vitests desktop/ui src/account.test.ts src/AppAccountGate.test.tsx src/AppSend.test.tsx \
            src/AppCommandReview.test.tsx src/AutomationForm.test.tsx src/AutomationRunBanner.test.tsx \
            src/RemoteSessions.test.tsx src/i18n/desktop.test.ts
        have "says the server's own time in the user's language" \
            "gives a waiting message the permissions picked before it runs (#1048)" \
            "keeps the permissions of each chat to that chat, with a message waiting in one (#1048)" \
            "leaves the permissions as they were when the server refuses others, and says so (#1048)" \
            "shows the earlier permissions until the server has taken others, and sends nothing before (#1048)" \
            "does not send a message under other permissions than those it waited for (#1048)" \
            "shows the permissions the server names for the chat, also when another program changes them (#1048)" \
            "an emptied model is cleared (#1264)" \
            "does not call an emptied model saved when the computer that holds the task kept it (#1264)" "each state in words" "waits for an approval or an answer on the other computer"
        check "the main process" vitests desktop/electron src/toml.test.ts src/policy.test.ts src/server.test.ts \
            src/automations.test.ts src/ssh-connections.test.ts \
            src/handoff.test.ts src/main-quit.test.ts src/main-router.test.ts
        have "gives a waiting message the approval mode chosen for it, in both directions (#1048)" \
            "keeps the earlier approval policy over a restart until a turn has carried it (#1048)" \
            "drops the earlier approval policy for a newer one that comes while it waits to go back (#1048)" \
            "removes a key by its name, bare or quoted, and leaves every other byte (#1264)" \
            "clears a model and an effort sent as null, and keeps those not sent (#1264)"
        check "the extension" vitests ide/vscode src/policy.test.ts
        ;;
    crates)
        rm -rf "$work/crates" && mkdir -p "$work/crates" && cp -R "$tree/ragon-rs" "$tree/contracts" "$work/crates/" &&
            rm "$work/crates/ragon-rs/Cargo.toml" || failed=1
        check "#1048 the web policy" crate web --lib policy::
        have every_conformance_vector_holds
        check "the web interface's use of both" crate web --test public_policy --test automations_primary --test automations_heartbeat
        check "#1264 the scheduler" crate automations-sched
        have a_patch_with_null_clears_the_model_and_one_without_keeps_it
        for folder in automations automations-cli; do check "$folder" crate "$folder"; done
        ;;
    launcher)
        check "the exported workspace" export_workspace
        check "#1193 the launcher's sign-in" launcher --test auth_device --test auth_commands
        have the_signin_rpc_says_how_long_the_server_pauses_sign_in
        check "the launcher's own sign-in tests" launcher --lib auth::
        ;;
    *) echo "unknown part: $part" >&2; failed=1 ;;
    esac
done
if [ "$failed" = 0 ]; then
    if [ "$parts" = "$all" ]; then result=PASS; else echo "The parts that ran ($parts) are green; the result needs all."; fi
fi
