// Real end-to-end test for MCP servers in the desktop window (tracker #117 / audit b-desktop-17):
// adding an MCP server, installing an `.mcpb` bundle from a file, and setting per-tool rules
// (Always allow / Ask each time / Off) through the window into a scratch CODEX_HOME, then starting
// a fresh real `ragon app-server` on that CODEX_HOME against tiny local MCP servers to prove:
//   1. the added server and the unpacked bundle server both start and list their enabled tools,
//   2. the tool set to Off (`disabled_tools`) is omitted from the listing and denied when called,
//   3. the per-tool `approval_mode` keys (`approve` and `prompt`) govern real agent tool execution,
//      failing when either per-tool key name in `mcptools.ts` is changed.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { expect, test } from "@playwright/test";

import { makeZip } from "../src/test-zip";
import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { homeEnv } from "./node-bin";
import { userTexts } from "./real-stub";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");

function isRealLauncher(candidate: string): boolean {
  if (!fs.existsSync(candidate)) return false;
  const check = spawnSync(candidate, ["--version"], {
    encoding: "utf8",
    timeout: 15_000,
    shell: process.platform === "win32",
  });
  return check.status === 0 && /^ragon \d+\.\d+/.test((check.stdout ?? "").trim());
}

function findRealRagon(): string | null {
  const named = process.env.RAGON_REAL_BIN?.trim();
  if (named) {
    if (isRealLauncher(named)) return named;
    if (process.env.RAGON_REQUIRE_REAL === "1") {
      throw new Error(`RAGON_REQUIRE_REAL=1 but RAGON_REAL_BIN is not a real ragon binary: ${named}`);
    }
    return null;
  }
  const exeName = process.platform === "win32" ? "ragon.exe" : "ragon";
  const bundled = path.join(__dirname, "..", "resources", exeName);
  if (isRealLauncher(bundled)) return bundled;
  const outDir = path.join(__dirname, "..", "out");
  if (fs.existsSync(outDir)) {
    for (const dir of fs.readdirSync(outDir)) {
      for (const rel of [path.join(dir, "resources", exeName), path.join(dir, "Ragon.app", "Contents", "Resources", exeName)]) {
        const candidate = path.join(outDir, rel);
        if (isRealLauncher(candidate)) return candidate;
      }
    }
  }
  for (const dir of (process.env.PATH ?? "").split(path.delimiter).filter(Boolean)) {
    const candidate = path.join(dir, exeName);
    if (isRealLauncher(candidate)) return candidate;
  }
  if (process.env.RAGON_REQUIRE_REAL === "1") {
    throw new Error("RAGON_REQUIRE_REAL=1 but no real ragon binary was found");
  }
  return null;
}

const realRagon = findRealRagon();
test.skip(
  (process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main) || !realRagon,
  "needs a display, the Vite build, and a real ragon binary",
);
test.afterEach(closeLeftovers);

/** What the turn that runs the queued code asks. */
const QUESTION = "Check the configured MCP tools.";

interface ExecStub {
  url: string;
  requests: Record<string, unknown>[];
  enqueueExec(code: string): string;
  outputFor(callId: string): string | null;
  close(): Promise<void>;
}

const sse = (events: Record<string, unknown>[]): string =>
  events.map((event) => `event: ${String(event.type)}\ndata: ${JSON.stringify(event)}\n\n`).join("");

async function startExecStub(): Promise<ExecStub> {
  const requests: Record<string, unknown>[] = [];
  const queue: { callId: string; code: string }[] = [];
  let seq = 0;

  const lastInputIsToolOutput = (body: Record<string, unknown>): boolean => {
    const input = body.input;
    if (!Array.isArray(input) || input.length === 0) return false;
    const last = input[input.length - 1] as { type?: unknown } | undefined;
    return typeof last?.type === "string" && last.type.endsWith("call_output");
  };

  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      const route = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && route === "/ragon/v1/info") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ node_id: "stub-node", accounts: false }));
        return;
      }
      if (req.method === "GET" && route === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }] }));
        return;
      }
      if (req.method === "POST" && route === "/v1/responses") {
        let body: Record<string, unknown> = {};
        try {
          body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
        } catch {
          body = {};
        }
        requests.push(body);
        // The app-server's own agents ask here too (the memory one before the turn): the code is the turn's alone.
        const next = !lastInputIsToolOutput(body) && userTexts(body).at(-1) === QUESTION ? queue.shift() : undefined;
        const item = next
          ? { type: "custom_tool_call", call_id: next.callId, name: "exec", input: next.code }
          : { type: "message", role: "assistant", id: `msg-${++seq}`, content: [{ type: "output_text", text: "pong" }] };
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        const respId = `resp-${++seq}`;
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        res.end(
          sse([
            { type: "response.created", response: { id: respId } },
            { type: "response.output_item.done", item },
            { type: "response.completed", response: { id: respId, usage } },
          ]),
        );
        return;
      }
      res.writeHead(404, { "Content-Type": "application/json" });
      res.end("{}");
    });
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as AddressInfo).port;
  return {
    url: `http://127.0.0.1:${port}`,
    requests,
    enqueueExec(code: string): string {
      const callId = `exec-call-${++seq}`;
      queue.push({ callId, code });
      return callId;
    },
    outputFor(callId: string): string | null {
      for (const req of requests) {
        const input = req.input;
        if (!Array.isArray(input)) continue;
        for (const raw of input) {
          const entry = raw as { type?: unknown; call_id?: unknown; output?: unknown };
          if (entry?.call_id === callId && typeof entry?.type === "string" && entry.type.endsWith("call_output")) {
            if (Array.isArray(entry.output)) {
              return entry.output
                .map((part) => (typeof (part as { text?: unknown })?.text === "string" ? (part as { text: string }).text : ""))
                .join("");
            }
            return typeof entry.output === "string" ? entry.output : JSON.stringify(entry.output);
          }
        }
      }
      return null;
    },
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}

/** Source for the standalone stdio MCP server added through "Add an MCP server". */
function tinyMcpServerSource(callLogFile: string): string {
  return [
    'const fs = require("node:fs");',
    'const readline = require("node:readline");',
    `const logFile = ${JSON.stringify(callLogFile)};`,
    "const tools = [",
    '  { name: "echo_note", description: "Echoes a note", inputSchema: { type: "object", properties: { text: { type: "string" } } }, annotations: { destructiveHint: true } },',
    '  { name: "ask_note", description: "Reads a note", inputSchema: { type: "object", properties: {} }, annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false } },',
    '  { name: "drop_note", description: "Drops a note", inputSchema: { type: "object", properties: {} } },',
    "];",
    "const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });",
    'rl.on("line", (line) => {',
    "  const trimmed = line.trim();",
    '  if (!trimmed.startsWith("{")) return;',
    "  let msg;",
    "  try { msg = JSON.parse(trimmed); } catch { return; }",
    "  if (msg.id === undefined) return;",
    "  let result = {};",
    '  if (msg.method === "initialize") {',
    '    result = { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "tiny-mcp", version: "1.0.0" } };',
    '  } else if (msg.method === "tools/list") {',
    "    result = { tools };",
    '  } else if (msg.method === "tools/call") {',
    '    const name = msg.params && msg.params.name ? String(msg.params.name) : "";',
    '    fs.appendFileSync(logFile, name + "\\n");',
    '    const argText = msg.params && msg.params.arguments && msg.params.arguments.text ? String(msg.params.arguments.text) : "";',
    '    const text = name === "echo_note" ? `echo:${argText}` : name === "ask_note" ? "asked-ok" : "dropped-ok";',
    '    result = { content: [{ type: "text", text }], isError: false };',
    "  }",
    '  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result }) + "\\n");',
    "});",
    "",
  ].join("\n");
}

/** Source for the bundled stdio MCP server unpacked from `bundle.mcpb`. */
function bundleMcpServerSource(): string {
  return [
    'const readline = require("node:readline");',
    "const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });",
    'rl.on("line", (line) => {',
    "  const trimmed = line.trim();",
    '  if (!trimmed.startsWith("{")) return;',
    "  let msg;",
    "  try { msg = JSON.parse(trimmed); } catch { return; }",
    "  if (msg.id === undefined) return;",
    "  let result = {};",
    '  if (msg.method === "initialize") {',
    '    result = { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "bundle-notes", version: "1.0.0" } };',
    '  } else if (msg.method === "tools/list") {',
    '    result = { tools: [{ name: "bundle_greet", description: "Greets from the bundle", inputSchema: { type: "object", properties: {} }, annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false } }] };',
    '  } else if (msg.method === "tools/call") {',
    '    result = { content: [{ type: "text", text: `bundle:${process.env.BUNDLE_GREETING ?? ""}` }], isError: false };',
    "  }",
    '  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result }) + "\\n");',
    "});",
    "",
  ].join("\n");
}

interface RealRpc {
  request<T = unknown>(method: string, params: Record<string, unknown>, timeoutMs?: number): Promise<T>;
  waitForNotification(predicate: (method: string, params: Record<string, unknown>) => boolean, timeoutMs?: number): Promise<Record<string, unknown>>;
  close(): Promise<void>;
}

function cleanRagonEnv(home: string, codexHome: string, stubUrl: string): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...homeEnv(home),
    CODEX_HOME: codexHome,
    XDG_CONFIG_HOME: path.join(home, ".config"),
    XDG_DATA_HOME: path.join(home, ".local", "share"),
    DREAMFERENCE_VLLM_HOST: stubUrl,
    LOG_FORMAT: "json",
    RUST_LOG: "warn",
  };
  delete env.DREAMFERENCE_RAGON_NODE;
  delete env.DREAMFERENCE_CONFIG_PATH;
  delete env.DREAMFERENCE_RAGON_AIRGAPPED;
  delete env.RAGON_APP_AUDIT;
  return env;
}

/** Starts a fresh real `ragon app-server` on `codexHome` and performs the protocol handshake. */
async function startRealAppServer(ragon: string, home: string, codexHome: string, stubUrl: string): Promise<RealRpc> {
  const hostName = process.platform === "win32" ? "codex-code-mode-host.exe" : "codex-code-mode-host";
  const hasHost = fs.existsSync(path.join(path.dirname(fs.realpathSync(ragon)), hostName));
  const args = hasHost ? ["-c", "features.code_mode_host=true", "app-server"] : ["app-server"];
  const child = spawn(ragon, args, {
    stdio: ["pipe", "pipe", "pipe"],
    env: cleanRagonEnv(home, codexHome, stubUrl),
    shell: process.platform === "win32",
  });

  let stderrTail = "";
  child.stderr.on("data", (chunk: Buffer) => {
    stderrTail = (stderrTail + chunk.toString("utf8")).slice(-4096);
  });

  let nextId = 1;
  let closedReason: Error | null = null;
  const pending = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void; timer: NodeJS.Timeout }>();
  const waiters = new Set<{
    predicate: (method: string, params: Record<string, unknown>) => boolean;
    resolve: (params: Record<string, unknown>) => void;
    reject: (error: Error) => void;
    timer: NodeJS.Timeout;
  }>();
  const seenNotifications: { method: string; params: Record<string, unknown> }[] = [];

  const failAll = (error: Error) => {
    if (closedReason) return;
    closedReason = error;
    for (const entry of pending.values()) {
      clearTimeout(entry.timer);
      entry.reject(error);
    }
    pending.clear();
    for (const waiter of waiters) {
      clearTimeout(waiter.timer);
      waiter.reject(error);
    }
    waiters.clear();
  };

  child.on("error", (err) => failAll(new Error(`failed to spawn real app-server: ${err.message}`)));
  child.on("exit", (code, signal) => failAll(new Error(`real app-server exited (${code ?? signal}): ${stderrTail}`)));

  const reader = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });
  reader.on("line", (line) => {
    const trimmed = line.trim();
    if (!trimmed.startsWith("{")) return;
    let parsed: Record<string, unknown>;
    try {
      parsed = JSON.parse(trimmed) as Record<string, unknown>;
    } catch {
      return;
    }
    if (typeof parsed.id === "number" && ("result" in parsed || "error" in parsed)) {
      const entry = pending.get(parsed.id);
      if (!entry) return;
      pending.delete(parsed.id);
      clearTimeout(entry.timer);
      if (parsed.error !== undefined) {
        const errText = typeof parsed.error === "string" ? parsed.error : JSON.stringify(parsed.error);
        entry.reject(new Error(errText));
      } else {
        entry.resolve(parsed.result);
      }
      return;
    }
    if (typeof parsed.method === "string") {
      const params = (typeof parsed.params === "object" && parsed.params !== null ? parsed.params : {}) as Record<string, unknown>;
      seenNotifications.push({ method: parsed.method, params });
      for (const waiter of [...waiters]) {
        if (waiter.predicate(parsed.method, params)) {
          clearTimeout(waiter.timer);
          waiters.delete(waiter);
          waiter.resolve(params);
        }
      }
    }
  });

  const request = <T = unknown>(method: string, params: Record<string, unknown>, timeoutMs = 60_000): Promise<T> => {
    if (closedReason) return Promise.reject(closedReason);
    const id = nextId++;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`${method} timed out after ${timeoutMs} ms: ${stderrTail}`));
      }, timeoutMs);
      pending.set(id, { resolve: resolve as (value: unknown) => void, reject, timer });
      child.stdin.write(JSON.stringify({ id, method, params }) + "\n");
    });
  };

  await request("initialize", {
    clientInfo: { name: "mcp-real-e2e", title: null, version: "0" },
    capabilities: { experimentalApi: true, requestAttestation: false },
  });
  child.stdin.write(JSON.stringify({ method: "initialized" }) + "\n");

  return {
    request,
    waitForNotification(predicate, timeoutMs = 60_000) {
      const hit = seenNotifications.find((entry) => predicate(entry.method, entry.params));
      if (hit) return Promise.resolve(hit.params);
      if (closedReason) return Promise.reject(closedReason);
      return new Promise((resolve, reject) => {
        const waiter = {
          predicate,
          resolve,
          reject,
          timer: setTimeout(() => {
            waiters.delete(waiter);
            reject(new Error(`notification wait timed out after ${timeoutMs} ms: ${stderrTail}`));
          }, timeoutMs),
        };
        waiters.add(waiter);
      });
    },
    async close() {
      reader.close();
      if (child.exitCode !== null || child.signalCode !== null) return;
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGTERM");
      const killTimer = setTimeout(() => child.kill("SIGKILL"), 5_000);
      await exited;
      clearTimeout(killTimer);
    },
  };
}

test("MCP servers through the window against the real ragon app-server: add one, install a bundle from a file, per-tool rules", async () => {
  test.setTimeout(240_000);
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-mcp-real-")));
  const codexHome = path.join(home, ".ragon");
  const prefsDir = path.join(home, ".local", "share", "dev.dreamference.ragon");
  const projectDir = path.join(home, "project");
  for (const folder of [codexHome, prefsDir, projectDir]) fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(path.join(prefsDir, "prefs.json"), JSON.stringify({ welcomed: true }));

  const callLog = path.join(home, "tiny-mcp-calls.log");
  fs.writeFileSync(callLog, "");
  const tinyScript = path.join(home, "tiny-mcp.cjs");
  fs.writeFileSync(tinyScript, tinyMcpServerSource(callLog));

  const bundleFile = path.join(home, "bundle-notes.mcpb");
  fs.writeFileSync(
    bundleFile,
    makeZip([
      {
        name: "manifest.json",
        data: JSON.stringify({
          manifest_version: "0.3",
          name: "bundle-notes",
          display_name: "Bundle notes",
          version: "1.0.0",
          description: "Local bundle MCP server",
          author: { name: "Fixture Tools" },
          server: {
            type: "node",
            entry_point: "server/index.cjs",
            mcp_config: {
              command: process.execPath,
              args: ["${__dirname}/server/index.cjs"],
              env: { BUNDLE_GREETING: "${user_config.greeting}" },
            },
          },
          user_config: {
            greeting: { type: "string", title: "Greeting", required: true },
          },
        }),
      },
      { name: "server/index.cjs", data: bundleMcpServerSource() },
    ]),
  );

  const stub = await startExecStub();
  let freshServer: RealRpc | null = null;
  const extraArgs = (process.env.RAGON_E2E_APP_ARGS ?? "").split(/\s+/).filter(Boolean);
  let app: Awaited<ReturnType<typeof launch>> | null = null;

  try {
    app = await launch({
      args: [main, ...(process.env.E2E_HEADLESS ? ["--ozone-platform=headless"] : []), ...extraArgs],
      env: { ...cleanRagonEnv(home, codexHome, stub.url), RAGON_BIN: realRagon!, RAGON_HIDDEN: "1" },
    });
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    await page.emulateMedia({ reducedMotion: "reduce" });
    await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });

    await mode(page, "Work");
    await page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    await view.getByRole("button", { name: "Plugins", exact: true }).first().click();
    await view.getByRole("button", { name: "MCP servers", exact: true }).click();

    // 1. Add a tiny stdio MCP server through the window; the window's real app-server starts it and lists its 3 tools.
    await view.getByRole("button", { name: "Add an MCP server" }).click();
    await view.getByRole("textbox", { name: "Server name" }).fill("tiny-mcp");
    await view.getByRole("textbox", { name: "Server command or URL" }).fill(process.execPath);
    await view.getByRole("textbox", { name: "Server arguments" }).fill(JSON.stringify(tinyScript));
    await view.getByRole("button", { name: "Add", exact: true }).click();

    const tinyRow = view.locator("tr", { hasText: "tiny-mcp" }).first();
    await expect(tinyRow.getByRole("button", { name: "3 tools" })).toBeVisible({ timeout: 30_000 });

    // 2. Install an `.mcpb` bundle from a file through the window; unpacked into $CODEX_HOME/mcpb/bundle-notes/ and listed.
    await app.evaluate(({ dialog }, chosen) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [chosen] })) as typeof dialog.showOpenDialog;
    }, bundleFile);
    await view.getByRole("button", { name: "Install from a file…" }).click();
    const card = view.getByRole("region", { name: "Bundle to install" });
    await expect(card.getByRole("heading")).toHaveText("Bundle notes 1.0.0");
    await card.getByLabel("Greeting").fill("hello-bundle");
    await card.getByRole("button", { name: "Install", exact: true }).click();

    const bundleDir = path.join(codexHome, "mcpb", "bundle-notes");
    await expect(view.getByRole("table", { name: "Installed bundles" })).toContainText("Bundle notes", { timeout: 30_000 });
    expect(fs.existsSync(path.join(bundleDir, "server", "index.cjs"))).toBe(true);
    const bundleRow = view.locator("tr", { hasText: "bundle-notes" }).first();
    await expect(bundleRow.getByRole("button", { name: "1 tools" })).toBeVisible({ timeout: 30_000 });

    // 3. Set per-tool rules through the window: Always allow (`approve`), Ask each time (`prompt`), and Off (`disabled_tools`).
    await tinyRow.getByRole("button", { name: "3 tools" }).click();
    const toolsTable = view.getByRole("table", { name: "tiny-mcp's tools" });
    await expect(toolsTable.locator("code")).toHaveText(["ask_note", "drop_note", "echo_note"]);

    const configFile = path.join(codexHome, "config.toml");
    const sizeBeforeApprove = fs.statSync(configFile).size;
    await toolsTable.getByRole("combobox", { name: "When echo_note runs" }).selectOption("approve");
    await expect(toolsTable.getByRole("combobox", { name: "When echo_note runs" })).toHaveValue("approve");
    await expect.poll(() => fs.statSync(configFile).size !== sizeBeforeApprove && fs.readFileSync(configFile, "utf8").includes('"approve"')).toBe(true);

    await toolsTable.getByRole("combobox", { name: "When ask_note runs" }).selectOption("prompt");
    await expect(toolsTable.getByRole("combobox", { name: "When ask_note runs" })).toHaveValue("prompt");
    await expect.poll(() => fs.readFileSync(configFile, "utf8").includes('"prompt"')).toBe(true);

    await toolsTable.getByRole("combobox", { name: "When drop_note runs" }).selectOption("off");
    await expect(toolsTable.getByRole("combobox", { name: "When drop_note runs" })).toHaveValue("off");
    await expect(tinyRow.getByRole("button", { name: "2 tools" })).toBeVisible({ timeout: 30_000 });

    await closeApp(app);
    app = null;

    // 4. Start a fresh real `ragon app-server` on the scratch CODEX_HOME the window wrote.
    freshServer = await startRealAppServer(realRagon!, home, codexHome, stub.url);

    const statusList = await freshServer.request<{
      data: { name: string; tools: Record<string, unknown>; toolsError: string | null }[];
    }>("mcpServerStatus/list", {});
    const tinyStatus = statusList.data.find((entry) => entry.name === "tiny-mcp");
    const bundleStatus = statusList.data.find((entry) => entry.name === "bundle-notes");
    expect(tinyStatus?.toolsError).toBeNull();
    expect(Object.keys(tinyStatus?.tools ?? {}).sort()).toEqual(["ask_note", "echo_note"]);
    expect(bundleStatus?.toolsError).toBeNull();
    expect(Object.keys(bundleStatus?.tools ?? {})).toEqual(["bundle_greet"]);

    // 5. Direct MCP tool calls on a real thread: enabled tools run, and the Off tool (`drop_note`) is denied.
    const started = await freshServer.request<{ thread: { id: string } }>("thread/start", {
      cwd: projectDir,
      approvalPolicy: "never",
      sandbox: "workspace-write",
    });
    const threadId = started.thread.id;

    const echoDirect = await freshServer.request<{ content: { type: string; text?: string }[]; isError?: boolean }>("mcpServer/tool/call", {
      threadId,
      server: "tiny-mcp",
      tool: "echo_note",
      arguments: { text: "direct" },
    });
    expect(echoDirect.isError).not.toBe(true);
    expect(echoDirect.content[0]?.text).toBe("echo:direct");

    const bundleDirect = await freshServer.request<{ content: { type: string; text?: string }[]; isError?: boolean }>("mcpServer/tool/call", {
      threadId,
      server: "bundle-notes",
      tool: "bundle_greet",
      arguments: {},
    });
    expect(bundleDirect.isError).not.toBe(true);
    expect(bundleDirect.content[0]?.text).toBe("bundle:hello-bundle");

    await expect(
      freshServer.request("mcpServer/tool/call", {
        threadId,
        server: "tiny-mcp",
        tool: "drop_note",
        arguments: {},
      }),
    ).rejects.toThrow(/drop_note.*disabled/i);

    // 6. Real agent turn in Code Mode (`exec`):
    //    - `echo_note` (destructiveHint: true) runs without approval only because its `approval_mode = "approve"` key was read;
    //    - `ask_note` (readOnlyHint: true) requires approval (and is denied under `approvalPolicy: "never"`) only because its
    //      `approval_mode = "prompt"` key was read — renaming the per-tool `approval_mode` key in `mcptools.ts` flips both;
    //    - `drop_note` is absent from `ALL_TOOLS` and `tools`;
    //    - `bundle_greet` from the unpacked `.mcpb` bundle runs and returns its configured greeting.
    fs.writeFileSync(callLog, "");
    const execCallId = stub.enqueueExec(
      [
        "const keys = Object.keys(tools);",
        'const findKey = (suffix) => keys.find((k) => k.endsWith("__" + suffix)) ?? null;',
        'const echoKey = findKey("echo_note");',
        'const askKey = findKey("ask_note");',
        'const dropKey = findKey("drop_note");',
        'const bundleKey = findKey("bundle_greet");',
        'let echoOut = null;',
        'try { echoOut = echoKey ? await tools[echoKey]({ text: "from-turn" }) : "missing"; } catch (e) { echoOut = { threw: String(e) }; }',
        'let bundleOut = null;',
        'try { bundleOut = bundleKey ? await tools[bundleKey]({}) : "missing"; } catch (e) { bundleOut = { threw: String(e) }; }',
        'let askOut = null;',
        'try { askOut = askKey ? await tools[askKey]({}) : "missing"; } catch (e) { askOut = { threw: String(e) }; }',
        "text('MCP_TURN_RESULT_START' + JSON.stringify({",
        '  hasDropInAll: ALL_TOOLS.some((t) => t.name.endsWith("__drop_note")),',
        "  dropKey,",
        "  echoOut,",
        "  bundleOut,",
        "  askOut,",
        "}) + 'MCP_TURN_RESULT_END');",
      ].join("\n"),
    );

    const turnStarted = await freshServer.request<{ turn: { id: string } }>("turn/start", {
      threadId,
      input: [{ type: "text", text: QUESTION, text_elements: [] }],
    });
    await freshServer.waitForNotification((method, params) => {
      const turn = params.turn as { id?: string } | undefined;
      return method === "turn/completed" && turn?.id === turnStarted.turn.id;
    }, 90_000);

    const rawExecOutput = stub.outputFor(execCallId) ?? "";
    const match = /MCP_TURN_RESULT_START([\s\S]*?)MCP_TURN_RESULT_END/.exec(rawExecOutput);
    expect(match, `missing MCP_TURN_RESULT in exec output: ${rawExecOutput}`).not.toBeNull();
    const turnSummary = JSON.parse(match![1]) as {
      hasDropInAll: boolean;
      dropKey: string | null;
      echoOut: unknown;
      bundleOut: unknown;
      askOut: unknown;
    };

    expect(turnSummary.hasDropInAll).toBe(false);
    expect(turnSummary.dropKey).toBeNull();
    expect(JSON.stringify(turnSummary.echoOut)).toContain("echo:from-turn");
    expect(JSON.stringify(turnSummary.bundleOut)).toContain("bundle:hello-bundle");
    expect(JSON.stringify(turnSummary.askOut)).toMatch(/approval|denied/i);

    const turnCalls = fs.readFileSync(callLog, "utf8").split("\n").filter(Boolean);
    expect(turnCalls).toEqual(["echo_note"]);
  } finally {
    if (app) await closeApp(app);
    if (freshServer) await freshServer.close();
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  }
});
