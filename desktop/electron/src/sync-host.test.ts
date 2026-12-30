// The sync host (sync-host.ts, specs/DREAMFERENCE_RAGON_SYNC.md §18.2) against the real
// `AppServer` with a scripted `ragon` playing the app-server, and a stand-in hub on loopback. It
// checks what reaches the hub (nothing without a pairing or in the audit's session; only followed
// notifications and thread-scoped requests of threads that leave the device), that commands go
// through the policy as a window's would, that the host's own answers never reach a window, and
// the back-off. Everything lives in a scratch folder; nothing connects anywhere but 127.0.0.1.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { powerSaveBlocker } from "electron";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import remote from "../../../ragon-rs/web/vectors/remote-approval.json";
import type { ForView } from "./api";
import { remoteSessionsEnabled } from "./bridge";
import { linuxOnExternalPower, RemoteAwake } from "./remote-awake";
import { AppServer } from "./server";
import { EVENT_CAP, HOST_ID_PREFIX, SyncHost, hubBase, privateIp, readConfig, within, type HostOptions } from "./sync-host";
import { nodeScript } from "./test-ragon";

vi.mock("electron", () => ({
  powerSaveBlocker: { start: vi.fn(() => 42), stop: vi.fn() },
}));

type Json = Record<string, any>;

const scratches: string[] = [];
const cleanups: (() => void | Promise<void>)[] = [];
const savedEnv = { ...process.env };
const scratch = (tag: string) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), `ragon-app-sync-${tag}-`)));
  scratches.push(dir);
  return dir;
};
afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
  vi.clearAllMocks();
  for (const dir of scratches.splice(0)) fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  for (const key of Object.keys(process.env)) if (!(key in savedEnv)) delete process.env[key];
  Object.assign(process.env, savedEnv);
});

const until = async (check: () => boolean, ms = 30_000) => {
  const deadline = Date.now() + ms;
  while (!check()) {
    if (Date.now() > deadline) throw new Error("timed out");
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
};
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface Posted {
  url: string;
  headers: http.IncomingHttpHeaders;
  body: Json;
  at: number;
}

/** A stand-in hub: records every post, hands out the commands pushed to it, holds an idle post as the hub does. */
class Hub {
  readonly posts: Posted[] = [];
  private commands: unknown[] = [];
  private held: http.ServerResponse[] = [];
  failures = 0;
  /** Posts that carry events go unanswered (a hub gone quiet). */
  stall = false;
  base = "";
  private readonly server = http.createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => (body += chunk));
    request.on("end", () => {
      const url = new URL(request.url ?? "/", "http://127.0.0.1");
      this.posts.push({ url: request.url ?? "", headers: request.headers, body: body ? JSON.parse(body) : {}, at: Date.now() });
      if (this.failures > 0) {
        this.failures--;
        response.writeHead(500);
        response.end();
        return;
      }
      const wait = Number(url.searchParams.get("wait") ?? "0");
      if (this.stall && (this.posts[this.posts.length - 1].body.events ?? []).length > 0) return void this.held.push(response);
      if (this.commands.length > 0 || wait === 0) return this.answer(response);
      this.held.push(response);
      setTimeout(() => {
        const at = this.held.indexOf(response);
        if (at >= 0) {
          this.held.splice(at, 1);
          this.answer(response);
        }
      }, wait * 1000);
    });
  });

  async listen(): Promise<void> {
    await new Promise<void>((resolve) => this.server.listen(0, "127.0.0.1", resolve));
    const address = this.server.address();
    if (address === null || typeof address === "string") throw new Error("no port");
    this.base = `http://127.0.0.1:${address.port}`;
  }

  push(command: Json): void {
    this.commands.push(command);
    // A held poll whose socket is gone (a closed client) would swallow the command: skip it.
    let held = this.held.shift();
    while (held && (held.destroyed || held.writableEnded)) held = this.held.shift();
    if (held) this.answer(held);
  }

  private answer(response: http.ServerResponse): void {
    const commands = this.commands.splice(0);
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify({ commands }));
  }

  get events(): Json[] {
    return this.posts.flatMap((post) => post.body.events ?? []);
  }

  ack(id: number): Json | undefined {
    return this.posts.flatMap((post) => post.body.acks ?? []).find((ack: Json) => ack.id === id);
  }

  dropIdlePoll(): boolean {
    const poll = this.held.shift();
    if (!poll || poll.destroyed || poll.writableEnded) return false;
    poll.destroy();
    return true;
  }

  async close(): Promise<void> {
    for (const response of this.held.splice(0)) response.end();
    this.server.closeAllConnections();
    await new Promise((resolve) => this.server.close(resolve));
  }
}

const THREADS = [
  { id: "t-1", cwd: "/home/user/proj" },
  { id: "t-2", cwd: "/home/user/proj" },
  { id: "t-3", cwd: "/home/user/secret/repo" },
  { id: "t-4", cwd: "/home/user/other" },
];
/** Threads the server knows but does not list (older ones, and a throwaway): only `thread/read` tells where they work. */
const UNLISTED = [
  { id: "t-5", cwd: "/home/user/secret/old" },
  { id: "t-6", cwd: "/home/user/proj" },
  { id: "t-eph", cwd: "/home/user/proj", ephemeral: true },
];

/**
 * A stand-in `ragon` app-server: answers the requests the host makes (a turn started is announced
 * with `turn/started`, an interrupt with `turn/completed`), records every line it reads, and writes
 * whatever the test appends to `emit.jsonl`, as the server's own messages.
 */
function scriptedRagon(dir: string, askFolder: string): string {
  const threads = [...THREADS, { id: "t-ask", cwd: path.join(askFolder, "q-0123456789abcdef") }];
  return nodeScript(dir, "ragon", `const fs = require("fs");
const args = process.argv.slice(2);
if (args[0] === "desk") process.exit(0);
if (args[0] === "airgapped") {
  process.stdout.write('{"level":"off","tier":"default","source":"stub","invalid":[]}\\n');
  process.exit(0);
}
if (args[0] === "prompt") {
  process.stdout.write("COMPOSED");
  process.exit(0);
}
const log = ${JSON.stringify(path.join(dir, "received.jsonl"))};
const emit = ${JSON.stringify(path.join(dir, "emit.jsonl"))};
const out = (message) => process.stdout.write(JSON.stringify(message) + "\\n");
let offset = 0;
setInterval(() => {
  let text;
  try { text = fs.readFileSync(emit, "utf8"); } catch { return; }
  const fresh = text.slice(offset);
  const end = fresh.lastIndexOf("\\n");
  if (end < 0) return;
  offset += end + 1;
  for (const line of fresh.slice(0, end).split("\\n")) if (line) process.stdout.write(line + "\\n");
}, 10);
let threads = 0;
let turns = 0;
let buffer = "";
// Loaded as a real app-server's are: the two it starts with, and every thread resumed or started
// since, so a refresh between two messages does not make the host resume a thread again.
const loaded = ["t-1", "t-3"];
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let newline;
  while ((newline = buffer.indexOf("\\n")) >= 0) {
    const line = buffer.slice(0, newline);
    buffer = buffer.slice(newline + 1);
    fs.appendFileSync(log, line + "\\n");
    handle(JSON.parse(line));
  }
});
function handle(message) {
  if (!("id" in message) || !message.method) return;
  const params = message.params || {};
  switch (message.method) {
    case "thread/list":
      return out({ id: message.id, result: { data: ${JSON.stringify(threads)}, nextCursor: null, backwardsCursor: null } });
    case "thread/loaded/list":
      return out({ id: message.id, result: { data: loaded, nextCursor: null } });
    case "model/list":
      return out({ id: message.id, result: { data: [{ id: "m-1", model: "m-1", hidden: false }, { id: "m-hidden", model: "m-hidden", hidden: true }], nextCursor: null } });
    case "thread/read": {
      const thread = ${JSON.stringify([...THREADS, ...UNLISTED])}.find((thread) => thread.id === params.threadId);
      if (!thread) return out({ id: message.id, error: { code: -32600, message: "no such thread" } });
      return out({ id: message.id, result: { thread } });
    }
    case "thread/resume":
      if (!loaded.includes(params.threadId)) loaded.push(params.threadId);
      return out({ id: message.id, result: { thread: { id: params.threadId, cwd: "/home/user/proj" } } });
    case "thread/start": {
      const id = "t-new-" + ++threads;
      loaded.push(id);
      return out({ id: message.id, result: { thread: { id, cwd: params.cwd } } });
    }
    case "turn/start": {
      const turn = "turn-" + ++turns;
      out({ id: message.id, result: { turn: { id: turn } } });
      return out({ method: "turn/started", params: { threadId: params.threadId, turn: { id: turn } } });
    }
    case "turn/interrupt":
      out({ id: message.id, result: {} });
      return out({ method: "turn/completed", params: { threadId: params.threadId, turn: { id: params.turnId, status: "interrupted" } } });
    default:
      return out({ id: message.id, result: {} });
  }
}
`);
}

/** The record of the one primary (`primary.json`): its id, the authority the person confirmed, and its machine's own. */
function record(home: string, id: string, authority: string | Buffer, machine?: string | Buffer): void {
  const hash = (pem: string | Buffer) => createHash("sha256").update(Buffer.from(String(pem).replace(/-----[A-Z ]+-----/g, ""), "base64")).digest("hex");
  fs.writeFileSync(path.join(home, "primary.json"), JSON.stringify({
    primary_id: id, primary_name: id, authority_sha256: hash(authority), machine_sha256: machine ? hash(machine) : null,
  }));
}

interface Rig {
  dir: string;
  home: string;
  hub: Hub;
  server: AppServer;
  host: SyncHost;
  delivered: ForView[];
  told: { text: string; thread: string | null }[];
  received: () => Json[];
  emit: (message: Json) => void;
}

/** A paired device (unless `paired` is false), its app-server past the handshake, a hub, and a host on both. */
async function rig(tag: string, options: { capabilities?: Record<string, unknown> | null; paired?: boolean; status?: boolean; exclude?: string[]; hostOptions?: HostOptions } = {}): Promise<Rig> {
  const dir = scratch(tag);
  const home = path.join(dir, "codex-home");
  fs.mkdirSync(path.join(home, "sync"), { recursive: true });
  const hub = new Hub();
  await hub.listen();
  cleanups.push(() => hub.close());
  if (options.paired !== false) {
    fs.writeFileSync(path.join(home, "sync", "device.toml"), `device = "dev-laptop"\nname = "laptop"\nsecret = "s3cret"\nport = 3100\nlocal = false\n`);
  }
  if (options.status !== false) {
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: hub.base, device: "dev-laptop", pending: 0 }));
  }
  if (options.exclude) {
    fs.mkdirSync(path.join(dir, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(dir, ".config", "dreamference", "config.toml"), `[sync]\nexclude = ${JSON.stringify(options.exclude)}\n`);
  }
  process.env.HOME = dir;
  process.env.USERPROFILE = dir;
  process.env.CODEX_HOME = home;
  process.env.RAGON_BIN = scriptedRagon(dir, path.join(home, "ask"));
  const delivered: ForView[] = [];
  const server = new AppServer(null, { deliver: (message) => delivered.push(message), busyChanged: () => {} });
  server.start();
  cleanups.push(() => server.stop());
  // A window's handshake: the host's own requests wait for it.
  await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" }, capabilities: options.capabilities === undefined ? { experimentalApi: true } : options.capabilities } });
  await server.send({ method: "initialized" });
  const told: { text: string; thread: string | null }[] = [];
  const host = new SyncHost(server, {
    env: { ...process.env }, told: (text, thread) => told.push({ text, thread }),
    waitSeconds: 1, batchMs: 20, refreshMs: 200, configMs: 50, backoffMs: 50, backoffMaxMs: 200, idleMs: 20, requestMs: 3000,
    ...options.hostOptions,
  });
  cleanups.push(() => host.stop());
  const received = () => {
    try {
      return fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
    } catch {
      return [];
    }
  };
  const emit = (message: Json) => fs.appendFileSync(path.join(dir, "emit.jsonl"), `${JSON.stringify(message)}\n`);
  return { dir, home, hub, server, host, delivered, told, received, emit };
}

/** The host's first post carries holding, models and projects once it has asked the server. */
const offered = (hub: Hub) => hub.posts.some((post) => (post.body.models ?? []).length > 0);
const methods = (rig: Rig) => rig.received().map((message) => message.method ?? "answer");

describe("paired HTTPS", () => {
  it("posts only after verifying the named hub against its paired machine CA", async () => {
    const lookedUp: string[] = [];
    const r = await rig("paired-https", { hostOptions: {
      lookup: async (name) => {
        lookedUp.push(name);
        return { address: "127.0.0.1", family: 4 };
      },
      configMs: 25,
    } });
    const openssl = (name: string) => {
      const config = path.join(r.dir, "certificate.cnf");
      const key = path.join(r.dir, `${name}.key`);
      const cert = path.join(r.dir, `${name}.pem`);
      fs.writeFileSync(config, "[req]\ndistinguished_name=dn\n[dn]\n[extensions]\nsubjectAltName=DNS:fixture.local\n");
      execFileSync("openssl", [
        "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-subj", "/CN=fixture.local", "-config", config, "-extensions", "extensions",
        "-keyout", key, "-out", cert,
      ], { stdio: "ignore" });
      return { key: fs.readFileSync(key), cert: fs.readFileSync(cert) };
    };
    const good = openssl("paired");
    const wrong = openssl("wrong");
    const posts: http.IncomingHttpHeaders[] = [];
    let rejected = 0;
    const hub = https.createServer(good, (req, res) => {
      posts.push(req.headers);
      req.resume();
      res.end('{"commands":[]}');
    });
    hub.on("tlsClientError", () => rejected++);
    await new Promise<void>((resolve) => hub.listen(0, "127.0.0.1", resolve));
    cleanups.push(() => { hub.closeAllConnections(); hub.close(); });

    const address = hub.address();
    if (address === null || typeof address === "string") throw new Error("no TLS port");
    const origin = `https://fixture.local:${address.port}`;
    fs.writeFileSync(path.join(r.home, "sync", "agent-status.json"), JSON.stringify({
      hub: origin, hub_node: "fixture", device: "dev-laptop",
    }));
    expect(readConfig()).toBeNull();
    const pin = path.join(r.home, "nodes", "fixture");
    fs.mkdirSync(pin, { recursive: true });
    fs.writeFileSync(path.join(pin, "ca.pem"), wrong.cert);
    expect(readConfig(), "a kept certificate without the record of a primary").toBeNull();
    record(r.home, "another", wrong.cert);
    expect(readConfig(), "the hub of another primary than the one in the record").toBeNull();
    record(r.home, "fixture", wrong.cert);
    r.host.start();
    await until(() => rejected > 0);
    expect(posts).toEqual([]);

    fs.writeFileSync(path.join(pin, "machine-ca.pem"), good.cert);
    record(r.home, "fixture", wrong.cert, good.cert);
    await until(() => posts.length > 0);
    expect(posts[0]).toMatchObject({
      authorization: "Bearer s3cret", origin, host: new URL(origin).host,
    });
    expect(lookedUp).toEqual(["fixture.local"]);
  });
});

describe("what the host reads", () => {
  it("needs a pairing and a hub the agent found, and never runs in the audit's session", () => {
    const dir = scratch("config");
    const home = path.join(dir, "codex-home");
    const env = { HOME: dir, USERPROFILE: dir, CODEX_HOME: home };
    expect(readConfig(env)).toBeNull();
    fs.mkdirSync(path.join(home, "sync"), { recursive: true });
    fs.writeFileSync(path.join(home, "sync", "device.toml"), `# a comment\ndevice = "dev-1"\nsecret = "abc"\nport = 3100\nlocal = true\n`);
    expect(readConfig(env)).toBeNull();
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: "" }));
    expect(readConfig(env)).toBeNull();
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: "http://127.0.0.1:3101" }));
    expect(readConfig(env)).toEqual({ device: "dev-1", secret: "abc", hub: "http://127.0.0.1:3101", exclude: [] });
    expect(readConfig({ ...env, RAGON_APP_AUDIT: "45" })).toBeNull();
    fs.mkdirSync(path.join(dir, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(dir, ".config", "dreamference", "config.toml"), `[sync]\nexclude = ["~/private", "/home/user/work", "relative"]\n`);
    expect(readConfig(env)?.exclude).toEqual([path.join(dir, "private"), "/home/user/work"]);
  });

  it("reads the profile folder's config on Windows when HOME names another one", () => {
    const dir = scratch("config");
    const home = path.join(dir, "codex-home");
    fs.mkdirSync(path.join(home, "sync"), { recursive: true });
    fs.writeFileSync(path.join(home, "sync", "device.toml"), `device = "dev-1"\nsecret = "abc"\n`);
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: "http://127.0.0.1:3101" }));
    const profile = path.join(dir, "profile");
    fs.mkdirSync(path.join(profile, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(profile, ".config", "dreamference", "config.toml"), `[sync]\nexclude = ["~/private"]\n`);
    const env = { HOME: path.join(dir, "shell-home"), USERPROFILE: profile, CODEX_HOME: home };
    expect(readConfig(env, "win32")?.exclude).toEqual([path.join(profile, "private")]);
  });

  it("keeps a folder excluded that the config in the old home folder excludes", () => {
    const dir = scratch("old-config");
    const home = path.join(dir, "codex-home");
    fs.mkdirSync(path.join(home, "sync"), { recursive: true });
    fs.writeFileSync(path.join(home, "sync", "device.toml"), `device = "dev-1"\nsecret = "abc"\n`);
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: "http://127.0.0.1:3101" }));
    const [profile, shell] = [path.join(dir, "profile"), path.join(dir, "shell-home")];
    fs.mkdirSync(path.join(shell, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(shell, ".config", "dreamference", "config.toml"), `[sync]\nexclude = ["~/private"]\n`);
    const env = { HOME: shell, USERPROFILE: profile, CODEX_HOME: home };
    expect(readConfig(env, "win32")?.exclude).toEqual([path.join(shell, "private")]);
    expect(readConfig({ ...env, USERPROFILE: undefined }, "win32")?.exclude).toEqual([path.join(shell, "private")]);
  });

  it("allows cleartext only on loopback and HTTPS only on the user's own network", () => {
    expect(hubBase("http://192.168.50.105:3100")).toBeNull();
    expect(hubBase("http://127.0.0.1:3101/")).toBe("http://127.0.0.1:3101");
    expect(hubBase("http://[fd12::1]:3100")).toBeNull();
    expect(hubBase("http://node.local:3100")).toBeNull();
    expect(hubBase("http://203.0.113.1:3100")).toBeNull();
    expect(hubBase("https://192.168.50.105:3100")).toBe("https://192.168.50.105:3100");
    expect(hubBase("https://node.local:3100")).toBe("https://node.local:3100");
    expect(hubBase("https://203.0.113.1:3100")).toBeNull();
    expect(hubBase("file:///etc/passwd")).toBeNull();
    expect(hubBase("")).toBeNull();
    for (const ip of ["127.0.0.1", "10.1.2.3", "172.16.0.9", "192.168.50.105", "169.254.1.1", "100.64.0.1", "::1", "fd12::1", "fe80::1", "::ffff:192.168.50.2"]) expect(privateIp(ip), ip).toBe(true);
    for (const ip of ["203.0.113.1", "172.32.0.1", "100.128.0.1", "2001:db8::1", "::ffff:203.0.113.1"]) expect(privateIp(ip), ip).toBe(false);
  });

  it("keeps a folder whose name starts with two dots inside the excluded folder it is in", () => {
    const secret = path.resolve("/home/user/secret");
    expect(within(path.join(secret, "..notes"), secret)).toBe(true);
    expect(within(path.join(secret, "a"), secret)).toBe(true);
    expect(within(secret, secret)).toBe(true);
    expect(within(path.resolve("/home/user/other"), secret)).toBe(false);
    expect(within(path.resolve("/home/user"), secret)).toBe(false);
  });
});

describe("the idle remote host power setting", () => {
  it.each([true, false])("honours remote_sessions=%s and reconnects between turns", async (enabled) => {
    const r = await rig("idle-awake");
    fs.writeFileSync(path.join(r.home, "config.toml"), `[features]\nremote_sessions = ${enabled}\n`);
    r.host.start();
    await until(() => offered(r.hub));

    let changed: ((external: boolean) => void) | undefined;
    const unwatch = vi.fn(() => { changed = undefined; });
    const watch = vi.fn((listener: (external: boolean) => void) => {
      changed = listener;
      listener(true);
      return unwatch;
    });
    const awake = new RemoteAwake(() => remoteSessionsEnabled(r.home), watch);
    cleanups.push(() => awake.setPreference(false));
    expect(awake.available).toBe(enabled);
    expect(powerSaveBlocker.start).not.toHaveBeenCalled();
    awake.setPreference(true);
    expect(watch).toHaveBeenCalledTimes(enabled ? 1 : 0);
    expect(powerSaveBlocker.start).toHaveBeenCalledTimes(enabled ? 1 : 0);

    changed?.(false);
    expect(powerSaveBlocker.stop).toHaveBeenCalledTimes(enabled ? 1 : 0);
    changed?.(true);
    changed?.(true);
    expect(powerSaveBlocker.start).toHaveBeenCalledTimes(enabled ? 2 : 0);

    const sent = r.hub.posts.length;
    await until(() => r.hub.dropIdlePoll());
    await until(() => r.hub.posts.length > sent);
    expect(r.hub.events.some((event) => event.message.method === "turn/started")).toBe(false);
    r.hub.push({ id: 1, kind: "send", thread: "t-2", text: "after idle reconnect", by: "the phone" });
    await until(() => r.hub.ack(1) !== undefined);
    expect(r.hub.ack(1)).toMatchObject({ ok: true, thread: "t-2" });

    awake.setPreference(false);
    expect(unwatch).toHaveBeenCalledTimes(enabled ? 1 : 0);
    expect(powerSaveBlocker.stop).toHaveBeenCalledTimes(enabled ? 2 : 0);
    if (enabled) expect(powerSaveBlocker.stop).toHaveBeenLastCalledWith(42);
  });

  it("defaults the train switch off and requires a real boolean", () => {
    const home = scratch("remote-switch");
    expect(remoteSessionsEnabled(home)).toBe(false);
    fs.writeFileSync(path.join(home, "config.toml"), '[features]\nremote_sessions = "true"\n');
    expect(remoteSessionsEnabled(home)).toBe(false);
  });

  describe("Linux external power", () => {
    const supplies = (name: string, entries: Record<string, Record<string, string>>) => {
      const root = scratch(name);
      for (const [entry, files] of Object.entries(entries)) {
        fs.mkdirSync(path.join(root, entry));
        for (const [file, text] of Object.entries(files)) fs.writeFileSync(path.join(root, entry, file), `${text}\n`);
      }
      return root;
    };
    const battery = { type: "Battery" };
    const mouse = { type: "Battery", scope: "Device" };
    const port = { type: "USB", scope: "System", online: "0" };

    it.each<[string, Record<string, Record<string, string>>, boolean]>([
      ["no supplies at all", {}, true],
      ["only a mouse battery", { mouse }, true],
      ["only an idle USB port", { port }, true],
      ["a battery with the mains offline", { battery, ac: { type: "Mains", online: "0" } }, false],
      ["a battery with the mains online", { battery, ac: { type: "Mains", online: "1" } }, true],
      ["a battery and an online peripheral", { battery, pad: { type: "USB", scope: "Device", online: "1" } }, false],
      ["a battery alone", { battery }, false],
      ["an entry that cannot be read", { odd: {} }, false],
      ["an entry that cannot be read beside the mains online", { odd: {}, ac: { type: "Mains", online: "1" } }, true],
    ])("%s", (name, entries, plugged) => {
      expect(linuxOnExternalPower(supplies(`power-${name.replaceAll(" ", "-")}`, entries))).toBe(plugged);
    });

    it("follows the mains of a laptop, and takes a kernel without the folder as plugged in", () => {
      const root = supplies("power-mains", { battery, ac: { type: "Mains", online: "1" } });
      expect(linuxOnExternalPower(root)).toBe(true);
      fs.writeFileSync(path.join(root, "ac", "online"), "0\n");
      expect(linuxOnExternalPower(root)).toBe(false);
      expect(linuxOnExternalPower(path.join(root, "missing"))).toBe(true);
    });
  });
});

describe("the sync host", () => {
  it("sends nothing without a pairing, without a hub, or in the audit's session", async () => {
    const unpaired = await rig("unpaired", { paired: false });
    unpaired.host.start();
    const nohub = await rig("nohub", { status: false });
    nohub.host.start();
    // Slow runners start the stand-in server late: wait for the handshake rather than a fixed time.
    await until(() => methods(unpaired).length >= 2 && methods(nohub).length >= 2, 20_000);
    await pause(400);
    expect(unpaired.hub.posts).toHaveLength(0);
    expect(nohub.hub.posts).toHaveLength(0);
    // Not even the server is asked anything.
    expect(methods(unpaired)).toEqual(["initialize", "initialized"]);
    expect(methods(nohub)).toEqual(["initialize", "initialized"]);

    const audit = await rig("audit", { hostOptions: { env: { ...process.env, RAGON_APP_AUDIT: "45" } } });
    audit.host.start();
    expect(audit.host.active).toBe(false);
    await pause(300);
    expect(audit.hub.posts).toHaveLength(0);
  });

  it("posts holding, models and projects, and only followed events of threads that leave the device", async () => {
    const r = await rig("events", { exclude: ["/home/user/secret"] });
    r.host.start();
    await until(() => offered(r.hub));
    const first = r.hub.posts.find((post) => (post.body.models ?? []).length > 0)!;
    expect(first.url).toBe("/api/sync/host?wait=1");
    expect(first.headers.authorization).toBe("Bearer s3cret");
    expect(first.headers.origin).toBe(r.hub.base);
    expect(first.body).toMatchObject({ host: r.host.hostId, kind: "desktop", models: ["m-1"], events: [], acks: [] });
    // t-3 works under an excluded folder; the Ask root is no project.
    expect(first.body.holding).toEqual(["t-1"]);
    expect(first.body.projects).toEqual(["/home/user/proj", "/home/user/other"]);

    r.emit({ method: "turn/started", params: { threadId: "t-1", turn: { id: "turn-9" } } });
    r.emit({ method: "item/agentMessage/delta", params: { threadId: "t-1", itemId: "i", delta: "hi" } });
    r.emit({ method: "thread/tokenUsage/updated", params: { threadId: "t-1" } });
    r.emit({ method: "account/updated", params: {} });
    r.emit({ method: "item/agentMessage/delta", params: { threadId: "t-3", itemId: "i", delta: "secret" } });
    r.emit({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "t-1", turnId: "turn-9", itemId: "c" } });
    r.emit({ id: 9, method: "account/chatgptAuthTokens/refresh", params: {} });
    r.emit({ method: "item/completed", params: { threadId: "t-1", item: { type: "commandExecution", aggregatedOutput: "x".repeat(EVENT_CAP + 10) } } });
    r.emit({ method: "turn/completed", params: { threadId: "t-1", turn: { id: "turn-9" } } });
    await until(() => r.hub.events.some((event) => event.message.method === "turn/completed"));
    const events = r.hub.events;
    expect(events.every((event) => event.thread === "t-1")).toBe(true);
    expect(events.map((event) => event.message.method)).toEqual(["turn/started", "item/agentMessage/delta", "item/commandExecution/requestApproval", "item/completed", "turn/completed"]);
    expect(events[2].message.id).toBe(7);
    expect(events[3].message).toEqual({ method: "item/completed", params: { threadId: "t-1", truncated: expect.any(Number) } });
    const eventPost = r.hub.posts.find((post) => (post.body.events ?? []).length > 0)!;
    expect(eventPost.url).toBe("/api/sync/host?wait=0");
    // Batched: the burst went up in one or two posts, not one each.
    expect(r.hub.posts.filter((post) => (post.body.events ?? []).length > 0).length).toBeLessThanOrEqual(2);

    // The windows got the server's messages, and none of the host's own answers.
    const toWindows = r.delivered.filter((message) => message.channel === "work://message").map((message) => message.payload as Json);
    expect(toWindows.some((message) => message.method === "item/agentMessage/delta")).toBe(true);
    expect(toWindows.some((message) => typeof message.id === "string" && message.id.startsWith(HOST_ID_PREFIX))).toBe(false);
    // The host's requests did reach the server, under its own ids.
    const own = r.received().filter((message) => typeof message.id === "string" && message.id.startsWith(HOST_ID_PREFIX));
    expect(new Set(own.map((message) => message.method))).toEqual(new Set(["thread/list", "thread/loaded/list", "model/list"]));
    // A window's own request is still answered to it, beside the host's.
    await r.server.send({ id: 2, method: "thread/list", params: { limit: 1 } });
    await until(() => r.delivered.some((message) => message.channel === "work://message" && (message.payload as Json).id === 2 && "result" in (message.payload as Json)));
  });

  it("passes on why Ragon stopped a turn, no other warning, and nothing of a thread kept on this device", async () => {
    const r = await rig("stop-reason", { exclude: ["/home/user/secret"] });
    r.host.start();
    await until(() => offered(r.hub));
    const stopped = (threadId: string) => ({ method: "warning", params: { threadId, message: "The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume t-1" } });
    r.emit({ method: "thread/started", params: { thread: { id: "t-eph", cwd: "/home/user/proj", ephemeral: true } } });
    r.emit({ method: "warning", params: { threadId: "t-1", message: "Waiting for box: nothing received for 30 seconds." } });
    r.emit({ method: "warning", params: { threadId: "t-1", message: "Skill descriptions were shortened" } });
    r.emit({ method: "warning", params: { threadId: null, message: stopped("t-1").params.message } });
    r.emit({ method: "warning", params: { threadId: "t-1" } });
    // Under an excluded folder, and a throwaway.
    r.emit(stopped("t-3"));
    r.emit(stopped("t-eph"));
    r.emit(stopped("t-1"));
    r.emit({ method: "turn/completed", params: { threadId: "t-1", turn: { id: "turn-9" } } });
    await until(() => r.hub.events.some((event) => event.message.method === "turn/completed"));
    expect(r.hub.events.map((event) => [event.thread, event.message.method])).toEqual([["t-1", "warning"], ["t-1", "turn/completed"]]);
    expect(r.hub.events[0].message).toEqual(stopped("t-1"));
  });

  it("answers an approval through the policy, and acks a refusal as failed", async () => {
    const r = await rig("approve");
    r.host.start();
    await until(() => offered(r.hub));
    r.emit({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "t-1", turnId: "turn-9", itemId: "c" } });
    r.emit({ id: 8, method: "item/tool/requestUserInput", params: { threadId: "t-1", turnId: "turn-9", itemId: "q" } });
    await until(() => r.hub.events.some((event) => event.message.id === 8));

    const seen = { method: "item/commandExecution/requestApproval", params: { threadId: "t-1", turnId: "turn-9", itemId: "c" }, item: null };
    r.hub.push({ id: 1, kind: "approve", thread: "t-1", request: 7, decision: "accept", shown: true, seen, by: "the phone" });
    await until(() => r.hub.ack(1) !== undefined);
    expect(r.hub.ack(1)).toMatchObject({ id: 1, ok: true });
    await until(() => r.received().some((message) => message.id === 7) && r.told.some((told) => told.text === "Approved from the phone"), 30000);
    expect(r.received()).toContainEqual({ id: 7, result: { decision: "accept" } });
    await until(() => r.told.some((note) => note.text === "Approved from the phone" && note.thread === "t-1"));

    // Answered already: the policy has no request 7 waiting.
    r.hub.push({ id: 2, kind: "approve", thread: "t-1", request: 7, decision: "accept", shown: true, seen, by: "the phone" });
    await until(() => r.hub.ack(2) !== undefined);
    expect(r.hub.ack(2)).toMatchObject({ id: 2, ok: false, error: "that approval is not waiting any more" });
    // Never asked at all: refused here, before the policy is asked.
    r.hub.push({ id: 3, kind: "approve", thread: "t-1", request: 41, decision: "decline", by: "the phone" });
    await until(() => r.hub.ack(3) !== undefined);
    expect(r.hub.ack(3)).toMatchObject({ ok: false, error: "that approval is not waiting any more" });
    expect(r.received().filter((message) => message.id === 41)).toHaveLength(0);
    // A question for the user is answered on the device.
    r.hub.push({ id: 4, kind: "approve", thread: "t-1", request: 8, decision: "accept", by: "the phone" });
    await until(() => r.hub.ack(4) !== undefined);
    expect(r.hub.ack(4)).toMatchObject({ ok: false, error: "item/tool/requestUserInput is answered on this device" });
    expect(r.received().filter((message) => message.id === 8)).toHaveLength(0);
    expect(r.received().filter((message) => message.id === 7 && "result" in message)).toHaveLength(1);
  });

  const REMOTE = "this request can only be approved on the device itself";
  const RUN = "item/commandExecution/requestApproval";

  it("takes an approval only from a page that showed the whole request, and only one the request lists", async () => {
    const r = await rig("approve-known");
    r.host.start();
    await until(() => offered(r.hub));
    const asks = (id: number, params: Json = {}) => r.emit({ id, method: RUN, params: { threadId: "t-1", turnId: "turn-9", itemId: `c${id}`, ...params } });
    asks(7);
    asks(8, { availableDecisions: ["decline", "cancel"] });
    asks(9, { availableDecisions: ["accept", "cancel"] });
    await until(() => r.hub.events.some((event) => event.message.id === 9));
    expect(r.hub.events.filter((event) => event.message.id !== undefined).map((event) => event.whole)).toEqual([true, true, true]);
    // Release 0.9.11.1's page and hub leave out that the request was shown.
    const older = { ...remote.recorded.hub_accept.commands[0], thread: "t-1", request: 7 };
    const push = (id: number, command: Json) => r.hub.push({ ...command, id });
    push(1, older);
    const seen = (id: number, params: Json = {}) => ({ method: RUN, params: { threadId: "t-1", turnId: "turn-9", itemId: `c${id}`, ...params }, item: null });
    push(2, { ...older, shown: "yes", seen: seen(7) });
    push(3, { ...older, shown: true, request: 8, seen: seen(8, { availableDecisions: ["decline", "cancel"] }) });
    push(4, { ...older, shown: true, request: 9, seen: seen(9, { availableDecisions: ["accept", "cancel"] }) });
    // A page that says it showed the request, not what it showed: one of release 0.9.11's branch.
    push(6, { ...older, shown: true });
    push(5, { ...remote.recorded.hub_decline.commands[0], thread: "t-1", request: 7 });
    await until(() => r.hub.ack(5) !== undefined);
    expect([1, 2, 3, 6].map((id) => r.hub.ack(id))).toEqual([1, 2, 3, 6].map((id) => expect.objectContaining({ id, ok: false, error: REMOTE })));
    expect([4, 5].map((id) => r.hub.ack(id)?.ok)).toEqual([true, true]);
    await until(() => r.received().filter((message) => "result" in message).length === 2);
    expect(r.received().filter((message) => "result" in message)).toEqual([{ id: 9, result: { decision: "accept" } }, { id: 7, result: { decision: "decline" } }]);
  });

  it("follows a change's lists, and gives an approval only for what the request and its item still say", async () => {
    const r = await rig("approve-seen");
    r.host.start();
    await until(() => offered(r.hub));
    const CHANGED = "this request has changed since it was shown";
    for (const [index, { name, steps, request, seen, current }] of remote.seen.entries()) {
      // Each case has a thread's messages of its own item; the server's answer to a window is the snapshot.
      const own = <T,>(value: T): T => JSON.parse(JSON.stringify(value).replaceAll('"t1"', '"t-1"').replaceAll('"f1"', `"f-${index}"`).replaceAll('"c1"', `"c-${index}"`)) as T;
      const id = 100 + index;
      for (const step of own(steps) as Json[]) r.emit(step.snapshot ? { id: `read-${index}`, result: { thread: { id: "t-1", turns: [{ id: "u1", items: step.snapshot }] } } } : step);
      r.emit({ ...own(request), id });
      await until(() => r.hub.events.some((event) => event.message.id === id));
      r.hub.push({ id, kind: "approve", thread: "t-1", request: id, decision: "accept", shown: true, seen: own(seen), by: "the phone" });
      await until(() => r.hub.ack(id) !== undefined);
      expect(r.hub.ack(id), name).toMatchObject(current ? { ok: true } : { ok: false, error: CHANGED });
      if (current) continue;
      // Declining needs nothing shown.
      r.hub.push({ id: 200 + index, kind: "approve", thread: "t-1", request: id, decision: "decline", by: "the phone" });
      await until(() => r.hub.ack(200 + index) !== undefined);
      expect(r.hub.ack(200 + index), name).toMatchObject({ ok: true });
    }
    expect(r.hub.events.some((event) => event.message.method === "item/fileChange/patchUpdated")).toBe(true);
    // The server asks again under the same id: the answer to the first is none to the second.
    const params = { threadId: "t-1", turnId: "u1", itemId: "c", command: "make" };
    r.emit({ id: 7, method: RUN, params });
    r.emit({ id: 7, method: RUN, params: { ...params, command: "make install" } });
    await until(() => r.hub.events.filter((event) => event.message.id === 7).length === 2);
    r.hub.push({ id: 7, kind: "approve", thread: "t-1", request: 7, decision: "accept", shown: true, seen: { method: RUN, params, item: null }, by: "the phone" });
    await until(() => r.hub.ack(7) !== undefined);
    expect(r.hub.ack(7)).toMatchObject({ ok: false, error: CHANGED });
    expect(r.received().filter((message) => message.id === 7)).toHaveLength(0);
  });

  // The page elsewhere has not heard the last messages yet; the connection has.
  it("sends an approval from elsewhere only for what its request asks now", async () => {
    const r = await rig("approve-orders");
    r.host.start();
    await until(() => offered(r.hub));
    const errors: Json = {};
    for (const [index, order] of vectors.orders.entries()) {
      const { name, before, seen, after, passes, waits } = order as typeof order & { waits?: boolean };
      // Each case has threads, items and request ids of its own.
      const id = 1000 + index * 2;
      const own = <T,>(value: T): T => JSON.parse(JSON.stringify(value).replaceAll('"t1"', '"t-1"').replaceAll('"t2"', '"t-2"').replaceAll('"f1"', `"f-${index}"`).replaceAll('"c1"', `"c-${index}"`)
        .replaceAll('"id":7,', `"id":${id},`).replaceAll('"id":8,', `"id":${id + 1},`).replaceAll('"requestId":7}', `"requestId":${id}}`)) as T;
      for (const message of own([...before, ...after])) r.emit(message as Json);
      r.emit({ method: "item/agentMessage/delta", params: { threadId: "t-1", turnId: "u1", itemId: `m-${index}`, delta: "said" } });
      await until(() => r.hub.events.some((event) => event.message.params?.itemId === `m-${index}`));
      r.hub.push({ id, kind: "approve", thread: "t-1", request: id, decision: "accept", shown: true, seen: own(seen), by: "the phone" });
      await until(() => r.hub.ack(id) !== undefined);
      expect(r.hub.ack(id)!.ok, `${name}: ${r.hub.ack(id)!.error}`).toBe(passes);
      errors[name] = r.hub.ack(id)!.error;
      // Who follows the thread is told that the request is over, whatever took its place.
      const over = r.hub.events.some((event) => event.message.method === "serverRequest/resolved" && event.message.params.requestId === id);
      if (waits === false) expect(over, name).toBe(true);
      else if (passes) expect(over, name).toBe(false);
    }
    const accepted = vectors.orders.flatMap((order, index) => (order.passes ? [{ id: 1000 + index * 2, result: { decision: "accept" } }] : []));
    await until(() => r.received().filter((message) => "result" in message).length >= accepted.length);
    expect(r.received().filter((message) => "result" in message)).toEqual(accepted);
    expect(errors["a longer list, while the request waits"]).toBe("this request has changed since it was shown");
  });

  it("names the request and the item of a message too large to pass on, and takes no approval of either", async () => {
    const r = await rig("approve-huge");
    r.host.start();
    await until(() => offered(r.hub));
    const huge = "x".repeat(EVENT_CAP + 10);
    const change = { path: "a.ts", kind: { type: "add" }, diff: "" };
    const about = { threadId: "t-1", turnId: "u1", itemId: "f" };
    r.emit({ method: "item/started", params: { threadId: "t-1", turnId: "u1", item: { type: "fileChange", id: "f", status: "inProgress", changes: [change] } } });
    r.emit({ method: "item/fileChange/patchUpdated", params: { ...about, changes: [{ ...change, diff: huge }] } });
    r.emit({ id: 7, method: RUN, params: { ...about, command: huge } });
    await until(() => r.hub.events.some((event) => event.message.id === 7));
    const stub = { threadId: "t-1", turnId: "u1", itemId: "f", truncated: expect.any(Number) };
    expect(r.hub.events.slice(-2).map((event) => event.message)).toEqual([{ method: "item/fileChange/patchUpdated", params: stub }, { id: 7, method: RUN, params: stub }]);
    // The page got no more than the stub of the request: the agent does not say that it came whole.
    expect(r.hub.events.at(-1)!.whole).not.toBe(true);
  });

  it.each([["no capabilities", null], ["none of them", {}], ["another answer", { experimentalApi: "yes" }]])("marks no request as whole when its window asked for %s, and approves none", async (_name, capabilities) => {
    const r = await rig("approve-partial", { capabilities });
    // A second window's handshake changes nothing: the server keeps to the first.
    await r.server.send({ id: 5, method: "initialize", params: { clientInfo: { name: "test", version: "0" }, capabilities: { experimentalApi: true } } });
    r.host.start();
    await until(() => offered(r.hub));
    r.emit({ id: 7, method: RUN, params: { threadId: "t-1", turnId: "turn-9", itemId: "c", command: "make" } });
    await until(() => r.hub.events.some((event) => event.message.id === 7));
    // The post is as release 0.9.11.1 makes it.
    expect(Object.keys(r.hub.events.find((event) => event.message.id === 7)!).sort()).toEqual(Object.keys(remote.recorded.desktop_post.events[2]).sort());
    r.hub.push({ id: 1, kind: "approve", thread: "t-1", request: 7, decision: "accept", shown: true, seen: { method: RUN, params: { threadId: "t-1", turnId: "turn-9", itemId: "c", command: "make" }, item: null }, by: "the phone" });
    r.hub.push({ id: 2, kind: "approve", thread: "t-1", request: 7, decision: "decline", by: "the phone" });
    await until(() => r.hub.ack(2) !== undefined);
    expect(r.hub.ack(1)).toMatchObject({ ok: false, error: REMOTE });
    expect(r.hub.ack(2)).toMatchObject({ ok: true });
  });

  it("resumes a thread it does not hold, starts a turn, steers a running one and stops it", async () => {
    const r = await rig("send");
    r.host.start();
    await until(() => offered(r.hub));

    r.hub.push({ id: 1, kind: "send", thread: "t-2", text: "carry on", model: "m-1", by: "the phone" });
    await until(() => r.hub.ack(1) !== undefined);
    expect(r.hub.ack(1)).toEqual({ id: 1, ok: true, thread: "t-2" });
    const own = () => r.received().filter((message) => typeof message.id === "string" && message.id.startsWith(HOST_ID_PREFIX) && !["thread/list", "thread/loaded/list", "model/list"].includes(message.method));
    expect(own().map((message) => message.method)).toEqual(["thread/resume", "turn/start"]);
    expect(own()[0].params.threadId).toBe("t-2");
    expect(own()[1].params).toEqual({ threadId: "t-2", input: [{ type: "text", text: "carry on", text_elements: [] }], model: "m-1" });
    await until(() => r.told.some((note) => note.text === "Message from the phone sent" && note.thread === "t-2"));

    // The turn runs now (turn/started): a second message steers it, with no resume.
    await until(() => r.hub.events.some((event) => event.message.method === "turn/started" && event.thread === "t-2"));
    r.hub.push({ id: 2, kind: "send", thread: "t-2", text: "and this", by: "the phone" });
    await until(() => r.hub.ack(2) !== undefined);
    expect(r.hub.ack(2)).toMatchObject({ ok: true });
    expect(own().map((message) => message.method)).toEqual(["thread/resume", "turn/start", "turn/steer"]);
    expect(own()[2].params).toEqual({ threadId: "t-2", input: [{ type: "text", text: "and this", text_elements: [] }], expectedTurnId: "turn-1" });

    r.hub.push({ id: 3, kind: "stop", thread: "t-2", by: "the phone" });
    await until(() => r.hub.ack(3) !== undefined);
    expect(r.hub.ack(3)).toMatchObject({ ok: true, thread: "t-2" });
    expect(own()[3]).toMatchObject({ method: "turn/interrupt", params: { threadId: "t-2", turnId: "turn-1" } });
    await until(() => r.told.some((note) => note.text === "Stopped from the phone" && note.thread === "t-2"));
    await until(() => r.hub.events.some((event) => event.message.method === "turn/completed" && event.thread === "t-2"));
    r.hub.push({ id: 4, kind: "stop", thread: "t-2", by: "the phone" });
    await until(() => r.hub.ack(4) !== undefined);
    expect(r.hub.ack(4)).toMatchObject({ ok: false, error: "no turn is running in this thread" });

    // A thread it holds is not resumed again.
    r.hub.push({ id: 5, kind: "send", thread: "t-1", text: "hello", by: "the phone" });
    await until(() => r.hub.ack(5) !== undefined);
    expect(own().slice(4).map((message) => message.method)).toEqual(["turn/start"]);
  });

  it("leaves a thread kept on this device alone, and answers an approval about the thread it was asked in", async () => {
    const r = await rig("kept", { exclude: ["/home/user/secret"] });
    r.host.start();
    await until(() => offered(r.hub));
    const own = () => r.received().filter((message) => typeof message.id === "string" && message.id.startsWith(HOST_ID_PREFIX) && !["thread/list", "thread/loaded/list", "model/list"].includes(message.method));
    const acked = async (id: number) => {
      await until(() => r.hub.ack(id) !== undefined);
      return r.hub.ack(id);
    };
    const KEPT = "this thread is kept on this device";

    // t-3 works under an excluded folder: no message, whether it is held or not.
    r.hub.push({ id: 1, kind: "send", thread: "t-3", text: "hello", by: "the phone" });
    expect(await acked(1)).toEqual({ id: 1, ok: false, error: KEPT, thread: "t-3" });
    // A thread not listed is read first; under an excluded folder it is not resumed.
    r.hub.push({ id: 2, kind: "send", thread: "t-5", text: "hello", by: "the phone" });
    expect(await acked(2)).toMatchObject({ ok: false, error: KEPT });
    // A thread the server does not know is unknown, so kept too while folders are excluded.
    r.hub.push({ id: 3, kind: "send", thread: "t-nowhere", text: "hello", by: "the phone" });
    expect(await acked(3)).toMatchObject({ ok: false, error: KEPT });
    expect(own().map((message) => [message.method, message.params.threadId])).toEqual([["thread/read", "t-5"], ["thread/read", "t-nowhere"]]);
    // One not listed in a published folder is read, then resumed and sent to.
    r.hub.push({ id: 4, kind: "send", thread: "t-6", text: "hello", by: "the phone" });
    expect(await acked(4)).toEqual({ id: 4, ok: true, thread: "t-6" });
    expect(own().slice(2).map((message) => [message.method, message.params.threadId])).toEqual([["thread/read", "t-6"], ["thread/resume", "t-6"], ["turn/start", "t-6"]]);

    // No stop in an excluded thread or a throwaway, even with a turn running.
    r.emit({ method: "thread/started", params: { thread: { id: "t-eph", cwd: "/home/user/proj", ephemeral: true } } });
    r.emit({ method: "turn/started", params: { threadId: "t-eph", turn: { id: "turn-e" } } });
    r.emit({ method: "turn/started", params: { threadId: "t-3", turn: { id: "turn-s" } } });
    // Two server requests of an excluded thread and one about no thread, then one the hub may see.
    r.emit({ id: 11, method: "item/commandExecution/requestApproval", params: { threadId: "t-3", turnId: "turn-s", itemId: "c" } });
    r.emit({ id: 12, method: "item/fileChange/requestApproval", params: { threadId: "t-eph", turnId: "turn-e", itemId: "f" } });
    r.emit({ id: 13, method: "item/commandExecution/requestApproval", params: {} });
    r.emit({ id: 14, method: "item/commandExecution/requestApproval", params: { threadId: "t-1", turnId: "turn-9", itemId: "c" } });
    await until(() => r.hub.events.some((event) => event.message.id === 14));
    expect(r.hub.events.some((event) => [11, 12, 13].includes(event.message.id))).toBe(false);
    r.hub.push({ id: 5, kind: "stop", thread: "t-eph", by: "the phone" });
    expect(await acked(5)).toEqual({ id: 5, ok: false, error: KEPT, thread: "t-eph" });
    r.hub.push({ id: 6, kind: "stop", thread: "t-3", by: "the phone" });
    expect(await acked(6)).toMatchObject({ ok: false, error: KEPT });
    expect(r.received().filter((message) => message.method === "turn/interrupt")).toHaveLength(0);

    // The hub naming a published thread does not make an excluded thread's request answerable.
    r.hub.push({ id: 7, kind: "approve", thread: "t-1", request: 11, decision: "accept", by: "the phone" });
    expect(await acked(7)).toEqual({ id: 7, ok: false, error: KEPT, thread: "t-3" });
    r.hub.push({ id: 8, kind: "approve", request: 12, decision: "accept", by: "the phone" });
    expect(await acked(8)).toMatchObject({ ok: false, error: KEPT, thread: "t-eph" });
    r.hub.push({ id: 9, kind: "approve", thread: "t-1", request: 13, decision: "accept", by: "the phone" });
    expect(await acked(9)).toMatchObject({ ok: false, error: KEPT });
    expect(r.received().filter((message) => [11, 12, 13].includes(message.id))).toHaveLength(0);
    // A published thread's request is answered, acked and told about its own thread, whatever the hub named.
    r.hub.push({ id: 10, kind: "approve", thread: "t-4", request: 14, decision: "decline", by: "the phone" });
    expect(await acked(10)).toEqual({ id: 10, ok: true, thread: "t-1" });
    // The answer reaches the scripted agent's log, and the notice is told, a moment after the ack on a slow host: await both.
    await until(() => r.received().some((message) => message.id === 14) && r.told.some((told) => told.text === "Declined from the phone"), 30000);
    expect(r.received()).toContainEqual({ id: 14, result: { decision: "decline" } });
    await until(() => r.told.some((note) => note.text === "Declined from the phone" && note.thread === "t-1"));
    expect(r.told.some((told) => ["t-3", "t-5", "t-eph", "t-nowhere"].includes(told.thread ?? ""))).toBe(false);
  });

  it("starts a thread only in a folder it offered, and acks the new thread", async () => {
    const r = await rig("start");
    r.host.start();
    await until(() => offered(r.hub));
    r.hub.push({ id: 1, kind: "start", cwd: "/home/user/proj", text: "hello there", by: "the phone" });
    await until(() => r.hub.ack(1) !== undefined);
    expect(r.hub.ack(1)).toEqual({ id: 1, ok: true, thread: "t-new-1" });
    const own = r.received().filter((message) => message.method === "thread/start" || message.method === "turn/start");
    expect(own[0].params.cwd).toBe("/home/user/proj");
    expect(own[1].params).toMatchObject({ threadId: "t-new-1", input: [{ type: "text", text: "hello there", text_elements: [] }] });
    await until(() => r.told.some((note) => note.text === "New thread from the phone" && note.thread === "t-new-1"));

    r.hub.push({ id: 2, kind: "start", cwd: "/etc", text: "hi", by: "the phone" });
    await until(() => r.hub.ack(2) !== undefined);
    expect(r.hub.ack(2)).toMatchObject({ ok: false, error: "a new thread starts in one of the folders this device offers" });
    expect(r.received().filter((message) => message.method === "thread/start")).toHaveLength(1);
  });

  it("backs off on errors, doubling to the cap, and resets on an answer", async () => {
    const r = await rig("backoff", { hostOptions: { backoffMs: 60, backoffMaxMs: 150 } });
    r.hub.failures = 4;
    r.host.start();
    await until(() => r.hub.posts.length >= 6, 8000);
    const gaps = r.hub.posts.slice(0, 5).map((post, index, posts) => (index === 0 ? 0 : post.at - posts[index - 1].at)).slice(1);
    // 60, 120, 150 (the cap), 150.
    expect(gaps[0]).toBeGreaterThanOrEqual(55);
    expect(gaps[1]).toBeGreaterThanOrEqual(115);
    expect(gaps[2]).toBeGreaterThanOrEqual(145);
    expect(gaps[3]).toBeGreaterThanOrEqual(145);
    expect(gaps[3]).toBeLessThan(400);
    expect(r.host.currentBackoff).toBe(0);
  });

  it("forgets with the server what a post in flight carried: a new server's host does not send it", async () => {
    const r = await rig("stop-in-flight");
    r.host.start();
    await until(() => offered(r.hub));
    r.hub.stall = true;
    r.emit({ method: "turn/started", params: { threadId: "t-1", turn: { id: "turn-old" } } });
    const sent = () => r.hub.events.filter((event) => JSON.stringify(event).includes("turn-old")).length;
    await until(() => sent() === 1);
    r.host.stop();
    r.hub.stall = false;
    await pause(100);
    r.host.start();
    await until(() => r.hub.posts.filter((post) => (post.body.models ?? []).length > 0).length >= 2);
    await pause(300);
    expect(sent()).toBe(1);
  });

  it("posts nothing to a hub whose name is looked up outside the user's network", async () => {
    const lookups: string[] = [];
    const r = await rig("pinned-public", { hostOptions: { lookup: async (name: string) => (lookups.push(name), { address: "203.0.113.9", family: 4 }) } });
    const pin = path.join(r.home, "nodes", "fixture");
    fs.mkdirSync(pin, { recursive: true });
    const pem = "-----BEGIN CERTIFICATE-----\nZml4dHVyZQ==\n-----END CERTIFICATE-----\n";
    fs.writeFileSync(path.join(pin, "ca.pem"), pem);
    record(r.home, "fixture", pem);
    fs.writeFileSync(path.join(r.home, "sync", "agent-status.json"), JSON.stringify({
      hub: `https://hub.test:${new URL(r.hub.base).port}`, hub_node: "fixture", device: "dev-laptop",
    }));
    r.host.start();
    await until(() => lookups.length > 0);
    await pause(300);
    expect(r.hub.posts).toEqual([]);
  });

  it("stops with the server: nothing more is posted", async () => {
    const r = await rig("stop");
    r.host.start();
    await until(() => offered(r.hub));
    r.host.stop();
    const count = r.hub.posts.length;
    r.emit({ method: "turn/started", params: { threadId: "t-1", turn: { id: "x" } } });
    await pause(300);
    expect(r.hub.posts.length).toBe(count);
  });
});
