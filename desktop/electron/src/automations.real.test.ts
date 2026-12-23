// Row 109 of the fake-tests audit: the Automations bridge against the REAL `ragon web` and the REAL
// `ragon automations`. `automations.test.ts` runs the bridge against a Node `http` server it wrote.
//  - With a real `ragon web serve` running, `automationsRequest` must be answered by it: the login
//    code the bridge writes (`web/logins/<sha256>`) is redeemed by the server's own reader, the
//    session cookie works, and the automation is created by the web's scheduler store (owner
//    "local"); a bridge that falls back silently would answer as this machine's own name instead.
//  - A file the bridge writes itself (the local store, with no server) must be one the real
//    `ragon automations` accepts: valid, with its prompt and schedule intact after a PATCH that
//    rewrites the TOML in place (`patchTomlPreservingFormat`).
// Skipped where there is no `ragon` (RAGON_REAL_BIN or PATH), unless RAGON_REQUIRE_REAL=1.

import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { automationsRequest } from "./automations";
import { realRagon } from "./real-ragon";

const ragon = realRagon();
// The one subcommand a test starts (a real `ragon web` on a scratch home); the app's own sources start none (tests/test_desktop_work.py).
const SERVE = "serve";

const BODY = {
  id: "bridge-check",
  kind: "cron",
  name: "Bridge check",
  prompt: "Say hello.",
  status: "ACTIVE",
  rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
  cwds: [os.tmpdir()],
};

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

function homes(): { home: string; codexHome: string; env: NodeJS.ProcessEnv } {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auto-real-")));
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome);
  const env: NodeJS.ProcessEnv = { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: codexHome };
  delete env.DREAMFERENCE_RAGON_AIRGAPPED;
  return { home, codexHome, env };
}

/** The real launcher's JSON for `ragon automations <args>` in `env`'s Codex home. */
function automationsJson(env: NodeJS.ProcessEnv, ...args: string[]): any {
  const out = execFileSync(ragon as string, ["automations", ...args, "--json"], { env, encoding: "utf8", timeout: 30_000, stdio: ["ignore", "pipe", "ignore"] });
  return JSON.parse(out.slice(Math.min(...["{", "["].map((open) => (out.indexOf(open) < 0 ? out.length : out.indexOf(open))))));
}

describe.skipIf(!ragon)("the Automations bridge against the real ragon", () => {
  let server: ChildProcess | null = null;
  const cleanup: string[] = [];
  afterEach(() => {
    server?.kill();
    server = null;
    for (const dir of cleanup.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
  });

  async function serve(env: NodeJS.ProcessEnv, port: number): Promise<void> {
    server = spawn(ragon as string, ["web", SERVE, "--port", String(port)], { env, stdio: ["ignore", "pipe", "pipe"] });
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
      server?.stdout?.on("data", on);
      server?.stderr?.on("data", on);
      server?.on("exit", () => reject(new Error(`ragon web serve exited: ${seen.slice(-300)}`)));
    });
  }

  it("is answered by the real ragon web: its login code is redeemed and the automation is its own", async () => {
    const { home, codexHome, env } = homes();
    cleanup.push(home);
    await serve(env, await freePort());
    const created = (await automationsRequest(codexHome, home, "POST", "/api/automations", BODY)) as { automation: { owner: string; valid: boolean } };
    // The web scheduler's store answers as "local"; the bridge's own fallback names this machine.
    expect(created.automation.owner).toBe("local");
    expect(created.automation.valid).toBe(true);
    expect(fs.existsSync(path.join(codexHome, "automations", BODY.id, "automation.toml"))).toBe(true);
    // The one-time code was spent by the server, not left behind.
    const logins = path.join(codexHome, "web", "logins");
    expect(fs.existsSync(logins) ? fs.readdirSync(logins) : []).toEqual([]);
    const listed = (await automationsRequest(codexHome, home, "GET", "/api/automations")) as { automations: { id: string }[] };
    expect(listed.automations.map((entry) => entry.id)).toEqual([BODY.id]);
    // And what it wrote is what the real command reads.
    expect(automationsJson(env, "show", BODY.id)).toMatchObject({ id: BODY.id });
  }, 90_000);

  it("writes TOML the real `ragon automations` accepts, before and after an in-place edit", async () => {
    const { home, codexHome, env } = homes();
    cleanup.push(home);
    // No server: the bridge's local store. Its owner is this machine, not the web's "local".
    const created = (await automationsRequest(codexHome, home, "POST", "/api/automations", BODY)) as { automation: { owner: string } };
    expect(created.automation.owner).not.toBe("local");
    const first = automationsJson(env, "show", BODY.id);
    expect(JSON.stringify(first)).toContain("Say hello.");
    expect(JSON.stringify(first)).toContain("BYHOUR=9");
    const prompt = 'Review "quotes", a \\ backslash,\nthe second line, and ünïcode.';
    await automationsRequest(codexHome, home, "PATCH", `/api/automations/${BODY.id}`, { prompt, status: "PAUSED", rrule: "FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=7;BYMINUTE=30" });
    const second = JSON.stringify(automationsJson(env, "show", BODY.id));
    expect(second).toContain(JSON.stringify(prompt).slice(1, -1));
    expect(second).toContain("PAUSED");
    expect(second).toContain("BYDAY=MO,TH");
    const listed = automationsJson(env, "list");
    expect(JSON.stringify(listed)).not.toMatch(/invalid.*true|"valid":\s*false/);
  }, 90_000);
});
