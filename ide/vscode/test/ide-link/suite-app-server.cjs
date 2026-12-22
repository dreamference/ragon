const assert = require("node:assert/strict");
const { execFileSync, spawn } = require("node:child_process");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const path = require("node:path");
const { randomUUID } = require("node:crypto");
const vscode = require("vscode");

function deadline(promise, message, ms = 25000) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(message)), ms); }),
  ]).finally(() => clearTimeout(timer));
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const port = srv.address().port;
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

function pythonBinary() {
  if (process.env.PYTHON && fs.existsSync(process.env.PYTHON)) return process.env.PYTHON;
  return process.platform === "win32" ? "python" : "python3";
}

async function waitForHttpOk(url, timeoutMs = 15000) {
  const stopAt = Date.now() + timeoutMs;
  while (Date.now() < stopAt) {
    const ok = await new Promise((resolve) => {
      const req = http.get(url, (res) => {
        res.resume();
        resolve(res.statusCode === 200);
      });
      req.on("error", () => resolve(false));
      req.setTimeout(1000, () => {
        req.destroy();
        resolve(false);
      });
    });
    if (ok) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`stub model server never answered 200 at ${url}`);
}

function findChildAppServerPids(ragonBin, codexHome) {
  if (process.platform === "win32") return [];
  const pids = [];
  let entries = [];
  try {
    entries = fs.readdirSync("/proc");
  } catch {
    return [];
  }
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    if (pid === process.pid) continue;
    try {
      const cmdline = fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0").filter(Boolean);
      if (!cmdline.includes("app-server")) continue;
      if (!cmdline.some((arg) => arg === ragonBin || path.basename(arg) === path.basename(ragonBin) || path.basename(arg) === "codex")) {
        continue;
      }
      const environ = fs.readFileSync(`/proc/${pid}/environ`, "utf8");
      if (codexHome && !environ.includes(`CODEX_HOME=${codexHome}`)) continue;
      pids.push(pid);
    } catch {
      // Process exited while scanning.
    }
  }
  return pids;
}

// The loopback fixture observes the prompt after the TUI has decoded and formatted editor context.
async function drive(workspace, enabled, filename, selected) {
  const modules = path.join(vscode.env.appRoot, "node_modules");
  const pty = require(path.join(modules, "node-pty"));
  const { Terminal } = require(path.join(modules, "@xterm/headless"));
  const prompt = "Check the selected passage " + randomUUID();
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
        DREAMFERENCE_VLLM_HOST: "http://localhost:" + provider.address().port, RAGON_API_KEY: "fixture", TERM: "xterm-256color",
        HOME: process.env.HOME || home, USERPROFILE: process.env.USERPROFILE || home, CODEX_HOME: home,
        XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME || path.join(home, ".config"),
        XDG_RUNTIME_DIR: process.env.XDG_RUNTIME_DIR || home,
        TMPDIR: home, TEMP: home, TMP: home },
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

// Tracker #152 (b-ide-02): drive the real VS Code extension host, built ragon launcher and CI mock
// model (.github/scripts/stub_model_server.py). Verify an answer renders in the webview DOM after a
// sent message, changing air-gap reaches `ragon airgapped`, and disconnecting app-server fails.
async function driveRealAppServer(workspace, extension) {
  const repoRoot = path.resolve(__dirname, "../../../..");
  const stubScript = path.join(repoRoot, ".github", "scripts", "stub_model_server.py");
  assert.ok(fs.existsSync(stubScript), `missing CI mock model at ${stubScript}`);
  const panelBundle = process.env.RAGON_IDE_LINK_PANEL_BUNDLE;
  assert.ok(panelBundle && fs.existsSync(panelBundle), "missing bundled panel-client.js");
  const ragonBin = process.env.RAGON_IE8_TUI;
  const appHome = fs.mkdtempSync(path.join(process.env.CODEX_HOME, "app-home-"));
  const recordFile = path.join(appHome, "stub-requests.jsonl");
  const port = await freePort();
  const stubUrl = `http://127.0.0.1:${port}`;

  const stub = spawn(pythonBinary(), [stubScript, String(port), "--record", recordFile], {
    cwd: repoRoot,
    stdio: ["ignore", "ignore", "pipe"],
  });

  const prevCodexHome = process.env.CODEX_HOME;
  const prevVllmHost = process.env.DREAMFERENCE_VLLM_HOST;
  const prevApiKey = process.env.RAGON_API_KEY;
  process.env.CODEX_HOME = appHome;
  process.env.DREAMFERENCE_VLLM_HOST = stubUrl;
  process.env.RAGON_API_KEY = "fixture";

  const origCreatePanel = vscode.window.createWebviewPanel.bind(vscode.window);
  let capturedPanel = null;
  vscode.window.createWebviewPanel = function (...args) {
    const panel = origCreatePanel(...args);
    capturedPanel = panel;
    return panel;
  };

  let reportSub = null;
  try {
    await waitForHttpOk(`${stubUrl}/v1/models`);

    await vscode.commands.executeCommand("ragon.openInTab");
    assert.ok(capturedPanel, "ragon.openInTab created a real WebviewPanel");
    const webview = capturedPanel.webview;
    assert.ok(webview.html.includes("default-src 'none'"), "extension applied strict CSP");
    assert.ok(!webview.html.includes("connect-src"), "extension CSP omits connect-src");

    const pendingReports = new Map();
    let readyResolve;
    const webviewReady = new Promise((resolve) => { readyResolve = resolve; });
    reportSub = webview.onDidReceiveMessage((raw) => {
      if (!raw || typeof raw !== "object" || typeof raw.ragonRequest !== "number") return;
      const msg = raw.message;
      if (!msg || typeof msg !== "object") return;
      if (msg.type === "ideLink/ready") {
        readyResolve(msg);
      } else if (msg.type === "ideLink/report" && typeof msg.commandId === "number") {
        const waiter = pendingReports.get(msg.commandId);
        if (waiter) {
          pendingReports.delete(msg.commandId);
          if (msg.ok) waiter.resolve(msg.result);
          else waiter.reject(new Error(String(msg.error || "panel command failed")));
        }
      }
    });

    const mediaDir = vscode.Uri.joinPath(extension.extensionUri, "media");
    const scratchMediaDir = vscode.Uri.file(path.dirname(panelBundle));
    webview.options = {
      enableScripts: true,
      localResourceRoots: [mediaDir, scratchMediaDir],
    };
    const preloadUri = webview.asWebviewUri(vscode.Uri.joinPath(mediaDir, "preload.js")).toString();
    const clientUri = webview.asWebviewUri(vscode.Uri.file(panelBundle)).toString();
    const styleUri = webview.asWebviewUri(vscode.Uri.joinPath(mediaDir, "main.css")).toString();
    const csp = [
      "default-src 'none'",
      `script-src ${webview.cspSource}`,
      `style-src ${webview.cspSource}`,
      `font-src ${webview.cspSource}`,
      `img-src ${webview.cspSource}`,
    ].join("; ");
    webview.html = [
      "<!DOCTYPE html>",
      '<html lang="en">',
      "<head>",
      '<meta charset="utf-8">',
      `<meta http-equiv="Content-Security-Policy" content="${csp}">`,
      `<link rel="stylesheet" href="${styleUri}">`,
      "<title>Ragon</title>",
      "</head>",
      `<body><div id="root">Ragon is loading.</div><script src="${preloadUri}"></script><script src="${clientUri}"></script></body>`,
      "</html>",
    ].join("\n");

    const ready = await deadline(webviewReady, "real VS Code webview did not finish preload + client boot");
    assert.equal(ready.host, "ide", "preload exposed window.ragonWindowType === 'ide'");

    let nextCommandId = 1;
    function sendPanelCommand(action, extra = {}, timeoutMs = 45000) {
      const commandId = nextCommandId++;
      const promise = new Promise((resolve, reject) => {
        pendingReports.set(commandId, { resolve, reject });
      });
      webview.postMessage({ ideLinkCommand: commandId, action, ...extra });
      return deadline(promise, `webview command ${action} timed out`, timeoutMs);
    }

    const runAirgapCli = () => {
      const out = execFileSync(ragonBin, ["airgapped", "--json"], {
        cwd: workspace,
        env: { ...process.env, CODEX_HOME: appHome },
        encoding: "utf8",
        timeout: 10000,
      });
      return JSON.parse(out.trim());
    };

    // 1. Connect the panel to the real built `ragon app-server`.
    const connected = await sendPanelCommand("connect");
    assert.equal(connected.started.started, true, "work/start spawned the real ragon app-server");
    assert.equal(connected.snapshot.serverStatus, "ready");
    assert.equal(connected.snapshot.serverExits, 0);

    // Optional negative-control hook: disconnect app-server before sending a turn to prove the suite fails.
    if (process.env.RAGON_IDE_LINK_SIMULATE_DISCONNECT === "1") {
      const pids = findChildAppServerPids(ragonBin, appHome);
      for (const pid of pids) {
        try { process.kill(pid, "SIGKILL"); } catch {}
      }
      await new Promise((r) => setTimeout(r, 150));
    }

    // 2. Send a user message and verify the CI mock model's answer ("pong") renders in #root.
    const prompt = "Extension host real-server check " + randomUUID();
    const turnResult = await sendPanelCommand("sendTurn", {
      cwd: workspace,
      prompt,
      expected: "pong",
    });
    assert.ok(turnResult.threadId, "thread/start returned a real thread id");
    assert.equal(turnResult.snapshot.turnStatus, "completed");
    assert.ok(
      turnResult.snapshot.agentMessages.includes("pong"),
      `expected rendered agent-message 'pong', got ${JSON.stringify(turnResult.snapshot)}`,
    );
    assert.ok(
      turnResult.snapshot.rootText.includes("pong"),
      "webview #root textContent rendered the assistant answer",
    );
    assert.equal(turnResult.snapshot.serverExits, 0, "app-server stayed connected throughout the turn");

    const recorded = fs
      .readFileSync(recordFile, "utf8")
      .trim()
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
    assert.ok(
      recorded.some((req) => JSON.stringify(req).includes(prompt)),
      "stub_model_server.py recorded the prompt sent through ragon app-server",
    );

    // 3. Toggle air-gap on and off from the panel and verify it reaches the real `ragon airgapped` launcher.
    const initialAirgap = await sendPanelCommand("readAirgapped");
    assert.equal(initialAirgap.airgap.level, "off");
    assert.equal(runAirgapCli().level, "off");

    const toggledOn = await sendPanelCommand("setAirgapped", { level: "on" });
    assert.equal(toggledOn.airgap.level, "on");
    assert.equal(toggledOn.snapshot.airgapLevel, "on");
    assert.ok(
      toggledOn.snapshot.rootText.includes("airgapped:on"),
      "rendered webview DOM reflects airgapped:on",
    );
    assert.equal(runAirgapCli().level, "on", "ragon airgapped --json observed the panel's on toggle");

    // Policy check at airgapped on: shellCommand from the panel is refused by the extension host.
    await assert.rejects(
      () => sendPanelCommand("tryShellCommand"),
      /airgapped|refused|not allowed|shell/i,
      "airgapped on refuses thread/shellCommand through PolicyFilter",
    );

    const toggledOff = await sendPanelCommand("setAirgapped", { level: "off" });
    assert.equal(toggledOff.airgap.level, "off");
    assert.equal(toggledOff.snapshot.airgapLevel, "off");
    assert.equal(runAirgapCli().level, "off", "ragon airgapped --json observed the panel's off toggle");

    // 4. Disconnecting the real ragon app-server marks the panel exited and fails subsequent turns.
    const livePids = findChildAppServerPids(ragonBin, appHome);
    assert.ok(livePids.length >= 1 || process.platform === "win32", "located running ragon app-server child pid");
    for (const pid of livePids) {
      try { process.kill(pid, "SIGKILL"); } catch {}
    }
    let afterKill = null;
    for (let i = 0; i < 60; i++) {
      afterKill = (await sendPanelCommand("snapshot")).snapshot;
      if (afterKill.serverExits > 0) break;
      await new Promise((r) => setTimeout(r, 50));
    }
    if (livePids.length >= 1) {
      assert.ok(afterKill && afterKill.serverExits > 0, "killing app-server delivered work://exit to the panel");
      assert.equal(afterKill.serverStatus, "exited", "webview DOM rendered exited status on disconnect");
      await assert.rejects(
        () => sendPanelCommand("sendTurn", { cwd: workspace, prompt: "after disconnect", expected: "pong" }),
        /disconnected|exited|not running/i,
        "a disconnected app-server fails turn execution instead of passing",
      );
    }
  } finally {
    vscode.window.createWebviewPanel = origCreatePanel;
    reportSub?.dispose();
    capturedPanel?.dispose();
    stub.kill("SIGKILL");
    process.env.CODEX_HOME = prevCodexHome;
    if (prevVllmHost === undefined) delete process.env.DREAMFERENCE_VLLM_HOST;
    else process.env.DREAMFERENCE_VLLM_HOST = prevVllmHost;
    if (prevApiKey === undefined) delete process.env.RAGON_API_KEY;
    else process.env.RAGON_API_KEY = prevApiKey;
  }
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
  assert.ok(extension);
  await extension.activate();
  await drive(workspace, true, filename, selected);
  await drive(workspace, false, filename, selected);
  await driveRealAppServer(workspace, extension);
  fs.writeFileSync(path.join(process.env.CODEX_HOME, "passed"), "IE-8+APP-SERVER", { flag: "wx" });
};
