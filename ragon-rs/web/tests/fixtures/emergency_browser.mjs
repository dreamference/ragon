import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { stat } from "node:fs/promises";
import { createServer } from "node:net";
import { createRequire } from "node:module";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const [url, home, python] = process.argv.slice(2);
const require = createRequire(join(process.env.RAGON_BROWSER_E2E_MODULES, "package.json"));
const { chromium } = require("playwright");

// A separate process owns the model port. Its HTTP response identifies the running instance.
const serviceScript = `
  const http = require("node:http");
  process.on("disconnect", () => process.exit());
  const server = http.createServer((_, reply) => reply.end(String(process.pid)));
  server.listen(Number(process.argv[1]), "127.0.0.1", () => {
    console.log(server.address().port);
  });
`;
let model;
let modelPort = 0;
async function start() {
  assert.equal(model, undefined);
  model = spawn(process.execPath, ["-e", serviceScript, String(modelPort)], {
    stdio: ["ignore", "pipe", "inherit", "ipc"],
  });
  const [port] = await Promise.race([once(model.stdout, "data"), once(model, "exit")]);
  assert.ok(Number(port), "synthetic model failed to bind");
  modelPort = Number(port);
}
async function stop() {
  if (!model) return;
  if (model.exitCode === null && model.signalCode === null) {
    const exited = once(model, "exit");
    model.kill();
    await exited;
  }
  model = undefined;
}

const operations = [];
const control = createServer({ allowHalfOpen: true }, socket => {
  let verb = "";
  socket.setEncoding("ascii");
  socket.on("data", chunk => { verb += chunk; });
  socket.on("end", async () => {
    try {
      assert.ok(verb === "stop" || verb === "start");
      if (verb === "stop") await stop();
      else await start();
      operations.push(verb);
      socket.end("ok");
    } catch (error) {
      console.error(error);
      socket.end("failed");
    }
  });
});

let browser;
try {
  await start();
  const runningModel = async () => {
    const response = await fetch(`http://127.0.0.1:${modelPort}`, {
      signal: AbortSignal.timeout(1000),
    });
    return Number(await response.text());
  };
  const oldPid = await runningModel();
  assert.equal(oldPid, model.pid);

  control.listen(join(home, "model.sock"));
  await once(control, "listening");
  const fixture = fileURLToPath(new URL("emergency_secondary.py", import.meta.url));
  const code = execFileSync(python, [fixture, "init", String(modelPort)], {
    env: { ...process.env, HOME: home },
    encoding: "utf8",
    timeout: 30_000,
  }).trim();

  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });
  const page = await browser.newPage();
  page.setDefaultTimeout(30_000);
  assert.equal((await page.goto(`${url}/emergency`)).status(), 200);
  const running = `Running on port ${modelPort}`;
  await page.getByText(running, { exact: true }).waitFor();

  const form = page.locator("#emergency-restart");
  await form.getByLabel("Emergency code").fill(code);
  const [restart] = await Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === "/api/emergency/restart"),
    form.getByRole("button", { name: "Restart the model server" }).click(),
  ]);
  await page.waitForFunction(() => {
    const message = document.querySelector("#emergency-result").textContent;
    return message && message !== "Working…";
  });
  assert.equal(restart.status(), 200, await page.locator("#emergency-result").textContent());
  await page.getByRole("status").filter({
    hasText: `The model server on port ${modelPort} is being stopped and started again`,
  }).waitFor();

  const deadline = Date.now() + 30_000;
  while (operations.length < 2 && Date.now() < deadline) await delay(50);
  assert.deepEqual(operations, ["stop", "start"]);
  const newPid = await runningModel();
  assert.equal(newPid, model.pid);
  assert.notEqual(newPid, oldPid, "Restart left the old process serving");
  await assert.rejects(stat(join(home, "root/var/lib/ragon-node-root/emergency-code")), {
    code: "ENOENT",
  });

  // Reload after restart so the Running status must come from a fresh status request.
  assert.equal((await page.reload()).status(), 200);
  await page.getByText(running, { exact: true }).waitFor();
  console.log("Restart acknowledged in the page, one-time code consumed, model process replaced");
} finally {
  await browser?.close();
  control.close();
  await stop();
}
