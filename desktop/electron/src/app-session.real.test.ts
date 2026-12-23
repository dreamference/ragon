// The app's session against the REAL `ragon web` of a node with accounts on, its default: a home
// where nobody is signed in gets none, and nothing is written past the refusal.
// Skipped where there is no `ragon` (RAGON_REAL_BIN or PATH), unless RAGON_REQUIRE_REAL=1.

import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { automationsRequest, closeLocalWebSession, localWebSession } from "./automations";
import { realRagon } from "./real-ragon";

const ragon = realRagon();
// See automations.real.test.ts.
const SERVE = "serve";
const BODY = { kind: "cron", name: "Refused", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [os.tmpdir()] };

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

// The scheduler is Linux's: elsewhere the app keeps its automations itself.
describe.skipIf(!ragon || process.platform !== "linux")("the app's session with the real ragon web", () => {
  let server: ChildProcess | null = null;
  let home = "";
  afterEach(() => {
    closeLocalWebSession();
    server?.kill();
    fs.rmSync(home, { recursive: true, force: true });
  });

  async function serve(accounts: string): Promise<string> {
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-real-")));
    const codexHome = path.join(home, ".ragon");
    fs.mkdirSync(codexHome);
    const env = { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: codexHome, DREAMFERENCE_ACCOUNTS_ENABLED: accounts };
    const started = spawn(ragon as string, ["web", SERVE, "--port", String(await freePort())], { env, stdio: ["ignore", "pipe", "pipe"] });
    server = started;
    let seen = "";
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`ragon web serve did not start: ${seen.slice(-300)}`)), 30_000);
      const on = (chunk: unknown) => {
        seen += String(chunk);
        if (seen.includes("Ragon web server on")) {
          clearTimeout(timer);
          resolve();
        }
      };
      started.stdout.on("data", on);
      started.stderr.on("data", on);
      started.on("exit", () => reject(new Error(`ragon web serve exited: ${seen.slice(-300)}`)));
    });
    return codexHome;
  }

  it("is refused where accounts are on, the default, and nobody is signed in", async () => {
    const codexHome = await serve("");
    await expect(localWebSession(codexHome)).rejects.toThrow(/Sign in to the app with the account/);
    await expect(automationsRequest(codexHome, home, "POST", "/api/automations", BODY)).rejects.toThrow(/Sign in to the app/);
    expect(fs.existsSync(path.join(codexHome, "automations")) ? fs.readdirSync(path.join(codexHome, "automations")) : []).toEqual([]);
  }, 90_000);

  it("is given where the node has accounts off, and ends with the connection the app holds", async () => {
    const codexHome = await serve("0");
    const session = await localWebSession(codexHome);
    if (!session) throw new Error("no session");
    const list = () => fetch(`http://127.0.0.1:${session.port}/api/automations`, { headers: { Cookie: session.cookie } }).then((res) => res.status);
    expect(await list()).toBe(200);
    closeLocalWebSession();
    await expect.poll(list, { timeout: 10_000 }).toBe(401);
  }, 90_000);
});
