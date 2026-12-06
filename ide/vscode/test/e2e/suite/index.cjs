// The extension-host side of T7: the real VS Code API loads the extension and registers its commands.
// The scripted app-server scenarios run in-process in test/e2e/harness.test.ts; this suite proves the
// packaged manifest activates in a real editor.
const assert = require("node:assert/strict");
const vscode = require("vscode");

const COMMANDS = ["ragon.openInTab", "ragon.diff.accept", "ragon.diff.decline", "ragon.reviewChanges", "ragon.undoTurnChanges"];

exports.run = async function run() {
  const extension = vscode.extensions.all.find((e) => e.packageJSON && e.packageJSON.name === "ragon");
  assert.ok(extension, "the ragon extension is loaded");
  await extension.activate();
  const registered = await vscode.commands.getCommands(true);
  for (const command of COMMANDS) {
    assert.ok(registered.includes(command), `${command} is registered`);
  }
};
