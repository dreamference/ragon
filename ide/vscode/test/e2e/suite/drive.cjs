// Drives the extension host from inside a real editor: a headless panel (the extension's `e2e`
// hook, on only when RAGON_VSCODE_E2E=1) sends the same messages the webview would.
const assert = require("node:assert/strict");
const vscode = require("vscode");

exports.waitFor = async function waitFor(check, what, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const found = check();
    if (found) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};

exports.attach = async function attach() {
  const extension = vscode.extensions.all.find((e) => e.packageJSON && e.packageJSON.name === "ragon");
  assert.ok(extension, "the ragon extension is loaded");
  const api = await extension.activate();
  assert.ok(api && api.e2e, "the e2e hook is on (RAGON_VSCODE_E2E=1)");
  return api.e2e.attach();
};

exports.turn = require("./frames.cjs").turnStart;

/** The proposed side of an open approval diff tab, or undefined. */
exports.proposedDiffUri = function proposedDiffUri() {
  for (const group of vscode.window.tabGroups.all) {
    for (const tab of group.tabs) {
      const input = tab.input;
      if (input && input.modified && input.modified.scheme === "ragon-proposed") return input.modified;
    }
  }
  return undefined;
};

exports.hasMethod = (surface, method) =>
  surface.events.some((e) => e && e.payload && e.payload.method === method);
