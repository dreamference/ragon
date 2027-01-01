// Real ragon web and AppServer, with an in-process loopback model. The real sync CLI pairs
// disposable homes and writes the files SyncHost reads. The remote turn and approval run
// through the hub, including routing to the desktop that advertises holding for the thread.
// The Unix release gate requires a launcher from RAGON_REAL_BIN, RAGON_BIN, or PATH.

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash, X509Certificate } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { parse as parseToml } from "smol-toml";
import { afterEach, describe, expect, it } from "vitest";

import { approvalOf, approveAsk, awaitCommand, emptyLive, foldLive, hub, seenIn, sendAsk } from "../../ui/src/sync";
import type { ForView } from "./api";
import { realRagon } from "./real-ragon";
import { AppServer } from "./server";
import { readConfig, SyncHost } from "./sync-host";

// These fixtures use ragon sync, which the Windows launcher does not provide.
const supportsSync = process.platform !== "win32";
const ragon = supportsSync ? realRagon({ allowRagonBin: true }) : null;
if (supportsSync && !ragon && process.env.RAGON_RELEASE_GATE === "1") {
  throw new Error("RAGON_RELEASE_GATE=1 but no real ragon was found (RAGON_REAL_BIN, RAGON_BIN, or PATH)");
}
// The one subcommand a test starts (a real `ragon web` on a scratch home); the app's own sources start none (tests/test_desktop_work.py).
const SERVE = "serve";
const NODE_ID = "11111111-1111-4111-8111-111111111111";
const APPROVAL_FILE = "sync-approval.txt";
const APPROVAL_COMMAND = `echo phone-approved-ok > ${APPROVAL_FILE}`;

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address() as net.AddressInfo;
      server.close(() => resolve(port));
    });
  });
}

const until = async (check: () => Promise<boolean>, ms = 25_000): Promise<boolean> => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await check()) return true;
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  return false;
};

interface MockModel {
  url: string;
  requests: Record<string, unknown>[];
  close(): Promise<void>;
}

const sse = (events: Record<string, unknown>[]): string =>
  events.map((event) => `event: ${String(event.type)}\ndata: ${JSON.stringify(event)}\n\n`).join("");

async function startMockModel(tls: https.ServerOptions, ca: Buffer): Promise<MockModel> {
  const requests: Record<string, unknown>[] = [];
  let seq = 0;
  const server = https.createServer(tls, (req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      const route = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && route === "/ragon/v1/info") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({
          node_id: NODE_ID, node_name: "Sync test hub", primary_id: NODE_ID, primary_name: "Sync test hub",
          accounts: false, follows: null,
        }));
        return;
      }
      if (req.method === "GET" && route === "/ragon/v1/ca.pem") {
        res.writeHead(200, { "Content-Type": "application/x-pem-file" });
        res.end(ca);
        return;
      }
      if (req.method === "GET" && route === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: "mock-model", object: "model", owned_by: "ragon", max_model_len: 32768 }] }));
        return;
      }
      if (req.method !== "POST" || route !== "/v1/responses") {
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end("{}");
        return;
      }
      let parsed: Record<string, unknown> = {};
      try {
        parsed = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
      } catch {
        parsed = {};
      }
      requests.push(parsed);
      const n = ++seq;
      const items = Array.isArray(parsed.input) ? (parsed.input as Record<string, unknown>[]) : [];
      let lastUser = -1;
      let lastOutput = -1;
      for (let i = 0; i < items.length; i++) {
        const entry = items[i];
        if (entry && typeof entry === "object") {
          if (entry.role === "user") lastUser = i;
          if (typeof entry.type === "string" && entry.type.endsWith("call_output")) lastOutput = i;
        }
      }
      let item: Record<string, unknown>;
      if (lastOutput > lastUser) {
        item = {
          type: "message",
          role: "assistant",
          id: `msg-${n}`,
          content: [{ type: "output_text", text: "desktop turn finished after phone approval" }],
        };
      } else if (lastUser >= 0 && JSON.stringify(items[lastUser]).includes("needs-approval")) {
        const tools = Array.isArray(parsed.tools) ? (parsed.tools as Record<string, unknown>[]) : [];
        const hasExec = tools.some((tool) => tool && tool.name === "exec_command");
        const name = hasExec ? "exec_command" : "shell_command";
        const args = hasExec
          ? { cmd: APPROVAL_COMMAND, sandbox_permissions: "require_escalated", justification: "Phone approval round trip" }
          : { command: APPROVAL_COMMAND, sandbox_permissions: "require_escalated", justification: "Phone approval round trip" };
        item = { type: "function_call", id: `fc-${n}`, call_id: `call-${n}`, name, arguments: JSON.stringify(args) };
      } else {
        item = { type: "message", role: "assistant", id: `msg-${n}`, content: [{ type: "output_text", text: "ready" }] };
      }
      const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
      res.writeHead(200, { "Content-Type": "text/event-stream" });
      res.end(
        sse([
          { type: "response.created", response: { id: `resp-${n}` } },
          { type: "response.output_item.done", item },
          { type: "response.completed", response: { id: `resp-${n}`, usage } },
        ]),
      );
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as net.AddressInfo;
  return {
    url: `https://127.0.0.1:${port}`,
    requests,
    close: () =>
      new Promise<void>((resolve) => {
        server.closeAllConnections();
        server.close(() => resolve());
      }),
  };
}

/** Give the real web server TLS while it listens only on loopback. */
function makeHubAuthority(home: string): { ca: Buffer; tls: https.ServerOptions } {
  const dir = path.join(home, ".local", "share", "dreamference", "tls");
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(dir, "server.ext"), "subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n");
  const openssl = (...args: string[]) => execFileSync("openssl", args, { cwd: dir, stdio: "ignore" });
  openssl("req", "-x509", "-sha256", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", "/CN=Sync test authority", "-keyout", "ca.key", "-out", "ca.pem");
  openssl("req", "-new", "-newkey", "rsa:2048", "-nodes",
    "-subj", "/CN=Sync test hub", "-keyout", "server.key", "-out", "server.csr");
  openssl("x509", "-req", "-sha256", "-days", "1", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
    "-CAcreateserial", "-extfile", "server.ext", "-out", "server.pem");
  return {
    ca: fs.readFileSync(path.join(dir, "ca.pem")),
    tls: { key: fs.readFileSync(path.join(dir, "server.key")), cert: fs.readFileSync(path.join(dir, "server.pem")) },
  };
}

/** Recreate the primary binding and machine pin a confirmed sign-in leaves in this scratch home. */
function bindPrimary(home: string, ca: Buffer): void {
  const pin = path.join(home, "nodes", NODE_ID);
  fs.mkdirSync(pin, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(pin, "ca.pem"), ca, { mode: 0o600 });
  fs.writeFileSync(path.join(home, "primary.json"), JSON.stringify({
    primary_id: NODE_ID,
    primary_name: "Sync test hub",
    authority_sha256: createHash("sha256").update(new X509Certificate(ca).raw).digest("hex"),
  }), { mode: 0o600 });
}

describe.skipIf(!ragon)("the sync host against the real hub", () => {
  const cleanups: (() => void | Promise<void>)[] = [];
  const saved: Record<string, string | undefined> = {};
  const ENV_KEYS = [
    "HOME",
    "USERPROFILE",
    "CODEX_HOME",
    "RAGON_BIN",
    "RAGON_APP_AUDIT",
    "DREAMFERENCE_VLLM_HOST",
    "DREAMFERENCE_RAGON_DOCS",
    "DREAMFERENCE_RAGON_AIRGAPPED",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_RAGON_NODE",
    "RAGON_NODE_DIR",
    "RAGON_ACCOUNTS_URL",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "ProgramData",
  ];
  afterEach(async () => {
    for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
    for (const [name, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    for (const key of Object.keys(saved)) delete saved[key];
  });

  async function startWeb(env: NodeJS.ProcessEnv, port: number): Promise<void> {
    const web = spawn(ragon as string, ["web", SERVE, "--port", String(port), "--accounts-port", new URL(env.DREAMFERENCE_VLLM_HOST!).port], { env, stdio: ["ignore", "pipe", "pipe"] });
    const closed = new Promise<void>((resolve) => web.once("close", () => resolve()));
    cleanups.push(async () => {
      web.kill();
      await closed;
    });
    await new Promise<void>((resolve, reject) => {
      let seen = "";
      const timer = setTimeout(() => reject(new Error(`ragon web serve did not start: ${seen.slice(-300)}`)), 30_000);
      const on = (chunk: unknown) => {
        seen += String(chunk);
        if (seen.includes("Ragon web server on")) {
          clearTimeout(timer);
          resolve();
        }
      };
      web.stdout?.on("data", on);
      web.stderr?.on("data", on);
      web.once("close", (code) => {
        clearTimeout(timer);
        reject(new Error(`ragon web serve exited (${String(code)}): ${seen.slice(-300)}`));
      });
      web.once("error", (error) => {
        clearTimeout(timer);
        reject(error);
      });
    });
  }

  async function rig(secretForHost?: string) {
    const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-sync-real-")));
    cleanups.push(() => fs.rmSync(root, { recursive: true, force: true }));
    const { ca: hubCa, tls } = makeHubAuthority(path.join(root, "node"));
    const mock = await startMockModel(tls, hubCa);
    cleanups.push(() => mock.close());
    const bin = path.join(root, "bin");
    fs.mkdirSync(bin);
    const systemctlCalls = path.join(root, "systemctl-called");
    fs.writeFileSync(path.join(bin, "systemctl"), '#!/bin/sh\nprintf "%s\n" "$*" >> "$SYNC_TEST_SYSTEMCTL_CALLS"\nexit 1\n', { mode: 0o700 });
    const projectDir = path.join(root, "project");
    fs.mkdirSync(projectDir);
    const port = await freePort();
    const base = `http://127.0.0.1:${port}`;
    const pairedHub = `https://127.0.0.1:${port}`;
    function deviceEnv(name: string): NodeJS.ProcessEnv {
      const home = path.join(root, name);
      const codexHome = path.join(home, ".ragon");
      fs.mkdirSync(codexHome, { recursive: true });
      const env = { ...process.env };
      for (const key of ENV_KEYS) delete env[key];
      Object.assign(env, {
        HOME: home,
        USERPROFILE: home,
        CODEX_HOME: codexHome,
        XDG_CONFIG_HOME: path.join(home, ".config"),
        XDG_DATA_HOME: path.join(home, ".local/share"),
        XDG_STATE_HOME: path.join(home, ".local/state"),
        XDG_CACHE_HOME: path.join(home, ".cache"),
        RAGON_BIN: ragon as string,
        DREAMFERENCE_VLLM_HOST: mock.url,
        DREAMFERENCE_RAGON_DOCS: "0",
        PATH: [bin, process.env.PATH].filter(Boolean).join(path.delimiter),
        SYNC_TEST_SYSTEMCTL_CALLS: systemctlCalls,
      });
      return env;
    }

    const nodeEnv = deviceEnv("node");
    const nodeConfig = path.join(nodeEnv.HOME!, ".config", "dreamference");
    fs.mkdirSync(nodeConfig, { recursive: true });
    fs.writeFileSync(path.join(nodeConfig, "node-id"), `${NODE_ID}\n`);
    const runCli = (env: NodeJS.ProcessEnv, args: string[]) => spawnSync(ragon as string, args, {
      env, cwd: root, encoding: "utf8", timeout: 15_000, stdio: ["ignore", "pipe", "pipe"],
    });
    const run = (env: NodeJS.ProcessEnv, ...args: string[]) => {
      const result = runCli(env, args);
      if (result.status !== 0) {
        const reason = result.error?.name ?? result.signal ?? result.status;
        throw new Error(`ragon ${args.slice(0, 2).join(" ")} failed (${reason})`);
      }
      return result.stdout;
    };

    run(nodeEnv, "sync", "enable", "--no-unit", "--port", String(port));
    expect(fs.existsSync(path.join(nodeEnv.HOME!, ".config/systemd/user/ragon-sync.service"))).toBe(false);
    expect(fs.existsSync(systemctlCalls)).toBe(false);

    const state = nodeEnv.CODEX_HOME!;
    const localDevice = parseToml(fs.readFileSync(path.join(state, "sync/device.toml"), "utf8"));
    expect(Object.keys(localDevice).sort()).toEqual(["device", "local", "name", "port", "secret"]);
    expect(localDevice.local).toBe(true);
    expect(localDevice.port).toBe(port);
    if (typeof localDevice.secret !== "string") throw new Error("sync device secret is missing");
    const hubConfig = JSON.parse(fs.readFileSync(path.join(state, "sync/hub/hub.json"), "utf8"));
    expect(hubConfig).toEqual({ enabled: true, changed: expect.any(Number) });
    const registered = JSON.parse(fs.readFileSync(path.join(state, "web/devices.json"), "utf8"));
    expect(registered).toHaveLength(1);
    expect(Object.keys(registered[0]).sort()).toEqual(["created", "id", "kind", "last_used", "name", "scope", "token_sha256"]);
    expect(registered[0].id).toBe(localDevice.device);
    expect(registered[0].name).toBe(localDevice.name);
    expect(registered[0].kind).toBe("sync");
    expect(registered[0].scope).toBe("control");
    expect(registered[0].token_sha256 === createHash("sha256").update(localDevice.secret).digest("hex")).toBe(true);

    const syncStatus = JSON.parse(run(nodeEnv, "sync", "status", "--json"));
    expect(syncStatus.hub).toMatchObject({ enabled: true, devices: 1 });
    expect(syncStatus.device).toEqual({ device: localDevice.device, name: localDevice.name, local: true, port });
    expect(syncStatus.agent.running).toBe(false);

    await startWeb(nodeEnv, port);
    const pair = (env: NodeJS.ProcessEnv, name: string) => {
      const code = run(nodeEnv, "web", "pair").match(/type this code: (\d{4} \d{4})/)?.[1];
      if (!code) throw new Error("ragon web pair did not issue a sync pairing code");
      const args = ["sync", "enable", "--no-unit", "--port", String(port), "--name", name, "--code", code];
      const unsigned = runCli(env, args);
      expect(unsigned.status).toBe(1);
      expect(unsigned.stderr.includes("sign in to your primary")).toBe(true);
      expect(fs.existsSync(path.join(env.CODEX_HOME!, "sync", "device.toml"))).toBe(false);
      bindPrimary(env.CODEX_HOME!, hubCa);
      run(env, ...args);
      run(env, "sync", "agent", "--once");
      const config = readConfig(env);
      if (!config || config.hub !== pairedHub) throw new Error("SyncHost could not read the CLI's pairing and agent-status files");
      return config;
    };
    const desktopEnv = deviceEnv("desktop");
    fs.writeFileSync(path.join(desktopEnv.CODEX_HOME!, "config.toml"), "[features]\ncode_mode = false\n");
    const { device, secret } = pair(desktopEnv, "desktop");
    const phone = pair(deviceEnv("paired-client"), "paired-client");
    expect(phone.device).not.toBe(device);

    if (secretForHost !== undefined) {
      const file = path.join(desktopEnv.CODEX_HOME!, "sync", "device.toml");
      const config = fs.readFileSync(file, "utf8");
      fs.writeFileSync(file, config.replace(secret, secretForHost));
    }
    for (const name of ENV_KEYS) {
      saved[name] = process.env[name];
      const value = desktopEnv[name];
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }

    const delivered: ForView[] = [];
    const server = new AppServer(null, { deliver: (message) => delivered.push(message), busyChanged: () => {} });
    server.start();
    cleanups.push(() => server.stop());
    // As the window asks it (App.tsx): without the capability the server's requests do not come whole.
    await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" }, capabilities: { experimentalApi: true } } });
    const initialized = await until(async () =>
      delivered.some((message) => {
        if (message.channel !== "work://message") return false;
        const reply = message.payload as { id?: unknown; result?: unknown } | null;
        return reply?.id === 1 && reply.result !== undefined;
      }),
    );
    expect(initialized, "real ragon app-server never answered initialize").toBe(true);
    await server.send({ method: "initialized" });

    const hostOptions = { env: { ...process.env }, waitSeconds: 1, batchMs: 20, refreshMs: 300, configMs: 50, backoffMs: 50, backoffMaxMs: 200, idleMs: 20, requestMs: 5000 };
    const host = new SyncHost(server, hostOptions);
    cleanups.push(() => host.stop());
    const status = async (bearer: string) => {
      const response = await fetch(`${base}/api/sync/status`, { headers: { Authorization: `Bearer ${bearer}` } });
      return { code: response.status, body: response.ok ? ((await response.json()) as { devices: { id: string; online: boolean; last_seen: number }[] }) : null };
    };
    const clientFetch = (bearer: string, input: string, init?: RequestInit) => {
      const headers = new Headers(init?.headers);
      headers.set("Authorization", `Bearer ${bearer}`);
      headers.set("Origin", base);
      return fetch(`${base}${input}`, { ...init, headers, signal: init?.signal ?? AbortSignal.timeout(3_000) });
    };
    const postHost = async (hostId: string, holding: string[]) => {
      const response = await clientFetch(secret, "/api/sync/host", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ host: hostId, kind: "desktop", holding }),
      });
      expect(response.status).toBe(200);
      return response.json();
    };
    return {
      host, hostOptions, server, device, secret, status, postHost, projectDir, delivered, mock,
      syncOnce: () => run(desktopEnv, "sync", "agent", "--once"),
      phone: hub((input, init) => clientFetch(phone.secret, input, init)),
    };
  }

  // bug #4716: the installed Mac node service affects the paired client fixture.
  it.fails("is accepted by the real hub: the device is online there, and no post has failed", async () => {
    const { host, device: desktopId, secret, status } = await rig();
    expect((await status(secret)).body?.devices.find((device) => device.id === desktopId)?.online).toBe(false);
    host.start();
    expect(host.active).toBe(true);
    const online = await until(async () => (await status(secret)).body?.devices.find((device) => device.id === desktopId)?.online === true);
    expect(online, "the hub never saw the host's post").toBe(true);
    expect(host.currentBackoff).toBe(0);
    // Posts keep coming: the long-poll is answered and renewed, so the hub's last-seen moves on.
    const first = (await status(secret)).body?.devices.find((device) => device.id === desktopId)?.last_seen ?? 0;
    expect(await until(async () => ((await status(secret)).body?.devices.find((device) => device.id === desktopId)?.last_seen ?? 0) > first, 10_000)).toBe(true);
  }, 90_000);

  // bug #4716: the installed Mac node service affects the paired client fixture.
  it.fails("is refused by the real hub without the device's own credential: it stays offline and backs off", async () => {
    const { host, device: desktopId, secret, status } = await rig("0".repeat(64));
    host.start();
    expect(await until(async () => host.currentBackoff > 0, 15_000)).toBe(true);
    expect((await status(secret)).body?.devices.find((device) => device.id === desktopId)?.online).toBe(false);
  }, 90_000);

  // bug #4716: the installed Mac node service affects the paired client fixture.
  it.fails("routes the paired client’s turn and approval to the desktop that holds the thread", async () => {
    const { host: host1, hostOptions, server, device: desktopId, secret, status, phone, postHost, projectDir, syncOnce, delivered, mock } = await rig();
    host1.start();
    expect(await until(async () => (await status(secret)).body?.devices.find((d) => d.id === desktopId)?.online === true)).toBe(true);

    // Start a real thread on the desktop's AppServer and materialize its rollout with one warmup turn.
    await server.send({
      id: 2,
      method: "thread/start",
      params: { cwd: projectDir, sandbox: "workspace-write", approvalPolicy: "on-request" },
    });
    expect(
      await until(async () =>
        delivered.some((m) => m.channel === "work://message" && typeof m.payload === "object" && m.payload !== null && (m.payload as { id?: unknown }).id === 2),
      ),
    ).toBe(true);
    const startReply = delivered.find(
      (m) => m.channel === "work://message" && typeof m.payload === "object" && m.payload !== null && (m.payload as { id?: unknown }).id === 2,
    )?.payload as { result?: { thread?: { id?: string } } } | undefined;
    const threadId = startReply?.result?.thread?.id ?? "";
    expect(threadId.length).toBeGreaterThan(0);

    await server.send({
      id: 3,
      method: "turn/start",
      params: { threadId, input: [{ type: "text", text: "hello", text_elements: [] }] },
    });
    expect(
      await until(async () =>
        delivered.some(
          (m) =>
            m.channel === "work://message" &&
            typeof m.payload === "object" &&
            m.payload !== null &&
            (m.payload as { method?: unknown; params?: { threadId?: unknown } }).method === "turn/completed" &&
            (m.payload as { params?: { threadId?: unknown } }).params?.threadId === threadId,
        ),
      ),
    ).toBe(true);

    // Upload the real rollout written by `ragon app-server` using `ragon sync agent --once`.
    syncOnce();

    // A competing desktop holder speaks the hub's public protocol with the original field name.
    // Keep it registered while the real Desktop host reconnects to the already-loaded thread.
    host1.stop();
    expect(await postHost("other-holder", [threadId])).toEqual({ commands: [] });

    expect((await phone.threads()).threads.find((thread) => thread.thread === threadId)?.owner).toBe(desktopId);
    const mark = delivered.length;
    const sent = await phone.command(sendAsk(threadId, "needs-approval from phone"));
    // A host with no claim must leave the command queued. A hub-side holding rename fails here.
    expect(await postHost("unloaded-desktop", []), "the hub ignored the competing host's holding claim").toEqual({ commands: [] });
    expect((await phone.commandState(sent.id)).state).toBe("queued");
    const host2 = new SyncHost(server, hostOptions);
    cleanups.push(() => host2.stop());
    host2.start();

    // The real host can take the queued command only if it sends its own holding claim.
    const doneSend = await awaitCommand(phone, sent, () => {}, {
      signal: AbortSignal.timeout(10_000),
      sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(ms, 50))),
    });
    expect(doneSend.state, `the real Desktop host did not claim holding for the queued turn (thread/loaded/list 'data'): ${JSON.stringify(doneSend)}`).toBe("done");

    // The phone-started turn shows on the desktop window AND streams its waiting approval to the phone.
    expect(
      await until(async () =>
        delivered.slice(mark).some(
          (m) =>
            m.channel === "work://message" &&
            typeof m.payload === "object" &&
            m.payload !== null &&
            (m.payload as { method?: unknown; params?: { threadId?: unknown } }).method === "turn/started" &&
            (m.payload as { params?: { threadId?: unknown } }).params?.threadId === threadId,
        ),
      ),
    ).toBe(true);
    expect(
      await until(async () =>
        delivered.slice(mark).some(
          (m) =>
            m.channel === "work://message" &&
            typeof m.payload === "object" &&
            m.payload !== null &&
            (m.payload as { method?: unknown; params?: { threadId?: unknown } }).method === "item/commandExecution/requestApproval" &&
            (m.payload as { params?: { threadId?: unknown } }).params?.threadId === threadId,
        ),
      ),
    ).toBe(true);

    let live = await phone.live(threadId, 0, 1);
    expect(
      await until(async () => {
        live = await phone.live(threadId, 0, 1);
        return live.pending.length > 0;
      }),
    ).toBe(true);
    expect(live.running).toBe(true);
    expect(live.pending[0].method).toBe("item/commandExecution/requestApproval");
    const waitingView = foldLive(emptyLive([]), live.events);
    expect(live.whole).toEqual([live.pending[0].id]);
    expect(approvalOf(live.pending[0], waitingView, true)).toMatchObject({ kind: "command", command: expect.stringContaining(APPROVAL_COMMAND), accept: true });

    // Answer the approval from the paired phone; the approval reaches the real app-server and MockModel.
    const approvalFile = path.join(projectDir, APPROVAL_FILE);
    expect(fs.existsSync(approvalFile)).toBe(false);
    const approved = await phone.command(approveAsk(threadId, live.pending[0], "accept", seenIn(live.pending[0], waitingView)));
    const doneApprove = await awaitCommand(phone, approved, () => {}, {
      signal: AbortSignal.timeout(10_000),
      sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(ms, 50))),
    });
    expect(doneApprove.state).toBe("done");

    expect(
      await until(async () =>
        delivered.slice(mark).some(
          (m) =>
            m.channel === "work://message" &&
            typeof m.payload === "object" &&
            m.payload !== null &&
            (m.payload as { method?: unknown; params?: { threadId?: unknown } }).method === "turn/completed" &&
            (m.payload as { params?: { threadId?: unknown } }).params?.threadId === threadId,
        ),
      ),
    ).toBe(true);
    expect(
      delivered.slice(mark).some(
        (m) =>
          m.channel === "work://message" &&
          typeof m.payload === "object" &&
          m.payload !== null &&
          (m.payload as { method?: unknown }).method === "serverRequest/resolved",
      ),
    ).toBe(true);

    let finishedLive = await phone.live(threadId, 0, 1);
    expect(
      await until(async () => {
        finishedLive = await phone.live(threadId, 0, 1);
        return !finishedLive.running && JSON.stringify(finishedLive.events).includes("desktop turn finished after phone approval");
      }),
    ).toBe(true);
    expect(finishedLive.pending).toEqual([]);
    const finalView = foldLive(emptyLive([]), finishedLive.events);
    expect(finalView.turns.flatMap((t) => t.items.map((i) => i.text)).join("\n")).toContain("desktop turn finished after phone approval");

    expect(mock.requests.some((r) => JSON.stringify(r).includes("needs-approval from phone"))).toBe(true);
    expect(fs.existsSync(approvalFile)).toBe(true);
  }, 90_000);
});
