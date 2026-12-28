const assert = require("node:assert/strict");
const { execFileSync, fork, spawn } = require("node:child_process");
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
        DREAMFERENCE_VLLM_HOST: "http://localhost:" + provider.address().port, RAGON_API_KEY: "sk-ragon-fixture", TERM: "xterm-256color",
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

// Run the DevTools transport in the runner's Node (VS Code 1.96 embeds Node 20).
function webviewDriver() {
  const child = fork(path.join(__dirname, "webview-dom.cjs"), [], {
    execPath: process.env.RAGON_IDE_LINK_NODE,
    execArgv: [],
  });
  const pending = new Map();
  let next = 1;
  child.on("message", ({ id, value, error }) => {
    const waiter = pending.get(id);
    pending.delete(id);
    if (error) waiter?.reject(new Error(error));
    else waiter?.resolve(value);
  });
  const fail = error => {
    for (const waiter of pending.values()) waiter.reject(error);
    pending.clear();
  };
  child.on("error", fail);
  child.on("exit", code => fail(new Error("webview driver exited with status " + code)));
  return {
    evaluate(expression) {
      const id = next++;
      return deadline(new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject });
        child.send({ id, expression }, error => { if (error) reject(error); });
      }), "the editor did not respond to a DOM operation").finally(() => pending.delete(id));
    },
    close: () => { if (child.connected) child.disconnect(); },
  };
}

async function waitForPanel(dom, expression, message, { connected = true, ms = 20000 } = {}) {
  const end = Date.now() + ms;
  let shown;
  while (Date.now() < end) {
    // App.tsx shows this block when its `ragon app-server` is gone.
    const state = await dom.evaluate(`({ met: Boolean(${expression}), lost: document.querySelector(".unreachable")?.textContent ?? null,
      text: document.getElementById("root").innerText.slice(-600) })`);
    if (connected && state.lost !== null) throw new Error("Ragon app-server disconnected: " + state.lost);
    if (state.met) return;
    shown = state.text;
    await new Promise(resolve => setTimeout(resolve, 80));
  }
  throw new Error(message + "; the panel shows:\n" + shown);
}

// Trackers #152 and #433: open the panel the extension ships and work in it as a user does. Its HTML, policy,
// bridge and bundle are the ones `npm run build` made.
async function driveRealAppServer(workspace) {
  const repoRoot = path.resolve(__dirname, "../../../..");
  const stubScript = path.join(repoRoot, ".github", "scripts", "stub_model_server.py");
  assert.ok(fs.existsSync(stubScript), "missing CI mock model");
  const ragonBin = process.env.RAGON_IE8_TUI;
  const appHome = fs.mkdtempSync(path.join(process.env.CODEX_HOME, "app-home-"));
  const recordFile = path.join(appHome, "stub-requests.jsonl");
  const port = await freePort();
  const stubUrl = `http://127.0.0.1:${port}`;

  const stub = spawn(pythonBinary(), [stubScript, String(port), "--record", recordFile], {
    cwd: repoRoot,
    stdio: ["ignore", "ignore", "inherit"],
  });
  const stubExit = new Promise((resolve, reject) => {
    stub.once("exit", resolve);
    stub.once("error", reject);
  });
  void stubExit.catch(() => {});

  const overrides = { CODEX_HOME: appHome, DREAMFERENCE_VLLM_HOST: stubUrl, RAGON_API_KEY: "sk-ragon-fixture" };
  const oldEnv = Object.fromEntries(Object.keys(overrides).map(key => [key, process.env[key]]));
  Object.assign(process.env, overrides);

  const origCreatePanel = vscode.window.createWebviewPanel;
  let panel;
  vscode.window.createWebviewPanel = function (...args) {
    panel = origCreatePanel.apply(this, args);
    return panel;
  };

  let dom;
  try {
    await Promise.race([
      waitForHttpOk(`${stubUrl}/v1/models`),
      stubExit.then(code => { throw new Error("CI mock model exited with status " + code); }),
    ]);
    await vscode.commands.executeCommand("ragon.openInTab");
    assert.ok(panel, "ragon.openInTab created a real WebviewPanel");
    assert.ok(panel.webview.html.includes("default-src 'none'"), "extension applied strict CSP");
    assert.ok(!panel.webview.html.includes("connect-src"), "extension CSP omits connect-src");
    dom = webviewDriver();

    const composer = `document.querySelector(".composer textarea")`;
    const send = `document.querySelector('.composer button[aria-label="Send"]')`;
    const cliLevel = () => JSON.parse(execFileSync(ragonBin, ["airgapped", "--json"], {
      cwd: workspace,
      env: { ...process.env, CODEX_HOME: appHome },
      encoding: "utf8",
      timeout: 10000,
    })).level;
    /** Writes in the composer and presses Send, both the panel's own. */
    async function submit(text, waiting) {
      await dom.evaluate(`(() => {
        const composer = ${composer};
        composer.focus();
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set.call(composer, ${JSON.stringify(text)});
        composer.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await waitForPanel(dom, `${send} && !${send}.disabled`, "the panel offers no Send for " + text, waiting);
      await dom.evaluate(`${send}.click()`);
    }
    const info = title => `document.querySelector('.info-panel[aria-label="${title}"]')`;

    await waitForPanel(dom, `${composer} && !${composer}.disabled`, "the panel did not connect to ragon app-server");
    assert.equal(await dom.evaluate("window.ragonWindowType"), "ide");
    assert.equal(await dom.evaluate(`document.querySelector('.composer .mic, .composer [aria-label="Start dictation"]') === null`), true, "the panel offers no voice input, which the editor refuses");
    assert.deepEqual((await dom.evaluate("troubles")).filter(text => /Refused to|Content Security Policy|main\.(?:js|css)/.test(text)), [],
      "the page's policy refuses nothing the panel ships");
    assert.equal(await dom.evaluate(`document.fonts.load("16px Inter Variable").then(() => [...document.styleSheets].length > 0)`), true);

    // The page itself cannot reach out: the policy, not only the bundle test, refuses a request.
    const refused = await dom.evaluate(`new Promise(resolve => {
      const seen = [];
      document.addEventListener("securitypolicyviolation", event => seen.push(event.effectiveDirective));
      window.fetch("https://egress.invalid/ide-link").then(() => "answered", error => error.name)
        .then(outcome => setTimeout(() => resolve({ outcome, directives: seen }), 50));
    })`);
    assert.deepEqual(refused, { outcome: "TypeError", directives: ["connect-src"] }, "the page's policy refuses fetch() to an outside address");

    function disconnect() {
      const pids = findChildAppServerPids(ragonBin, appHome);
      assert.ok(pids.length, "located the app-server child for this test's isolated home");
      for (const pid of pids) {
        try { process.kill(pid, "SIGKILL"); } catch (error) { if (error.code !== "ESRCH") throw error; }
      }
    }
    // The negative control: with its app-server gone, the panel can show no answer and the suite fails.
    if (process.env.RAGON_IDE_LINK_SIMULATE_DISCONNECT === "1") {
      disconnect();
      await new Promise(resolve => setTimeout(resolve, 300));
    }

    // 1. A message sent in the panel reaches the model, and the panel renders its answer.
    const prompt = "Extension host real-server check " + randomUUID();
    await submit(prompt);
    const answers = `[...document.querySelectorAll(".item.agent .markdown, .agent .markdown")].map(answer => answer.textContent.trim())`;
    await waitForPanel(dom, `${answers}.includes("pong")`, "the panel did not render the model's answer");
    assert.ok(await dom.evaluate(`document.getElementById("root").innerText.includes(${JSON.stringify(prompt)})`), "the panel shows the sent message");
    assert.ok(fs.readFileSync(recordFile, "utf8").split("\n").filter(Boolean)
      .some(line => JSON.stringify(JSON.parse(line)).includes(prompt)),
    "the CI mock model recorded the exact message sent in the composer");

    // 2. The panel's own air-gap command changes the launcher's level, and the panel reads it back.
    assert.equal(cliLevel(), "off", "the disposable launcher starts with air-gap off");
    for (const level of ["on", "off"]) {
      await submit("/airgapped default " + level);
      await waitForPanel(dom, `${info("Airgapped")}?.querySelector("pre")`, `the panel did not show what the launcher said to ${level}`);
      assert.equal(cliLevel(), level, `the launcher did not get the panel's air-gap ${level}`);
      await submit("/airgapped");
      await waitForPanel(dom, `${info("Airgapped")}?.querySelector("p strong")?.textContent === "${level}"`, `the panel did not show air-gap ${level}`);
    }

    // 3. The panel says so when its app-server dies, and a message sent then gets no answer.
    disconnect();
    const lost = `document.querySelector(".unreachable[role=alert]")`;
    await waitForPanel(dom, lost, "the panel did not report the lost app-server", { connected: false });
    const answered = await dom.evaluate(`${answers}.length`);
    const late = "After the disconnect " + randomUUID();
    await submit(late, { connected: false });
    await new Promise(resolve => setTimeout(resolve, 1500));
    assert.ok(await dom.evaluate(`Boolean(${lost})`), "the panel still reports the lost app-server");
    assert.equal(await dom.evaluate(`${answers}.length`), answered, "no answer appears without an app-server");
    assert.ok(!fs.readFileSync(recordFile, "utf8").includes(late), "nothing reached the model without an app-server");
  } finally {
    vscode.window.createWebviewPanel = origCreatePanel;
    dom?.close();
    panel?.dispose();
    if (stub.exitCode === null && stub.signalCode === null) stub.kill("SIGKILL");
    await deadline(stubExit, "CI mock model did not stop").catch(() => {});
    for (const [key, value] of Object.entries(oldEnv)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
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
  await driveRealAppServer(workspace);
  fs.writeFileSync(path.join(process.env.CODEX_HOME, "passed"), "IE-8+APP-SERVER", { flag: "wx" });
};
