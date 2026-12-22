import { execFileSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { WebSocketServer } from "ws";
import { RemoteSessions } from "./remote-sessions";

const id = "srv_0123456789abcdef01234567";
const client = "cli_0123456789abcdef01234567";
const chat = "one-chat";
const code = "ABCD-EFGH";
const temporary: string[] = [];

function home() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "remote-sessions-"));
  temporary.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of temporary.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

it("keeps local chats available and refuses every remote operation with the switch off", async () => {
  const dir = home();
  const local = vi.fn(async () => ({ result: { status: "local" } }));
  const airgap = vi.fn(async () => {});
  const desktop = new RemoteSessions(() => dir, airgap, local, vi.fn(), true);
  expect(await desktop.handle(1, { type: "remote-session/status" })).toBe(false);
  await expect(desktop.handle(1, { type: "remote-session/open", device: id })).rejects.toThrow("switched off");
  await expect(desktop.handle(1, { type: "remote-session/host", action: "enable" })).rejects.toThrow("switched off");
  expect(airgap).not.toHaveBeenCalled();
  expect(local).not.toHaveBeenCalled();
  expect(await local()).toEqual({ result: { status: "local" } });
});

it("pairs and resumes on the chosen computer, streams output and diff, and returns to a local chat", async () => {
  const dir = home();
  const key = path.join(dir, "key.pem");
  const cert = path.join(dir, "ca.pem");
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert,
  ], { stdio: "ignore" });
  let paired = false;
  let codeIssued = false;
  const localCalls: string[] = [];
  const remoteCalls: Array<{ method: string; params: Record<string, unknown> }> = [];
  const controllerEvents: unknown[] = [];
  const allowed = async () => {};
  const host = new RemoteSessions(() => hostHome, allowed, async (method, params) => {
    localCalls.push(method);
    if (method === "remoteControl/enable") {
      expect(params).toEqual({ ephemeral: true });
      return { result: { status: "connected" } };
    }
    if (method === "remoteControl/pairing/start") {
      codeIssued = true;
      return { result: { manualPairingCode: code } };
    }
    return { result: { thread: { id: chat, name: "Remote chat" } } };
  }, vi.fn(), true);
  const local = vi.fn(async () => ({ result: { thread: { id: chat, name: "Local chat" } } }));
  const controller = new RemoteSessions(() => controllerHome, allowed, local, (_window, event) => controllerEvents.push(event), true);

  const socketServer = new WebSocketServer({ noServer: true });
  const primary = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) });
  await new Promise<void>((resolve) => primary.listen(0, "localhost", resolve));
  const issuer = `https://localhost:${(primary.address() as AddressInfo).port}`;
  function install() {
    const folder = home();
    fs.mkdirSync(path.join(folder, "nodes", "primary"), { recursive: true });
    fs.copyFileSync(cert, path.join(folder, "nodes", "primary", "ca.pem"));
    fs.writeFileSync(path.join(folder, "config.toml"), "[features]\nremote_sessions = true\n");
    const claims = Buffer.from(JSON.stringify({ iss: issuer, sub: "account", "https://ragon.dev/auth": { org: "primary" } }));
    const token = `fixture.${claims.toString("base64url")}.fixture`;
    fs.writeFileSync(path.join(folder, "auth.json"), JSON.stringify({
      version: 2, active: "primary", entries: { primary: { tokens: { access_token: token } } },
    }));
    return folder;
  }
  const hostHome = install();
  const controllerHome = install();
  primary.on("request", async (req, res) => {
    if (req.method === "POST" && req.url === "/ragon/v1/control/pair/claim") {
      const parts: Buffer[] = [];
      for await (const part of req) parts.push(part);
      const data = JSON.parse(Buffer.concat(parts).toString());
      if (!codeIssued || paired || data.manual_pairing_code !== code) {
        res.writeHead(403).end("{}");
        return;
      }
      paired = true;
      res.end(JSON.stringify({ server_id: id, client_id: client }));
    } else if (req.url === "/ragon/v1/control/hosts") {
      res.end(JSON.stringify({ hosts: [{ server_id: id, name: "Remote device", connected: true }] }));
    } else {
      res.writeHead(404).end("{}");
    }
  });
  const disconnected = new Promise<void>((resolve) => {
    primary.on("upgrade", (req, socket, head) => {
      if (!paired || req.headers["ragon-watch"] !== id || req.headers["ragon-paired-client"] !== client) {
        socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
        return;
      }
      socketServer.handleUpgrade(req, socket, head, (ws) => {
        ws.on("close", () => resolve());
        ws.on("message", (chunk) => {
          const message = JSON.parse(chunk.toString());
          remoteCalls.push(message);
          if (message.id === undefined) return;
          const thread = { id: chat, name: "Remote chat", turns: [{ id: "remote-turn", status: "inProgress" }] };
          const result = message.method === "thread/list" ? { data: [thread] }
            : message.method === "thread/resume" ? { thread }
            : {};
          ws.send(JSON.stringify({ id: message.id, result }));
          if (message.method === "turn/steer") {
            const turn = { threadId: chat, turnId: "remote-turn" };
            ws.send(JSON.stringify({ method: "item/commandExecution/outputDelta", params: { ...turn, delta: "remote output" } }));
            ws.send(JSON.stringify({ method: "turn/diff/updated", params: { ...turn, diff: "remote diff" } }));
          }
        });
      });
    });
  });
  try {
    expect(await host.handle(1, { type: "remote-session/status" })).toBe(true);
    expect(await controller.handle(2, { type: "remote-session/devices" })).toEqual([]);
    expect(await host.handle(1, { type: "remote-session/host", action: "enable" })).toBe("connected");
    expect(await host.handle(1, { type: "remote-session/host", action: "code" })).toBe(code);
    await controller.handle(2, { type: "remote-session/pair", code });
    expect(await controller.handle(2, { type: "remote-session/devices" })).toEqual([{ id, name: "Remote device" }]);
    expect(await controller.handle(2, { type: "remote-session/open", device: id })).toMatchObject({
      device: { id, name: "Remote device" }, threads: [{ id: chat, name: "Remote chat" }],
    });
    expect(await controller.handle(2, { type: "remote-session/resume", thread: chat })).toMatchObject({ id: chat, name: "Remote chat" });
    await controller.handle(2, { type: "remote-session/send", thread: chat, turn: "remote-turn", text: "Continue remotely" });
    await vi.waitFor(() => expect(controllerEvents).toEqual([
      { notification: { method: "item/commandExecution/outputDelta", params: { threadId: chat, turnId: "remote-turn", delta: "remote output" } } },
      { notification: { method: "turn/diff/updated", params: { threadId: chat, turnId: "remote-turn", diff: "remote diff" } } },
    ]));
    expect(remoteCalls.map(({ method }) => method)).toEqual(["initialize", "initialized", "thread/list", "thread/resume", "turn/steer"]);
    expect(remoteCalls.at(-1)?.params).toMatchObject({ threadId: chat, expectedTurnId: "remote-turn" });
    expect(local).not.toHaveBeenCalled();
    await controller.handle(2, { type: "remote-session/close" });
    await disconnected;
    expect(await local()).toEqual({ result: { thread: { id: chat, name: "Local chat" } } });
    expect(localCalls).toEqual(["remoteControl/enable", "remoteControl/pairing/start"]);
    expect(remoteCalls.at(-1)?.method).toBe("turn/steer");
  } finally {
    controller.closeAll();
    for (const socket of socketServer.clients) socket.terminate();
    socketServer.close();
    primary.closeAllConnections();
    const closed = once(primary, "close");
    primary.close();
    await closed;
  }
}, 15_000);
