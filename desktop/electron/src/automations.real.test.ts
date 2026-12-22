// Tracker #27 (audit row 109 / 111): the Automations bridge against the REAL `ragon web` and the
// REAL `ragon automations` (`ragon_automations` store and parser). `automations.test.ts` runs the
// bridge against a Node `http` server it wrote.
//  - With a real `ragon web serve` running and its sibling `ragon-automation-run-one` executable,
//    `automationsRequest` must be answered by `ragon web` without falling back: `issueWebLoginCode`
//    (`web/logins/<sha256>`) is redeemed on `/login?code=…&bridge=1` by `auth::take_login_code`,
//    the session cookie works, the automation is created by the web scheduler's store (owner
//    "local", whereas local fallback would answer with this machine's hostname), and the running
//    scheduler loop wakes immediately on the create and edit, writing `scheduler.json` with a
//    computed `next_due_ms[id]` and advancing `last_tick_ms`.
//  - A file the bridge writes itself (the local store, with no server) must be one the real
//    `ragon automations` accepts (`valid: true`, `validation_error: null`), preserving comments,
//    key order, unknown `extra` keys, `sidecar`, multi-line prompt and schedule across an in-place
//    PATCH (`patchTomlPreservingFormat`).
// Skipped on non-Linux or where `ragon` / `ragon-automations` is absent, unless RAGON_REQUIRE_REAL=1.

import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { automationsRequest } from "./automations";
import { realRagon, requireReal } from "./real-ragon";

const ragon = realRagon();
// The one subcommand a test starts (a real `ragon web` on a scratch home); the app's own sources start none (tests/test_desktop_work.py).
const SERVE = "serve";

function resolveAutomationsSibling(launcher: string | null): string | null {
  if (!launcher || process.platform !== "linux") return null;
  const explicit = process.env.RAGON_AUTOMATIONS_BIN?.trim();
  if (explicit && fs.existsSync(explicit)) return explicit;
  let realLauncher = launcher;
  try {
    realLauncher = fs.realpathSync.native(launcher);
  } catch {
    // Keep launcher path as-is.
  }
  const beside = path.join(path.dirname(realLauncher), "ragon-automations");
  if (fs.existsSync(beside)) return beside;
  const home = process.env.HOME;
  if (home) {
    const installed = path.join(home, ".local/share/dreamference/ragon/bin/ragon-automations");
    if (fs.existsSync(installed)) return installed;
  }
  return null;
}

function resolveRunnerSibling(launcher: string | null): string | null {
  if (!launcher || process.platform !== "linux") return null;
  const explicit = process.env.RAGON_AUTOMATION_RUNNER_BIN?.trim();
  if (explicit && fs.existsSync(explicit)) return explicit;
  let realLauncher = launcher;
  try {
    realLauncher = fs.realpathSync.native(launcher);
  } catch {
    // Keep launcher path as-is.
  }
  const beside = path.join(path.dirname(realLauncher), "ragon-automation-run-one");
  if (fs.existsSync(beside)) return beside;
  const home = process.env.HOME;
  if (home) {
    const installed = path.join(home, ".local/share/dreamference/ragon/bin/ragon-automation-run-one");
    if (fs.existsSync(installed)) return installed;
  }
  return null;
}

const automationsCli = resolveAutomationsSibling(ragon);
if (process.platform === "linux" && requireReal() && (!ragon || !automationsCli)) {
  throw new Error("RAGON_REQUIRE_REAL=1 on Linux requires both `ragon` and `ragon-automations`");
}
const canRunReal = process.platform === "linux" && Boolean(ragon && automationsCli);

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

async function waitFor<T>(probe: () => T | null, label: string, timeoutMs = 15_000): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const hit = probe();
    if (hit !== null) return hit;
    await new Promise((resolve) => setTimeout(resolve, 40));
  }
  throw new Error(`timed out waiting for ${label}`);
}

interface ScratchEnv {
  home: string;
  codexHome: string;
  launcher: string;
  env: NodeJS.ProcessEnv;
}

function homes(): ScratchEnv {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auto-real-")));
  const codexHome = path.join(home, ".ragon");
  const binDir = path.join(home, "bin");
  fs.mkdirSync(codexHome, { recursive: true });
  fs.mkdirSync(binDir, { recursive: true });

  // Stage a scratch bin dir where `ragon` is a real file (or hardlink/copy, not a symlink back to a
  // directory without siblings) alongside `ragon-automations` and an executable
  // `ragon-automation-run-one` so `ragon web serve`'s gated scheduler starts immediately.
  const srcRagon = fs.realpathSync.native(ragon as string);
  const stagedRagon = path.join(binDir, "ragon");
  try {
    fs.linkSync(srcRagon, stagedRagon);
  } catch {
    fs.copyFileSync(srcRagon, stagedRagon);
    fs.chmodSync(stagedRagon, 0o755);
  }
  const stagedCli = path.join(binDir, "ragon-automations");
  const srcCli = fs.realpathSync.native(automationsCli as string);
  try {
    fs.linkSync(srcCli, stagedCli);
  } catch {
    fs.copyFileSync(srcCli, stagedCli);
    fs.chmodSync(stagedCli, 0o755);
  }
  const stagedRunner = path.join(binDir, "ragon-automation-run-one");
  const realRunner = resolveRunnerSibling(ragon);
  if (realRunner) {
    const srcRunner = fs.realpathSync.native(realRunner);
    try {
      fs.linkSync(srcRunner, stagedRunner);
    } catch {
      fs.copyFileSync(srcRunner, stagedRunner);
      fs.chmodSync(stagedRunner, 0o755);
    }
  } else {
    fs.writeFileSync(stagedRunner, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  }

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: home,
    USERPROFILE: home,
    CODEX_HOME: codexHome,
    RAGON_AUTOMATIONS_BIN: stagedCli,
  };
  for (const unset of [
    "DREAMFERENCE_RAGON_AIRGAPPED",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_RAGON_NODE",
    "RAGON_AUTOMATIONS_NODE",
    "RAGON_AUTOMATIONS_API_URL",
    "RAGON_AUTOMATIONS_COOKIE",
  ]) {
    delete env[unset];
  }
  return { home, codexHome, launcher: stagedRagon, env };
}

/** The real launcher's JSON for `ragon automations <args>` in `scratch`'s Codex home. */
function automationsJson(scratch: ScratchEnv, ...args: string[]): Record<string, any> {
  const out = execFileSync(scratch.launcher, ["automations", ...args, "--json"], {
    env: scratch.env,
    encoding: "utf8",
    timeout: 30_000,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const start = Math.min(...["{", "["].map((open) => (out.indexOf(open) < 0 ? out.length : out.indexOf(open))));
  return JSON.parse(out.slice(start)) as Record<string, any>;
}

describe.skipIf(!canRunReal)("the Automations bridge against the real ragon", () => {
  let server: ChildProcess | null = null;
  const cleanup: string[] = [];
  afterEach(async () => {
    if (server) {
      const child = server;
      server = null;
      await new Promise<void>((resolve) => {
        const killTimer = setTimeout(() => {
          try {
            child.kill("SIGKILL");
          } catch {
            // Exited.
          }
          resolve();
        }, 5_000);
        child.once("exit", () => {
          clearTimeout(killTimer);
          resolve();
        });
        try {
          child.kill("SIGTERM");
        } catch {
          clearTimeout(killTimer);
          resolve();
        }
      });
    }
    for (const dir of cleanup.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
  });

  async function serve(scratch: ScratchEnv, port: number): Promise<void> {
    server = spawn(scratch.launcher, ["web", SERVE, "--port", String(port)], {
      env: scratch.env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let seen = "";
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`ragon web serve did not start: ${seen.slice(-400)}`)), 30_000);
      const on = (chunk: unknown) => {
        seen += String(chunk);
        if (seen.includes("Ragon web server on")) {
          clearTimeout(timer);
          resolve();
        }
      };
      server?.stdout?.on("data", on);
      server?.stderr?.on("data", on);
      server?.on("exit", () => {
        clearTimeout(timer);
        reject(new Error(`ragon web serve exited: ${seen.slice(-400)}`));
      });
    });
  }

  function readSchedulerState(codexHome: string): { last_tick_ms?: number; next_due_ms?: Record<string, number | null> } | null {
    const file = path.join(codexHome, "ragon-automations", "scheduler.json");
    if (!fs.existsSync(file)) return null;
    try {
      return JSON.parse(fs.readFileSync(file, "utf8")) as {
        last_tick_ms?: number;
        next_due_ms?: Record<string, number | null>;
      };
    } catch {
      return null;
    }
  }

  it("redeems issueWebLoginCode against real ragon web and wakes its running scheduler without fallback", async () => {
    const scratch = homes();
    const { home, codexHome } = scratch;
    cleanup.push(home);
    await serve(scratch, await freePort());

    // Wait for the gated scheduler inside `ragon web serve` to record its initial tick.
    const initialSched = await waitFor(() => {
      const s = readSchedulerState(codexHome);
      return typeof s?.last_tick_ms === "number" ? s : null;
    }, "initial ragon web scheduler tick");
    const initialTickMs = initialSched.last_tick_ms as number;

    const created = (await automationsRequest(codexHome, home, "POST", "/api/automations", BODY)) as {
      automation: { owner: string; valid: boolean; sidecar: { node?: string } };
    };
    // `ragon web`'s scheduler store answers with owner "local" (HostMachine::machine_name without node-id);
    // local fallback in `automations.ts` uses `os.hostname()`, and would never wake the scheduler loop.
    expect(created.automation.owner).toBe("local");
    expect(created.automation.sidecar.node).toBe("local");
    expect(created.automation.valid).toBe(true);
    expect(fs.existsSync(path.join(codexHome, "automations", BODY.id, "automation.toml"))).toBe(true);

    // The one-time code in `web/logins/<sha256>` was redeemed and removed by `auth::take_login_code`.
    const logins = path.join(codexHome, "web", "logins");
    expect(fs.existsSync(logins) ? fs.readdirSync(logins) : []).toEqual([]);

    // Proves the scheduler wake path fired: `(self.wake)()` woke the loop immediately (rather than
    // sleeping 60 s or silently falling back to local disk writes) and computed `next_due_ms`.
    const wokenCreate = await waitFor(() => {
      const s = readSchedulerState(codexHome);
      const due = s?.next_due_ms?.[BODY.id];
      return typeof s?.last_tick_ms === "number" && s.last_tick_ms >= initialTickMs && typeof due === "number" && due > 0
        ? s
        : null;
    }, "scheduler wake and next_due_ms after POST");
    const afterCreateTick = wokenCreate.last_tick_ms as number;

    // Wait briefly so wall clock advances, then PATCH to PAUSED through `ragon web` and verify the
    // scheduler wakes again, advancing `last_tick_ms` and clearing `next_due_ms[id]` to `null`.
    await new Promise((resolve) => setTimeout(resolve, 25));
    const patched = (await automationsRequest(codexHome, home, "PATCH", `/api/automations/${BODY.id}`, {
      status: "PAUSED",
    })) as { automation: { owner: string; file: { status: string } } };
    expect(patched.automation.owner).toBe("local");
    expect(patched.automation.file.status).toBe("PAUSED");

    await waitFor(() => {
      const s = readSchedulerState(codexHome);
      return typeof s?.last_tick_ms === "number" &&
        s.last_tick_ms > afterCreateTick &&
        s.next_due_ms !== undefined &&
        Object.prototype.hasOwnProperty.call(s.next_due_ms, BODY.id) &&
        s.next_due_ms[BODY.id] === null
        ? s
        : null;
    }, "scheduler wake clearing next_due_ms after PAUSED PATCH");

    const listed = (await automationsRequest(codexHome, home, "GET", "/api/automations")) as {
      machine: string;
      automations: { id: string; owner: string }[];
    };
    expect(listed.machine).toBe("local");
    expect(listed.automations.map((entry) => ({ id: entry.id, owner: entry.owner }))).toEqual([
      { id: BODY.id, owner: "local" },
    ]);

    // And what `ragon web` wrote is parsed cleanly by the real `ragon automations` CLI (`ragon_automations`).
    const shown = automationsJson(scratch, "show", BODY.id);
    expect(shown).toMatchObject({
      id: BODY.id,
      valid: true,
      validation_error: null,
      file: { id: BODY.id, status: "PAUSED" },
    });
  }, 90_000);

  it("writes and in-place-patches TOML that real `ragon automations` parses cleanly", async () => {
    const scratch = homes();
    const { home, codexHome } = scratch;
    cleanup.push(home);

    // No server running: exercises `localAutomationsRequest` create + `patchTomlPreservingFormat`.
    const created = (await automationsRequest(codexHome, home, "POST", "/api/automations", {
      ...BODY,
      model: "custom/local-model",
      reasoning_effort: "high",
      extra: { execution_environment: "worktree", upstream_extra: "kept-value" },
      sidecar: { run_in: "worktree", catch_up: "once", catch_up_hours: 12, notify: "findings", max_minutes: 45 },
    })) as { automation: { owner: string; valid: boolean } };
    expect(created.automation.valid).toBe(true);

    const tomlPath = path.join(codexHome, "automations", BODY.id, "automation.toml");
    // Prepend a format-preservation comment as upstream/user edits do, then PATCH via the bridge.
    fs.writeFileSync(tomlPath, `# Kept comment header\n${fs.readFileSync(tomlPath, "utf8")}`);

    const first = automationsJson(scratch, "show", BODY.id);
    expect(first).toMatchObject({
      id: BODY.id,
      valid: true,
      validation_error: null,
      file: {
        id: BODY.id,
        kind: "cron",
        name: "Bridge check",
        prompt: "Say hello.",
        status: "ACTIVE",
        rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        model: "custom/local-model",
        reasoning_effort: "high",
        extra: { execution_environment: "worktree", upstream_extra: "kept-value" },
      },
      sidecar: {
        run_in: "worktree",
        catch_up: "once",
        catch_up_hours: 12,
        notify: "findings",
        max_minutes: 45,
      },
    });
    expect(Array.isArray(first.next_occurrences_ms) && first.next_occurrences_ms.length).toBe(5);

    const prompt = 'Review "quotes", a \\ backslash,\nthe second line, [table_like] = 1, and ünïcode.';
    await automationsRequest(codexHome, home, "PATCH", `/api/automations/${BODY.id}`, {
      name: "Bridge check edited",
      prompt,
      status: "PAUSED",
      rrule: "FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=7;BYMINUTE=30",
      cwds: [os.tmpdir(), home],
      sidecar: { notify: "always", max_minutes: 20 },
    });

    const rawAfterPatch = fs.readFileSync(tomlPath, "utf8");
    expect(rawAfterPatch.startsWith("# Kept comment header\n")).toBe(true);

    const second = automationsJson(scratch, "show", BODY.id);
    expect(second).toMatchObject({
      id: BODY.id,
      valid: true,
      validation_error: null,
      file: {
        id: BODY.id,
        name: "Bridge check edited",
        prompt,
        status: "PAUSED",
        rrule: "RRULE:FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=7;BYMINUTE=30",
        cwds: [os.tmpdir(), home],
        model: "custom/local-model",
        reasoning_effort: "high",
        extra: { execution_environment: "worktree", upstream_extra: "kept-value" },
      },
      sidecar: {
        run_in: "worktree",
        catch_up: "once",
        catch_up_hours: 12,
        notify: "always",
        max_minutes: 20,
      },
    });

    const listed = automationsJson(scratch, "list");
    const items = Array.isArray(listed) ? listed : (listed.automations as Record<string, any>[]);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ id: BODY.id, valid: true, validation_error: null });
  }, 90_000);
});
