// Run with node --test src/admin/kvPool.e2e.mjs from desktop/ui, with the UI and Electron development
// dependencies installed and a Python that can import dreamference (RAGON_PYTHON, else python3).
//
// Admin's Model Server shows the KV page pool of the node that is selected. Each node here has its own
// engine, a loopback server answering /metrics, and the status the page reads is what the node's real
// admin runner makes of it. Only the message transport between the page and the runner is stood in,
// and the monitor program, which gives the other readings.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer as createHttp } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { createServer } from "vite";

const { chromium } = createRequire(new URL("../../../electron/package.json", import.meta.url))("playwright");
const run = promisify(execFile);
const repository = fileURLToPath(new URL("../../../../", import.meta.url));
const PYTHON = process.env.RAGON_PYTHON || "python3";
// dreamference/config/ports.py: the engine listens this far from the model server's public port.
const ENGINE_PORT_OFFSET = 10000;
const PRIMARY = "11111111-1111-4111-8111-111111111111";
const MEMBER = "22222222-2222-4222-8222-222222222222";

const STATUS = `
import json, sys
from dreamference.admin.runner import AdminRunner
from dreamference.cli.monitor_command import MonitorCommand
MonitorCommand.executable = classmethod(lambda cls: sys.argv[1])
print(json.dumps(AdminRunner.run({"action": "status", "inputs": {}}, airgapped=False)))
`;

// What \`ragon-node-monitor status --json\` and \`metrics\` print: the readings that are not the pool.
const MONITOR = `#!/bin/sh
if [ "$1" = status ]; then
  echo '{"items":[{"name":"engine_health","state":"ok"},{"name":"engine_counters","values":{"sessions_resident":1,"num_queue_reqs":0}}]}'
else
  echo '{"current":{}}'
fi
`;

// Every reading of a node is a new Python process that imports the whole admin runner: status() gives it
// 20 s, and after one that was cut the page reads again only 15 s later. A wait for a reading covers both
// and the next one, which a 30 s wait did not on a loaded build host (#4076).
const READING_MS = 60_000;

let server, browser, work;
const nodes = new Map();

async function disposableNode(id, free, total) {
  const node = { free, total };
  node.engine = createHttp((request, response) => {
    if (request.url !== "/metrics") return response.writeHead(404).end();
    const gauges = node.free === null ? "" : `ragon:kv_pages_free{model_name="m"} ${node.free}.000000\n`
      + `ragon:kv_pages_total{model_name="m"} ${node.total}.000000\n`;
    response.end(gauges);
  });
  await new Promise(resolve => node.engine.listen(0, "127.0.0.1", resolve));
  node.port = node.engine.address().port - ENGINE_PORT_OFFSET;
  node.home = join(work, id);
  await mkdir(node.home);
  nodes.set(id, node);
}

async function status(id) {
  const node = nodes.get(id);
  const { stdout } = await run(PYTHON, ["-c", STATUS, join(work, "monitor")], {
    cwd: repository,
    timeout: 20000,
    env: { PATH: process.env.PATH, HOME: node.home, PYTHONPATH: repository,
      DREAMFERENCE_CONFIG_PATH: join(node.home, "none.toml"), DREAMFERENCE_VLLM_HOST: `http://127.0.0.1:${node.port}` },
  });
  return JSON.parse(stdout);
}

async function answer(message) {
  const ok = body => ({ status: 200, body });
  if (message.type === "admin/nodes") {
    return ok({ primary: PRIMARY, nodes: [{ id: MEMBER, name: "Member" }, { id: PRIMARY, name: "Primary" }] });
  }
  if (message.type === "admin/catalogue") {
    return ok({ actions: { status: { risk: "read" }, "server.logs": { risk: "read" } } });
  }
  if (message.type === "admin/run" && message.action === "status") return ok({ ok: true, risk: "read", result: await status(message.node) });
  if (message.type === "admin/run" && message.action === "server.logs") {
    return ok({ ok: true, risk: "read", result: { ok: true, fields: { events: [] } } });
  }
  return { status: 404, body: { error: { code: "not_found", message: "not in this test", requestId: "0" } } };
}

before(async () => {
  work = await mkdtemp(join(tmpdir(), "admin-kv-pool-"));
  await writeFile(join(work, "monitor"), MONITOR);
  await chmod(join(work, "monitor"), 0o755);
  await disposableNode(PRIMARY, 900, 1000);
  await disposableNode(MEMBER, 256, 1024);
  server = await createServer({ cacheDir: join(work, "vite"), server: { port: 0, hmr: false }, logLevel: "error" });
  await server.listen();
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
});
after(async () => {
  await browser?.close();
  await server?.close();
  for (const node of nodes.values()) node.engine.close();
  if (work) await rm(work, { recursive: true, force: true });
});

test("Model Server shows the selected node's live KV pool", { timeout: 300000 }, async () => {
  const page = await browser.newPage({ bypassCSP: true });
  page.setDefaultTimeout(30000);
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  await page.exposeFunction("answerAdmin", answer);
  await page.route("**/*", async route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
    if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
    return route.continue();
  });
  await page.addInitScript(() => {
    window.ragonWindowType = "electron";
    localStorage.setItem("ragon.account.token", "sample-session");
    localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
    window.electronBridge = { async sendMessageFromView(message) {
      if (message.type === "prefs/read") return { welcomed: true };
      if (message.type === "account/state") return { reachable: true, accounts: true, signedIn: true,
        user: "sample-account", role: "admin", local: false, apiKey: false, lang: "en", text: {} };
      if (message.type.startsWith("admin/")) return window.answerAdmin(message);
      if (message.type === "work/send") {
        const { id } = message.message;
        if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
      }
    } };
  });
  const pool = text => page.getByText(text, { exact: true }).waitFor({ timeout: READING_MS });
  await page.goto(origin);
  await page.getByRole("button", { name: "Admin", exact: true }).click();
  await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
  const target = page.getByLabel("Target node");
  await target.selectOption(MEMBER);
  await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Server", exact: true }).click();
  await pool("256 of 1,024 pages free");
  await target.selectOption(PRIMARY);
  await pool("900 of 1,000 pages free");
  await target.selectOption(MEMBER);
  await pool("256 of 1,024 pages free");

  // The page reads again on its own every 15 seconds.
  nodes.get(MEMBER).free = 17;
  await pool("17 of 1,024 pages free");
  await target.selectOption(PRIMARY);
  await pool("900 of 1,000 pages free");

  // An engine that reports no gauges: unavailable, not a number left from before.
  await target.selectOption(MEMBER);
  await pool("17 of 1,024 pages free");
  nodes.get(MEMBER).free = null;
  const row = page.locator("dt", { hasText: "KV page pool" }).locator("xpath=following-sibling::dd[1]");
  await row.filter({ hasNotText: "pages free" }).waitFor({ timeout: READING_MS });
  assert.match(await row.innerText(), /Unavailable/i);
});
