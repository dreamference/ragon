const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const path = require("node:path");
const { randomUUID } = require("node:crypto");
const { setTimeout: delay } = require("node:timers/promises");
const vscode = require("vscode");

function deadline(promise, message, ms = 20000) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(message)), ms); }),
  ]).finally(() => clearTimeout(timer));
}

// The loopback fixture observes the prompt after the TUI has decoded and formatted editor context.
async function drive(workspace, enabled, filename, selected) {
  const modules = path.join(vscode.env.appRoot, "node_modules");
  const pty = require(path.join(modules, "node-pty"));
  const { Terminal } = require(path.join(modules, "@xterm/headless"));
  const prompt = "Check the selected passage.";
  const userTexts = body => body.input.filter(item => item.role === "user").flatMap(item =>
    Array.isArray(item.content) ? item.content.map(part => part.text || "") : [item.content]);
  let received, failed;
  const request = new Promise((resolve, reject) => { received = resolve; failed = reject; });
  const provider = http.createServer((req, res) => {
    if (req.method === "GET" && req.url === "/v1/models") {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ data: [{ id: "fixture", owned_by: "vllm", max_model_len: 65536 }] }));
      return;
    }
    if (req.method !== "POST" || !req.url.endsWith("/responses")) {
      res.writeHead(404).end();
      return;
    }
    const parts = [];
    let size = 0;
    req.on("error", failed);
    req.on("data", chunk => {
      size += chunk.length;
      if (size > 1024 * 1024) { failed(new Error("oversized fixture request")); req.destroy(); }
      else parts.push(chunk);
    });
    req.on("end", () => {
      res.writeHead(400).end();
      try {
        // The TUI also sends requests of its own (memories): only the submitted turn is checked.
        const body = JSON.parse(Buffer.concat(parts));
        if (userTexts(body).some(text => text.includes(prompt))) received(body);
      } catch (error) { failed(error); }
    });
  });
  await new Promise((resolve, reject) => provider.once("error", reject).listen(0, "localhost", resolve));
  const screen = new Terminal({ cols: 120, rows: 35, scrollback: 100, allowProposedApi: true });
  const home = process.env.CODEX_HOME;
  const config = [
    'model_provider = "fixture"', 'model = "fixture"', 'check_for_update_on_startup = false',
    'disable_paste_burst = true', 'approval_policy = "never"', 'sandbox_mode = "read-only"',
    '[model_providers.fixture]', 'name = "fixture"', 'wire_api = "responses"',
    'base_url = "http://localhost:' + provider.address().port + '/v1"',
    '[projects.' + JSON.stringify(workspace) + ']', 'trust_level = "trusted"',
  ].join("\n");
  let child;
  try {
    fs.writeFileSync(path.join(home, "config.toml"), config);
    child = pty.spawn(process.env.RAGON_IE8_TUI, ["--no-alt-screen", "-c", 'model_provider="fixture"', "--model", "fixture"], {
      cwd: workspace, cols: 120, rows: 35, name: "xterm-256color",
      env: { PATH: process.env.PATH, ...(process.env.SystemRoot && { SystemRoot: process.env.SystemRoot }),
        DREAMFERENCE_VLLM_HOST: "http://localhost:" + provider.address().port, RAGON_API_KEY: "sk-ragon-fixture", TERM: "xterm-256color",
        HOME: home, USERPROFILE: home, CODEX_HOME: home, TMPDIR: home, TEMP: home, TMP: home },
    });
    const text = () => {
      const buf = screen.buffer.active;
      return Array.from({ length: buf.length }, (_, i) => buf.getLine(i).translateToString(true)).join("\n");
    };
    screen.onData(data => child.write(data));
    let bytes = 0;
    child.onData(data => {
      bytes += Buffer.byteLength(data);
      if (bytes > 4 * 1024 * 1024) child.kill();
      else screen.write(data);
    });
    const exited = new Promise((_, reject) => child.onExit(e => reject(new Error("TUI exited " + e.exitCode))));
    // Race each wait against early TUI exit, including a failure before it paints its prompt.
    async function until(pattern) {
      let listener;
      try {
        await deadline(Promise.race([exited, new Promise(resolve => {
          const check = () => { if (pattern.test(text())) resolve(); };
          listener = screen.onWriteParsed(check);
          check();
        })]), "TUI did not show " + pattern);
      } catch (error) {
        throw new Error(error.message + "\n" + text().slice(-2000));
      } finally { listener?.dispose(); }
    }
    await until(/Ask Ragon|context left|shortcuts|for commands/i);
    child.write(enabled ? "/ide on\r" : "/ide off\r");
    await until(enabled ? /IDE context is on\./ : /IDE context is off\./);
    child.write(prompt + "\r");
    const body = await deadline(Promise.race([request, exited]), "TUI sent no turn to the fixture");
    const user = userTexts(body).find(text => text.includes(prompt));
    assert.ok(user, "the submitted turn reached the fixture");
    if (enabled) {
      assert.ok(user.includes("## Active file: " + filename), "TUI received the open file");
      assert.ok(user.includes("## Active selection of the file:\n" + selected + "\n"), "TUI received the selection");
    } else {
      assert.ok(!user.includes(filename) && !user.includes(selected), "disabled context stayed private");
    }
  } finally {
    child?.kill();
    screen.dispose();
    provider.closeAllConnections();
    await new Promise(resolve => provider.close(resolve));
  }
}

async function checkStartupActivation(extension) {
  for (let attempt = 0; attempt < 100 && !extension.isActive; attempt++) await delay(50);
  assert.ok(extension.isActive, "the installed extension activated before opening its panel or running a command");
}

async function checkInstalledContext(extension, workspace, filename, selected) {
  assert.equal(path.dirname(fs.realpathSync(extension.extensionPath)), fs.realpathSync(process.env.RAGON_IE8_INSTALLED_DIR),
    "VS Code loaded the extension installed from the VSIX");
  await checkStartupActivation(extension);
  // The manifest shows these to the user; the entry point must answer each one. The commands of the
  // switched-off native diffs exist only with their switch.
  const { commands, menus } = extension.packageJSON.contributes;
  const gated = new Set(menus.commandPalette.filter(item => item.when).map(item => item.command));
  const promised = commands.map(item => item.command).filter(command => !gated.has(command));
  assert.ok(promised.includes("ragon.openInTab"), "the manifest offers the panel as an editor tab");
  const registered = new Set(await vscode.commands.getCommands(true));
  assert.deepEqual(promised.filter(command => !registered.has(command)), [], "contributed commands nobody registered");
  const { defaultSocketPath, encodeFrame, FrameDecoder } = require(path.join(extension.extensionPath, "dist/ipc.js"));
  const endpoint = defaultSocketPath();
  // Activation starts the listener asynchronously. Wait for the Unix socket before sending a frame.
  for (let attempt = 0; attempt < 100 && !fs.existsSync(endpoint); attempt++) await delay(20);
  const ask = () => askContext({ endpoint, encodeFrame, FrameDecoder }, workspace);
  const { activeFile } = await ask();
  assert.equal(activeFile.path, filename);
  assert.equal(activeFile.activeSelectionContent, selected);
  await checkLongSelections(ask);
}

// The editor's documents refuse a range that is not its own class, which no stand-in proves (#6070).
async function checkLongSelections(ask) {
  const cap = 40_000;
  for (const [kind, text] of [["one line", "x".repeat(100_000)], ["many lines", "0123456789\n".repeat(10_000)]]) {
    const name = "long-" + randomUUID() + ".txt";
    const file = vscode.Uri.joinPath(vscode.workspace.workspaceFolders[0].uri, name);
    await vscode.workspace.fs.writeFile(file, Buffer.from(text));
    const document = await vscode.workspace.openTextDocument(file);
    const editor = await vscode.window.showTextDocument(document);
    editor.selection = new vscode.Selection(document.positionAt(0), document.positionAt(text.length));
    const { activeFile } = await ask();
    assert.equal(activeFile.path, name, "the context names the file with a long selection of " + kind);
    assert.equal(activeFile.activeSelectionContent, text.slice(0, cap), "the long selection of " + kind + " arrives cut at its cap");
  }
}

async function askContext({ endpoint, encodeFrame, FrameDecoder }, workspace) {
  const client = net.createConnection(endpoint);
  const decoder = new FrameDecoder();
  try {
    const reply = await deadline(new Promise((resolve, reject) => {
      client.on("error", reject);
      client.on("end", () => reject(new Error("installed extension closed the context socket")));
      client.on("data", chunk => {
        try {
          const [frame] = decoder.push(chunk);
          if (frame) resolve(frame);
        } catch (error) { reject(error); }
      });
      client.write(encodeFrame({
        type: "request", requestId: "vsix-smoke", sourceClientId: "codex-tui", version: 0,
        method: "ide-context", params: { workspaceRoot: workspace },
      }));
    }), "installed extension did not answer the context request");
    assert.equal(reply.requestId, "vsix-smoke");
    assert.equal(reply.resultType, "success", "the installed extension answered with a context");
    return reply.result.ideContext;
  } finally {
    client.destroy();
  }
}

// Exercise the shared send check inside the editor host with a real open document.
async function checkCompletedChange(editor) {
  const { ApprovalSession } = require(path.join(process.env.CODEX_HOME, "approvals.cjs"));
  const writes = [];
  const session = new ApprovalSession(() => vscode.workspace.workspaceFolders[0].uri.fsPath,
    async answer => { writes.push(answer); }, null, () => "en");
  const scope = { threadId: "thread", turnId: "turn" };
  const item = { id: "patch", type: "fileChange", status: "inProgress",
    changes: [{ path: editor.document.uri.fsPath, kind: { type: "update" }, diff: "@@ -1 +1 @@\n-a\n+b" }] };
  session.receive({ method: "item/started", params: { ...scope, item } });
  session.receive({ id: 7, method: "item/fileChange/requestApproval", params: { ...scope, itemId: item.id } });
  session.receive({ method: "item/completed", params: { ...scope, item: { ...item, status: "completed" } } });
  await assert.rejects(session.sendChecked({ id: 7, result: { decision: "accept" } }), {
    message: require("../../src/i18n/en.json").approvalOver,
  });
  const decline = { id: 7, result: { decision: "decline" } };
  await session.sendChecked(decline);
  assert.deepEqual(writes, [decline]);
}

exports.run = async function () {
  const workspace = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const filename = "sample-" + randomUUID() + ".txt";
  const selected = "selected-" + randomUUID();
  const file = vscode.Uri.joinPath(vscode.workspace.workspaceFolders[0].uri, filename);
  await vscode.workspace.fs.writeFile(file, Buffer.from("outside\n" + selected + "\noutside\n"));
  const editor = await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(file));
  editor.selection = new vscode.Selection(1, 0, 1, selected.length);
  const extension = vscode.extensions.getExtension("dreamference.ragon");
  assert.ok(extension, "VS Code discovered dreamference.ragon");
  if (process.env.RAGON_IE8_INSTALLED_DIR) {
    await checkInstalledContext(extension, workspace, filename, selected);
    console.log("IDE-link passed from the installed VSIX");
  } else {
    await extension.activate();
    await checkCompletedChange(editor);
    await drive(workspace, true, filename, selected);
    await drive(workspace, false, filename, selected);
  }
  fs.writeFileSync(path.join(process.env.CODEX_HOME, "passed"), "IE-8", { flag: "wx" });
};
