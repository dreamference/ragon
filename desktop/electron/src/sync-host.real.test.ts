// Row 108 of the fake-tests audit: `SyncHost` against the REAL sync hub of `ragon web` (the Rust
// `sync_hub.rs`, enabled the way `ragon sync enable` leaves a node: `sync/device.toml`,
// `sync/hub/hub.json`, the device's credential in `web/devices.json`) and the REAL `ragon
// app-server` behind `AppServer`. `sync-host.test.ts` posts to a Node `http` server written for it.
// Here the hub's own parser and the hub's own credential check decide: a post the real hub does not
// accept (the path, the bearer, the JSON it deserialises) leaves the device offline in the hub's
// `/api/sync/status`. What this does NOT cover: a turn started from a paired phone and its
// approval round trip, which spend model tokens (a GPU box: the release check's QA run, see the report).
// The real `ragon sync enable` also installs a systemd user unit, which a test must never do, so its
// three files are written here in the shape it writes (checked against its output).
// Skipped where there is no `ragon` (RAGON_REAL_BIN or PATH), unless RAGON_REQUIRE_REAL=1.

import { spawn, type ChildProcess } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { startStub } from "../e2e/real-stub";
import type { ForView } from "./api";
import { realRagon } from "./real-ragon";
import { AppServer } from "./server";
import { SyncHost } from "./sync-host";

const ragon = realRagon();
// The one subcommand a test starts (a real `ragon web` on a scratch home); the app's own sources start none (tests/test_desktop_work.py).
const SERVE = "serve";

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

describe.skipIf(!ragon)("the sync host against the real hub", () => {
  const cleanups: (() => void)[] = [];
  const saved: Record<string, string | undefined> = {};
  afterEach(() => {
    for (const cleanup of cleanups.splice(0).reverse()) cleanup();
    for (const [name, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
  });

  async function rig(secretForHost?: string) {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-sync-real-")));
    cleanups.push(() => fs.rmSync(home, { recursive: true, force: true }));
    const codexHome = path.join(home, ".ragon");
    // `ragon app-server` starts only with a model server to talk to; no turn runs here, so a stand-in
    // answers for it and the test needs no node on the network.
    const node = await startStub("");
    cleanups.push(() => void node.close());
    const port = await freePort();
    const secret = crypto.randomBytes(32).toString("hex");
    for (const dir of ["sync/hub", "web"]) fs.mkdirSync(path.join(codexHome, dir), { recursive: true });
    fs.writeFileSync(path.join(codexHome, "sync", "device.toml"), `device = "dev1"\nname = "desktop"\nsecret = "${secretForHost ?? secret}"\nport = ${port}\nlocal = true\n`);
    fs.writeFileSync(path.join(codexHome, "sync", "hub", "hub.json"), JSON.stringify({ enabled: true, changed: 1 }));
    fs.writeFileSync(
      path.join(codexHome, "web", "devices.json"),
      JSON.stringify([{ id: "dev1", name: "desktop", token_sha256: crypto.createHash("sha256").update(secret).digest("hex"), created: 1, last_used: 1, kind: "sync", scope: "control" }]),
    );
    fs.writeFileSync(path.join(codexHome, "sync", "agent-status.json"), JSON.stringify({ hub: `http://127.0.0.1:${port}`, device: "dev1", pending: 0 }));
    const env: NodeJS.ProcessEnv = { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: codexHome };
    delete env.RAGON_APP_AUDIT;
    const web: ChildProcess = spawn(ragon as string, ["web", SERVE, "--port", String(port)], { env, stdio: ["ignore", "pipe", "pipe"] });
    cleanups.push(() => web.kill());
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
    });
    for (const name of ["HOME", "USERPROFILE", "CODEX_HOME", "RAGON_BIN", "RAGON_APP_AUDIT", "DREAMFERENCE_VLLM_HOST"]) saved[name] = process.env[name];
    Object.assign(process.env, { HOME: home, USERPROFILE: home, CODEX_HOME: codexHome, RAGON_BIN: ragon as string, DREAMFERENCE_VLLM_HOST: node.url });
    delete process.env.RAGON_APP_AUDIT;
    const delivered: ForView[] = [];
    const server = new AppServer(null, { deliver: (message) => delivered.push(message), busyChanged: () => {} });
    server.start();
    cleanups.push(() => server.stop());
    await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" } } });
    // The handshake is complete only once the app-server has answered `initialize`; then `initialized`.
    const answered = await until(async () => delivered.some((message) => (message.payload as { id?: unknown; result?: unknown })?.id === 1 && (message.payload as { result?: unknown }).result !== undefined), 30_000);
    expect(answered, "the app-server never answered initialize").toBe(true);
    await server.send({ method: "initialized" });
    const host = new SyncHost(server, { env: { ...process.env }, waitSeconds: 1, batchMs: 20, refreshMs: 300, configMs: 50, backoffMs: 50, backoffMaxMs: 200, idleMs: 20, requestMs: 3000 });
    cleanups.push(() => host.stop());
    const status = async (bearer: string) => {
      const response = await fetch(`http://127.0.0.1:${port}/api/sync/status`, { headers: { Authorization: `Bearer ${bearer}` } });
      return { code: response.status, body: response.ok ? ((await response.json()) as { devices: { id: string; online: boolean; last_seen: number }[] }) : null };
    };
    return { host, secret, status, delivered };
  }

  it("is accepted by the real hub: the device is online there, and no post has failed", async () => {
    const { host, secret, status } = await rig();
    expect((await status(secret)).body?.devices.find((device) => device.id === "dev1")?.online).toBe(false);
    host.start();
    expect(host.active).toBe(true);
    const online = await until(async () => (await status(secret)).body?.devices.find((device) => device.id === "dev1")?.online === true);
    expect(online, "the hub never saw the host's post").toBe(true);
    expect(host.currentBackoff).toBe(0);
    // Posts keep coming: the long-poll is answered and renewed, so the hub's last-seen moves on.
    const first = (await status(secret)).body?.devices.find((device) => device.id === "dev1")?.last_seen ?? 0;
    expect(await until(async () => ((await status(secret)).body?.devices.find((device) => device.id === "dev1")?.last_seen ?? 0) > first, 10_000)).toBe(true);
  }, 90_000);

  it("is refused by the real hub without the device's own credential: it stays offline and backs off", async () => {
    const { host, secret, status } = await rig("0".repeat(64));
    host.start();
    expect(await until(async () => host.currentBackoff > 0, 15_000)).toBe(true);
    expect((await status(secret)).body?.devices.find((device) => device.id === "dev1")?.online).toBe(false);
  }, 90_000);
});
