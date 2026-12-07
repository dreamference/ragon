// T7 (real editor): the packaged manifest activates, and the extension host drives the scripted
// app-server (the stand-in named in `ragon.executable`) through one turn and one diff approval.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");
const { attach, hasMethod, proposedDiffUri, turn, waitFor } = require("./drive.cjs");

const COMMANDS = ["ragon.openInTab", "ragon.diff.accept", "ragon.diff.decline", "ragon.reviewChanges", "ragon.undoTurnChanges"];

const received = (home) => {
  try {
    return fs.readFileSync(path.join(home, "received.jsonl"), "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l));
  } catch {
    return [];
  }
};

exports.run = async function run() {
  const registered = await vscode.commands.getCommands(true);
  const surface = await attach();
  for (const command of COMMANDS) {
    assert.ok(registered.includes(command) || (await vscode.commands.getCommands(true)).includes(command), `${command} is registered`);
  }
  const home = process.env.CODEX_HOME;
  try {
    const started = await surface.send({ type: "work/start" });
    assert.equal(started.started, true);
    await surface.send({ type: "work/send", message: turn(1, "n-ide-1", "Fix the retry with a file change to approve") });
    await waitFor(() => hasMethod(surface, "item/fileChange/requestApproval"), "the file-change approval");
    const modified = await waitFor(proposedDiffUri, "the proposed diff tab");
    const answer = await vscode.commands.executeCommand("ragon.diff.accept", modified);
    assert.equal(answer.won, true, "Accept on the diff won");
    await waitFor(
      () => received(home).find((line) => line.result && line.result.decision === "accept"),
      "the accept reaching the app-server",
    );
  } finally {
    surface.dispose();
  }
};
