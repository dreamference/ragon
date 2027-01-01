import { execFileSync, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { WebSocketServer } from "ws";
import * as adminForward from "./admin-forward";
import { recordFlushes } from "./flush-record.testkit";
import { RemoteSessions } from "./remote-sessions";
import { testToken, writeSignIn } from "./test-sign-in";

const id = "srv_0123456789abcdef01234567";
// What the primary returns to the claiming device: its public ID, a dot, and the private secret.
const deviceToken = `cli_0123456789abcdef01234567.${"s3cr-t_Z".repeat(5)}`;
const chat = "one-chat";
const code = "WLRE-93HS"; // the relay's codes carry digits 2-9
const temporary: string[] = [];

function home() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "remote-sessions-"));
  temporary.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of temporary.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

const hasOpenssl = spawnSync("openssl", ["version"], { stdio: "ignore" }).status === 0;
const itWithOpenssl = hasOpenssl ? it : it.skip;

it("keeps local chats available and refuses every remote operation with the switch off", async () => {
  const dir = home();
  const local = vi.fn(async () => ({ result: { status: "local" } }));
  const airgap = vi.fn(async () => {});
  const desktop = new RemoteSessions(() => dir, airgap, vi.fn(), true);
  expect(await desktop.handle(1, { action: "controller-status" })).toBe(false);
  await expect(desktop.handle(1, { action: "open", device: id })).rejects.toThrow("switched off");
  await expect(desktop.handle(1, { action: "claim", code })).rejects.toThrow("switched off");
  expect(airgap).not.toHaveBeenCalled();
  expect(local).not.toHaveBeenCalled();
  expect(await local()).toEqual({ result: { status: "local" } });
});

it("#6350 preserves a paired devices file that cannot be parsed", async () => {
  const dir = home();
  const file = path.join(dir, "desktop-paired-devices.json");
  const damaged = "{not JSON";
  fs.writeFileSync(file, damaged);
  fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
  writeSignIn(dir, {
    primary: "primary",
    authority: "-----BEGIN CERTIFICATE-----\nZml4dHVyZQ==\n-----END CERTIFICATE-----",
    accessToken: testToken({ iss: "https://example.test", sub: "account", "https://ragon.dev/auth": { org: "primary" } }),
  });
  const reply = vi.spyOn(adminForward, "pinnedHttps").mockResolvedValue({
    status: 200, body: JSON.stringify({ server_id: id, client_token: deviceToken }),
  });
  try {
    const desktop = new RemoteSessions(() => dir, async () => {}, vi.fn(), true);
    await expect(desktop.handle(1, { action: "claim", code })).rejects.toThrow("The paired devices file could not be read");
    expect(fs.readFileSync(file, "utf8")).toBe(damaged);
    expect(reply).not.toHaveBeenCalled();
  } finally {
    reply.mockRestore();
  }
});

// A primary first met at its door shows its machine's own authority, kept beside the pin (tracker #2469).
itWithOpenssl.each(["machine", "cluster"])("sends every code the relay can issue, however typed, and keeps only a desktop's device secret, with the %s's authority pinned", async (held) => {
  const dir = home();
  const stranger = path.join(dir, "stranger.pem");
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost",
    "-addext", "subjectAltName=DNS:localhost", "-keyout", path.join(dir, "stranger.key"), "-out", stranger,
  ], { stdio: "ignore" });
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost",
    "-addext", "subjectAltName=DNS:localhost", "-keyout", path.join(dir, "key.pem"), "-out", path.join(dir, "ca.pem"),
  ], { stdio: "ignore" });
  const claimed: string[] = [];
  const primary = https.createServer({ key: fs.readFileSync(path.join(dir, "key.pem")), cert: fs.readFileSync(path.join(dir, "ca.pem")) }, async (req, res) => {
    const parts: Buffer[] = [];
    for await (const part of req) parts.push(part);
    claimed.push(JSON.parse(Buffer.concat(parts).toString()).manual_pairing_code);
    // A host that is not a desktop: a public ID and no secret.
    res.end(JSON.stringify({ server_id: id, client_id: deviceToken.split(".")[0] }));
  });
  await new Promise<void>((resolve) => primary.listen(0, "localhost", resolve));
  const issuer = `https://localhost:${(primary.address() as AddressInfo).port}`;
  const own = fs.readFileSync(path.join(dir, "ca.pem"), "utf8");
  writeSignIn(dir, {
    primary: "primary", accessToken: testToken({ iss: issuer, sub: "account", "https://ragon.dev/auth": { org: "primary" } }),
    ...(held === "machine" ? { authority: own } : { authority: fs.readFileSync(stranger, "utf8"), machine: own }),
  });
  const shown = path.join(dir, "nodes", "primary", held === "machine" ? "ca.pem" : "machine-ca.pem");
  fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
  const desktop = new RemoteSessions(() => dir, async () => {}, vi.fn(), true);
  try {
    for (const typed of ["WLRE-93HS", " wlre 93hs ", "22223333", "ABCD-EFGH"]) {
      await expect(desktop.handle(1, { action: "claim", code: typed })).rejects.toThrow("desktop app");
    }
    expect(claimed).toEqual(["WLRE93HS", "wlre93hs", "22223333", "ABCDEFGH"]);
    for (const typed of ["WLRE-93H", "WLRE-93H0", "WLRE-93HI", "WLRE_93HS"]) {
      await expect(desktop.handle(1, { action: "claim", code: typed })).rejects.toThrow("Enter the code");
    }
    expect(claimed).toHaveLength(4);
    expect(fs.existsSync(path.join(dir, "desktop-paired-devices.json"))).toBe(false);
    // Another authority there: the primary is not proven, and no code is sent.
    fs.copyFileSync(stranger, shown);
    await expect(desktop.handle(1, { action: "claim", code })).rejects.toThrow();
    expect(claimed).toHaveLength(4);
  } finally {
    primary.closeAllConnections();
    primary.close();
  }
}, 15_000);

itWithOpenssl("has a paired computer's secret on the disk before the file takes its name (#6353)", async () => {
  const top = home();
  const dir = path.join(top, "new", "home");
  fs.mkdirSync(dir, { recursive: true });
  const key = path.join(dir, "key.pem");
  const cert = path.join(dir, "ca.pem");
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert,
  ], { stdio: "ignore" });
  const primary = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, (_req, res) => {
    res.end(JSON.stringify({ server_id: id, client_id: deviceToken.split(".")[0], client_token: deviceToken }));
  });
  await new Promise<void>((resolve) => primary.listen(0, "localhost", resolve));
  const issuer = `https://localhost:${(primary.address() as AddressInfo).port}`;
  writeSignIn(dir, {
    primary: "primary", accessToken: testToken({ iss: issuer, sub: "account", "https://ragon.dev/auth": { org: "primary" } }),
    authority: fs.readFileSync(cert, "utf8"),
  });
  fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
  const desktop = new RemoteSessions(() => dir, async () => {}, vi.fn(), true);
  const watch = recordFlushes();
  try {
    await desktop.handle(1, { action: "claim", code });
    watch.expectDurable(path.join(dir, "desktop-paired-devices.json"));
    watch.expectWayDurable(path.join(dir, "desktop-paired-devices.json"), top);
  } finally {
    vi.restoreAllMocks();
    primary.closeAllConnections();
    primary.close();
  }
}, 15_000);

itWithOpenssl("pairs and resumes on the chosen computer, streams output and diff, and returns to a local chat", async () => {
  const dir = home();
  const key = path.join(dir, "key.pem");
  const cert = path.join(dir, "ca.pem");
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert,
  ], { stdio: "ignore" });
  let paired = false;
  const remoteCalls: Array<{ method: string; params: Record<string, unknown> }> = [];
  const controllerEvents: unknown[] = [];
  const allowed = async () => {};
  const local = vi.fn(async () => ({ result: { thread: { id: chat, name: "Local chat" } } }));
  const controller = new RemoteSessions(() => controllerHome, allowed, (_window, event) => controllerEvents.push(event), true);

  const socketServer = new WebSocketServer({ noServer: true });
  const primary = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) });
  await new Promise<void>((resolve) => primary.listen(0, "localhost", resolve));
  const issuer = `https://localhost:${(primary.address() as AddressInfo).port}`;
  function install() {
    const folder = home();
    fs.writeFileSync(path.join(folder, "config.toml"), "[features]\nremote_sessions = true\n");
    signIn(folder);
    return folder;
  }
  function signIn(folder: string, primaryId = "primary", subject = "account") {
    const accessToken = testToken({ iss: issuer, sub: subject, "https://ragon.dev/auth": { org: primaryId } });
    writeSignIn(folder, { primary: primaryId, authority: fs.readFileSync(cert, "utf8"), accessToken, subject });
  }
  const controllerHome = install();
  primary.on("request", async (req, res) => {
    if (req.method === "POST" && req.url === "/ragon/v1/control/pair/claim") {
      const parts: Buffer[] = [];
      for await (const part of req) parts.push(part);
      const data = JSON.parse(Buffer.concat(parts).toString());
      if (paired || data.manual_pairing_code !== code.replace("-", "")) {
        res.writeHead(403).end("{}");
        return;
      }
      paired = true;
      res.end(JSON.stringify({ server_id: id, client_id: deviceToken.split(".")[0], client_token: deviceToken }));
    } else if (req.url === "/ragon/v1/control/hosts") {
      res.end(JSON.stringify({ hosts: [{ server_id: id, name: "Remote device", connected: true }] }));
    } else {
      res.writeHead(404).end("{}");
    }
  });
  const disconnected = new Promise<void>((resolve) => {
    primary.on("upgrade", (req, socket, head) => {
      if (!paired || req.headers["ragon-watch"] !== undefined || req.headers["ragon-paired-client"] !== deviceToken) {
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
    expect(await controller.handle(2, { action: "devices" })).toEqual([]);
    await controller.handle(2, { action: "claim", code });
    expect(await controller.handle(2, { action: "devices" })).toEqual([{ id, name: "Remote device" }]);
    expect(await controller.handle(2, { action: "open", device: id })).toMatchObject({
      device: { id, name: "Remote device" }, threads: [{ id: chat, name: "Remote chat" }],
    });
    expect(await controller.handle(2, { action: "resume", thread: chat })).toMatchObject({ id: chat, name: "Remote chat" });
    await controller.handle(2, { action: "send", thread: chat, turn: "remote-turn", text: "Continue remotely" });
    await vi.waitFor(() => expect(controllerEvents).toEqual([
      { notification: { method: "item/commandExecution/outputDelta", params: { threadId: chat, turnId: "remote-turn", delta: "remote output" } } },
      { notification: { method: "turn/diff/updated", params: { threadId: chat, turnId: "remote-turn", diff: "remote diff" } } },
    ]));
    expect(remoteCalls.map(({ method }) => method)).toEqual(["initialize", "initialized", "thread/list", "thread/resume", "turn/steer"]);
    expect(remoteCalls.at(-1)?.params).toMatchObject({ threadId: chat, expectedTurnId: "remote-turn" });
    expect(local).not.toHaveBeenCalled();
    await controller.handle(2, { action: "close" });
    await disconnected;
    expect(await local()).toEqual({ result: { thread: { id: chat, name: "Local chat" } } });
    expect(remoteCalls.at(-1)?.method).toBe("turn/steer");

    // The switch goes off under a second connection that only listens: it ends, and its window is told.
    await controller.handle(2, { action: "open", device: id });
    await controller.handle(2, { action: "resume", thread: chat });
    await vi.waitFor(() => expect(socketServer.clients.size).toBe(1));
    controllerEvents.length = 0;
    fs.writeFileSync(path.join(controllerHome, "config.toml"), "[features]\nremote_sessions = false\n");
    controller.switchedOff();
    await vi.waitFor(() => expect(controllerEvents).toEqual([{ closed: true }]));
    await vi.waitFor(() => expect(socketServer.clients.size).toBe(0));
    expect(await controller.handle(2, { action: "controller-status" })).toBe(false);
    await expect(controller.handle(2, { action: "open", device: id })).rejects.toThrow("switched off");

    // The status question alone ends one too, before the next look at the file.
    fs.writeFileSync(path.join(controllerHome, "config.toml"), "[features]\nremote_sessions = true\n");
    await controller.handle(2, { action: "open", device: id });
    fs.writeFileSync(path.join(controllerHome, "config.toml"), "[features]\nremote_sessions = false\n");
    expect(await controller.handle(1, { action: "controller-status" })).toBe(false);
    await vi.waitFor(() => expect(controllerEvents).toEqual([{ closed: true }, { closed: true }]));

    // A connection that only listens ends with the sign-in it was opened with, its window is told why, and
    // the devices paired with that sign-in are not reached with the next one.
    fs.writeFileSync(path.join(controllerHome, "config.toml"), "[features]\nremote_sessions = true\n");
    for (const replace of [() => signIn(controllerHome, "second"), () => signIn(controllerHome, "primary", "other"), () => fs.rmSync(path.join(controllerHome, "primary.json"))]) {
      signIn(controllerHome);
      await controller.handle(2, { action: "open", device: id });
      controllerEvents.length = 0;
      replace();
      await vi.waitFor(() => expect(controllerEvents).toEqual([{ closed: true, replaced: true }]), 6_000);
      await vi.waitFor(() => expect(socketServer.clients.size).toBe(0));
      await expect(controller.handle(2, { action: "open", device: id })).rejects.toThrow();
      expect(socketServer.clients.size).toBe(0);
    }
  } finally {
    controller.closeAll();
    for (const socket of socketServer.clients) socket.terminate();
    socketServer.close();
    primary.closeAllConnections();
    const closed = once(primary, "close");
    primary.close();
    await closed;
  }
}, 40_000);
