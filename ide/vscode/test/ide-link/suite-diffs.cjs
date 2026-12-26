const assert = require("node:assert/strict");
const { fork } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const vscode = require("vscode");

const home = process.env.CODEX_HOME;
const say = (frame) => fs.appendFileSync(path.join(home, "say.jsonl"), JSON.stringify(frame) + "\n");
const answers = () => fs.readFileSync(path.join(home, "heard.jsonl"), "utf8").split("\n").filter(Boolean)
  .map((line) => JSON.parse(line)).filter((frame) => !("method" in frame));

async function until(check, message) {
  const end = Date.now() + 15000;
  let last;
  while (Date.now() < end) {
    last = await check();
    if (last) return last;
    await delay(80);
  }
  throw new Error(message);
}

/** The editor's own page, read and clicked through DevTools (webview-dom.cjs). */
function workbench() {
  const child = fork(path.join(__dirname, "webview-dom.cjs"), [], { execPath: process.env.RAGON_IDE_LINK_NODE, execArgv: [] });
  const pending = new Map();
  let next = 1;
  child.on("message", ({ id, value, error }) => {
    const [resolve, reject] = pending.get(id) ?? [];
    pending.delete(id);
    if (error) reject?.(new Error(error));
    else resolve?.(value);
  });
  return {
    evaluate: (expression) => new Promise((resolve, reject) => {
      pending.set(next, [resolve, reject]);
      child.send({ id: next++, expression, workbench: true });
    }),
    close: () => child.disconnect(),
  };
}

exports.run = async function run() {
  const workspace = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const names = ["a", "b", "c", "d", "e"].map((name) => `${name}.txt`);
  for (const name of names) fs.writeFileSync(path.join(workspace, name), "before\n");
  await vscode.commands.executeCommand("ragon.panel.focus");
  await until(() => fs.existsSync(path.join(home, "heard.jsonl")), "the panel did not start the agent");
  const page = workbench();
  try {
    const change = (name) => ({ path: name, kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-before\n+after\n" });
    /** One turn of its own thread, with one change waiting for an answer. */
    const turn = (id, files) => {
      const about = { threadId: `thread-${id}`, turnId: `turn-${id}` };
      say({ method: "thread/started", params: { thread: { id: about.threadId, cwd: workspace } } });
      say({ method: "turn/started", params: { ...about, turn: { id: about.turnId } } });
      say({ method: "item/started", params: { ...about, item: { id: "patch", type: "fileChange", status: "inProgress", changes: files.map(change) } } });
    };
    const ask = (id, request, extra = {}) => say({
      id: request, method: "item/fileChange/requestApproval",
      params: { threadId: `thread-${id}`, turnId: `turn-${id}`, itemId: "patch", startedAtMs: 1, ...extra },
    });
    /** Per editor group, left to right: the buttons of ours in its title bar. */
    const groups = () => page.evaluate(`[...document.querySelectorAll(".editor-group-container")]
      .sort((a, b) => a.getBoundingClientRect().left - b.getBoundingClientRect().left)
      .map((group) => [...group.querySelectorAll(".editor-actions .action-label")].map((button) => button.getAttribute("aria-label") ?? "")
        .map((label) => /Accept/.test(label) ? "accept" : /Decline/.test(label) ? "decline" : null).filter(Boolean))`);
    const shows = async (expected, message) => {
      let seen;
      await until(async () => JSON.stringify(seen = await groups()) === JSON.stringify(expected), "")
        .catch(() => { throw new Error(`${message}: expected ${JSON.stringify(expected)}, the title bars show ${JSON.stringify(seen)}`); });
      // A button that comes late counts too.
      await delay(400);
      assert.deepEqual(await groups(), expected, message);
    };
    const press = (group, word) => page.evaluate(`(() => {
      const found = [...document.querySelectorAll(".editor-group-container")]
        .sort((a, b) => a.getBoundingClientRect().left - b.getBoundingClientRect().left)[${group}];
      [...found.querySelectorAll(".editor-actions .action-label")].find((button) => (button.getAttribute("aria-label") ?? "").includes("${word}")).click();
    })()`);
    /** Opens entry `index` of "Open native diff". */
    const open = async (index) => {
      const opened = vscode.commands.executeCommand("ragon.openNativeDiff");
      await until(() => page.evaluate(`document.querySelectorAll(".quick-input-widget .monaco-list-row").length > 0`), "no list of diffs");
      for (let step = 0; step < index; step++) await vscode.commands.executeCommand("workbench.action.quickOpenSelectNext");
      await vscode.commands.executeCommand("workbench.action.acceptSelectedQuickOpenItem");
      await opened;
    };
    const both = ["accept", "decline"];
    const answered = (expected, message) => until(() => JSON.stringify(answers()) === JSON.stringify(expected), message)
      .catch(() => assert.deepEqual(answers(), expected, message));

    turn(1, ["a.txt", "b.txt"]);
    turn(2, ["c.txt", "d.txt"]);
    turn(3, ["e.txt"]);
    ask(1, 101);
    ask(2, 102, { availableDecisions: ["decline"] });
    ask(3, 103);
    await delay(500);

    // The list: all of turn 1, a, b, all of turn 2, c, d, e.
    await open(0);
    await shows([both], "one diff of several files");

    // Beside it another request's, which takes no Accept: no title bar may answer for the other.
    await vscode.commands.executeCommand("workbench.action.newGroupRight");
    await open(3);
    await shows([["decline"], ["decline"]], "two diffs of several files, the right one active");
    await press(1, "Decline");
    await delay(500);
    assert.deepEqual(answers(), [], "a press that could be for either diff answers nothing");
    await vscode.commands.executeCommand("workbench.action.focusFirstEditorGroup");
    await shows([["decline"], ["decline"]], "two diffs of several files, the left one active");

    // A diff of one file has an address of its own, and one diff of several files is no longer in doubt.
    await vscode.commands.executeCommand("workbench.action.focusSecondEditorGroup");
    await open(6);
    await shows([both, both], "a diff of several files, and one of a single file, which is active");
    await press(0, "Accept");
    await answered([{ id: 101, result: { decision: "accept" } }], "the button above the left diff answers the left request");
    await shows([both], "the answered diff closed");
    await press(0, "Accept");
    await answered([101, 103].map((id) => ({ id, result: { decision: "accept" } })), "the button above the single file answers its request");

    // One file of two: the request is more than the diff shows.
    turn(4, ["a.txt", "b.txt"]);
    ask(4, 104);
    await delay(500);
    await open(4);
    await shows([["decline"]], "one file of a request for two");
    fs.writeFileSync(path.join(home, "passed"), "yes");
  } finally {
    page.close();
  }
};
