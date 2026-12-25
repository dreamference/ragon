import { execFileSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { expect, test, type Page } from "@playwright/test";
import { WebSocketServer } from "ws";
import { closeApp, closeLeftovers, launch } from "./apps";
import { main, startWork } from "./backlog-session";
import { homeEnv } from "./node-bin";
import { projectFolders, received, writeStandIn } from "./stand-in";

const device = "srv_0123456789abcdef01234567";
const deviceToken = `cli_0123456789abcdef01234567.${"s3cr-t_Z".repeat(5)}`;
const pairingCode = "ABCD-EFGH";

test.afterEach(closeLeftovers);

async function connections(page: Page) {
  await page.keyboard.press("ControlOrMeta+,");
  await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
}

async function instance(home: string, issuer: string, ca: string, enabled: boolean, remoteSocket?: string) {
  fs.mkdirSync(home);
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  for (const folder of [path.join(askRoot, "q-1a2b3c"), ...Object.values(projectFolders(home)), path.join(codexHome, "nodes", "primary")]) {
    fs.mkdirSync(folder, { recursive: true });
  }
  fs.writeFileSync(path.join(codexHome, "config.toml"), enabled ? "[features]\nremote_sessions = true\n" : "");
  fs.copyFileSync(ca, path.join(codexHome, "nodes", "primary", "ca.pem"));
  const body = Buffer.from(JSON.stringify({ iss: issuer, sub: "fixture-account", "https://ragon.dev/auth": { org: "primary" } }));
  fs.writeFileSync(path.join(codexHome, "auth.json"), JSON.stringify({
    version: 2, active: "primary", entries: { primary: { tokens: { access_token: `fixture.${body.toString("base64url")}.fixture` } } },
  }));
  const ragon = writeStandIn(home, askRoot);
  if (remoteSocket) {
    // On Windows the stand-in is a program with its script beside it (node-bin.ts, tracker #2702).
    const script = ragon.replace(/\.exe$/i, ".js");
    const source = fs.readFileSync(script, "utf8");
    const start = 'require("readline").createInterface({ input: process.stdin }).on("line", (line) => {';
    expect(source).toContain(start);
    const fixture = source.replace(start, "function receive(line, say) {")
      .replace('case "turn/steer": return answer({ turnId: p.expectedTurnId });', `case "turn/steer": {
        answer({ turnId: p.expectedTurnId });
        const params = { threadId: p.threadId, turnId: p.expectedTurnId };
        say({ method: "item/completed", params: { ...params, item: { type: "commandExecution", id: "remote-cli", aggregatedOutput: "Host terminal output" } } });
        say({ method: "turn/diff/updated", params: { ...params, diff: "+host fixture change" } });
        return;
      }`)
      .replace('}, planned ? 4000 : 300);', '}, planned ? 20000 : 300);')
      .replace(/\}\);\s*$/, `}
        require("readline").createInterface({ input: process.stdin }).on("line", (line) => receive(line, say));
        // The app also runs this script for one-shot commands: only its app-server listens for the relay.
        if (process.argv.includes("app-server")) require("node:net").createServer((socket) => {
          require("readline").createInterface({ input: socket }).on("line", (line) => receive(line, (value) => socket.write(JSON.stringify(value) + "\\n")));
        }).listen(${JSON.stringify(remoteSocket)}).on("error", (error) => process.stderr.write("relay socket: " + error.code + "\\n"));
      `);
    fs.writeFileSync(script, fixture);
  }
  const app = await launch({
    args: [main, `--user-data-dir=${path.join(home, "chromium")}`],
    env: { ...process.env, ...homeEnv(home), RAGON_STAND_IN_REMOTE_SESSIONS: path.join(home, "relay"), CODEX_HOME: codexHome, RAGON_BIN: ragon, RAGON_ADMIN: ragon, RAGON_HIDDEN: "1" },
  });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await page.locator(".thread", { hasText: "GB10" }).waitFor();
  return { app, page };
}

test("switch on pairs two desktop windows, steers only on the host and returns locally", async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "paired-desktop-"));
  const hostHome = path.join(temp, "host");
  const clientHome = path.join(temp, "client");
  const hostSocket = process.platform === "win32" ? `\\\\.\\pipe\\${path.basename(temp)}` : path.join(temp, "agent.sock");
  const ca = path.join(temp, "ca.pem");
  const key = path.join(temp, "key.pem");
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost",
    "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", ca,
  ], { stdio: "ignore" });
  const relay = new WebSocketServer({ noServer: true });
  let paired = false;
  const gate = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(ca) }, async (req, res) => {
    if (req.url === "/ragon/v1/control/pair/claim" && req.method === "POST") {
      const parts: Buffer[] = [];
      for await (const part of req) parts.push(part);
      const request = JSON.parse(Buffer.concat(parts).toString());
      const shown = received(hostHome).some((message) => message.method === "remoteControl/pairing/start");
      if (!shown || request.manual_pairing_code !== pairingCode.replace("-", "")) return res.writeHead(403).end("{}");
      paired = true;
      fs.writeFileSync(path.join(hostHome, "relay.paired"), "");
      return res.end(JSON.stringify({ server_id: device, client_id: deviceToken.split(".")[0], client_token: deviceToken }));
    }
    if (req.url === "/ragon/v1/control/hosts") {
      return res.end(JSON.stringify({ hosts: [{ server_id: device, name: "Host fixture", connected: true }] }));
    }
    return res.writeHead(404).end("{}");
  });
  gate.on("upgrade", (req, socket, head) => {
    if (!paired || req.headers["ragon-watch"] !== undefined || req.headers["ragon-paired-client"] !== deviceToken) {
      socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
      return;
    }
    relay.handleUpgrade(req, socket, head, (ws) => {
      const agent = net.connect(hostSocket);
      readline.createInterface({ input: agent }).on("line", (line) => ws.send(line));
      ws.on("message", (data) => agent.write(data.toString() + "\n"));
      ws.on("close", () => agent.destroy());
      agent.on("error", () => ws.terminate());
    });
  });
  await new Promise<void>((resolve) => gate.listen(0, "localhost", resolve));
  const issuer = `https://localhost:${(gate.address() as net.AddressInfo).port}`;
  try {
    const host = await instance(hostHome, issuer, ca, true, hostSocket);
    const controller = await instance(clientHome, issuer, ca, true);
    await startWork(host.app, host.page, hostHome, "Chat created on host");
    await expect.poll(() => received(hostHome).filter((value) => value.method === "turn/start").length).toBe(1);
    await connections(host.page);
    const access = host.page.getByRole("checkbox", { name: "Allow remote control" });
    await access.click();
    await expect(access).toBeChecked();
    await host.page.getByRole("button", { name: "Get pairing code" }).click();
    await expect(host.page.getByText(pairingCode, { exact: true })).toBeVisible();

    await connections(controller.page);
    await controller.page.getByLabel("Pairing code from another computer").fill(pairingCode);
    await controller.page.getByRole("button", { name: "Pair device" }).click();
    await controller.page.getByRole("button", { name: "Show paired devices" }).click();
    await controller.page.getByRole("button", { name: "Host fixture" }).click();
    const chats = controller.page.getByLabel("Remote chat");
    const id = received(hostHome).find((value) => value.method === "turn/start")?.params?.threadId;
    expect(typeof id).toBe("string");
    await chats.selectOption(String(id));
    const message = controller.page.getByLabel("Message to Host fixture");
    await message.fill("work with a plan");
    await controller.page.getByRole("group", { name: "Control other devices" }).getByRole("button", { name: "Send", exact: true }).click();
    await expect(message).toHaveValue("");
    await message.fill("Steer the remote turn");
    await controller.page.getByRole("button", { name: "Steer turn", exact: true }).click();
    await controller.page.locator("summary", { hasText: "Terminal output" }).last().click();
    await expect(controller.page.getByText("Host terminal output")).toBeVisible();
    await controller.page.locator("summary", { hasText: "Turn diff" }).last().click();
    await expect(controller.page.getByText("+host fixture change")).toBeVisible();
    await controller.page.getByRole("button", { name: "Return to local chats" }).click();
    await startWork(controller.app, controller.page, clientHome, "Back on local");
    await expect.poll(() => received(clientHome).filter((value) => value.method === "turn/start").length).toBe(1);
    expect(received(hostHome).filter((value) => value.method === "turn/start").length).toBe(2);
    expect(received(hostHome).filter((value) => value.method === "turn/steer").length).toBe(1);
    expect(received(clientHome).filter((value) => value.method === "turn/steer").length).toBe(0);
    await closeApp(controller.app);
    await closeApp(host.app);
  } finally {
    await closeLeftovers();
    for (const socket of relay.clients) socket.terminate();
    relay.close();
    gate.closeAllConnections();
    const closed = once(gate, "close");
    gate.close();
    await closed;
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test("switch off hides remote control and runs an ordinary local turn", async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "desktop-local-"));
  const home = path.join(temp, "local");
  const cert = path.join(temp, "unused.pem");
  fs.writeFileSync(cert, "");
  try {
    const local = await instance(home, "https://localhost", cert, false);
    await connections(local.page);
    await expect(local.page.getByRole("group", { name: "Control other devices" })).toHaveCount(0);
    await expect(local.page.getByRole("group", { name: "Control this computer" })).toHaveCount(0);
    const enabled = await local.page.evaluate(async () =>
      await (window as unknown as { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } })
        .electronBridge.sendMessageFromView({ type: "remote-sessions", action: "controller-status" })
    );
    expect(enabled).toBe(false);
    await local.page.keyboard.press("Escape");
    await startWork(local.app, local.page, home, "Local with the switch off");
    await expect.poll(() => received(home).filter((value) => value.method === "turn/start").length).toBe(1);
    await closeApp(local.app);
  } finally {
    await closeLeftovers();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});
