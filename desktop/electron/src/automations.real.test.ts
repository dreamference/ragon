// Tracker #27 (audit row 109 / 111): the Automations bridge against the REAL `ragon web` and the
// REAL `ragon automations` (`ragon_automations` store and parser). `automations.test.ts` runs the
// bridge against a Node `http` server it wrote.
//  - With a real `ragon web serve` running and its sibling `ragon-automation-run-one` executable,
//    `automationsRequest` must be answered by `ragon web` without falling back: `issueWebLoginCode`
//    (`web/app-logins/<sha256>`) is redeemed on `/login?code=…` with the app's header by `auth::take_app_code`,
//    the session cookie works, the automation is created by the web scheduler's store, and the running
//    scheduler loop wakes immediately on the create and edit, writing `scheduler.json` with a
//    computed `next_due_ms[id]` and advancing `last_tick_ms`.
//  - A file the bridge writes itself (the local store, with no server) must be one the real
//    `ragon automations` accepts (`valid: true`, `validation_error: null`), preserving comments,
//    unknown `extra` keys, `sidecar`, multi-line prompt and schedule across an in-place
//    PATCH (`patchTomlPreservingFormat`).
// Skipped where any required binary is absent, unless RAGON_REQUIRE_REAL=1. The last
// tests need no binary: where no `ragon web` runs on a Mac or on Windows, the bridge refuses a new
// automation (tracker #1296). They name the platform, so they run on every one.

import { execFileSync, spawn, spawnSync, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { automationsRequest, closeLocalWebSession, machineRequirements, nothingRunsHere } from "./automations";
import { realRagon, requireReal } from "./real-ragon";

const ragon = realRagon();
// The one subcommand a test starts (a real `ragon web` on a scratch home); the app's own sources start none (tests/test_desktop_work.py).
const SERVE = "serve";

function executableSibling(envName: string, name: string): string | null {
  if (!ragon || process.platform !== "linux") return null;
  try {
    const binary = process.env[envName]?.trim() ||
      path.join(path.dirname(fs.realpathSync.native(ragon)), name);
    fs.accessSync(binary, fs.constants.X_OK);
    return fs.realpathSync.native(binary);
  } catch {
    return null;
  }
}

const automationsCli = executableSibling("RAGON_AUTOMATIONS_BIN", "ragon-automations");
const runner = executableSibling("RAGON_AUTOMATION_RUNNER_BIN", "ragon-automation-run-one");
const canRunReal = process.platform === "linux" && Boolean(ragon && automationsCli && runner);
if (process.platform === "linux" && requireReal() && !canRunReal) {
  throw new Error("RAGON_REQUIRE_REAL=1 requires ragon, ragon-automations and ragon-automation-run-one on Linux");
}

// The scheduler ordinarily polls every 10 seconds (automations-sched/src/engine.rs).
const WAKE_BUDGET_MS = 5_000;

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

  // The launcher needs real sibling binaries to enable its scheduler.
  const binaries = [
    ["ragon", ragon],
    ["ragon-automations", automationsCli],
    ["ragon-automation-run-one", runner],
  ] as const;
  for (const [name, source] of binaries) {
    if (!source) throw new Error(`Missing fixture binary ${name}`);
    const src = fs.realpathSync.native(source);
    const dest = path.join(binDir, name);
    try {
      fs.linkSync(src, dest);
    } catch {
      fs.copyFileSync(src, dest);
    }
  }

  const env: NodeJS.ProcessEnv = {
    PATH: process.env.PATH,
    HOME: home,
    USERPROFILE: home,
    CODEX_HOME: codexHome,
    XDG_CONFIG_HOME: path.join(home, "config"),
    XDG_DATA_HOME: path.join(home, "data"),
    XDG_STATE_HOME: path.join(home, "state"),
    XDG_CACHE_HOME: path.join(home, "cache"),
    RAGON_AUTOMATIONS_BIN: path.join(binDir, "ragon-automations"),
    TZ: "UTC",
    // This test signs nobody in: a node with accounts on refuses the app (app-session.real.test.ts).
    DREAMFERENCE_ACCOUNTS_ENABLED: "0",
  };
  return { home, codexHome, launcher: path.join(binDir, "ragon"), env };
}

/** The real launcher's JSON for `ragon automations <args>` in `scratch`'s Codex home. */
function automationsJson(scratch: ScratchEnv, ...args: string[]): Record<string, any> {
  const out = execFileSync(scratch.launcher, ["automations", ...args, "--json"], {
    cwd: scratch.home,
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
    closeLocalWebSession();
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
      cwd: scratch.home,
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

    // Put the next run hours away so the scheduler only computes a due time.
    const hour = (new Date().getUTCHours() + 6) % 24;
    const created = (await automationsRequest(codexHome, home, "POST", "/api/automations", {
      ...BODY,
      cwds: [home],
      rrule: `FREQ=DAILY;BYHOUR=${hour};BYMINUTE=0`,
    })) as {
      automation: { owner: string; valid: boolean; sidecar: { node?: string } };
    };
    // `ragon web`'s scheduler store answers with owner "local" (HostMachine::machine_name without node-id);
    // The local fallback would never wake the scheduler loop.
    expect(created.automation.owner).toBe("local");
    expect(created.automation.sidecar.node).toBe("local");
    expect(created.automation.valid).toBe(true);
    expect(fs.existsSync(path.join(codexHome, "automations", BODY.id, "automation.toml"))).toBe(true);

    // The one-time code in `web/app-logins/<sha256>` was redeemed and removed by `auth::take_app_code`.
    const logins = path.join(codexHome, "web", "app-logins");
    expect(fs.existsSync(logins) ? fs.readdirSync(logins) : []).toEqual([]);

    // A tick inside this window precedes the next periodic tick.
    const wokenCreate = await waitFor(() => {
      const s = readSchedulerState(codexHome);
      const due = s?.next_due_ms?.[BODY.id];
      return typeof s?.last_tick_ms === "number" && s.last_tick_ms >= initialTickMs &&
        s.last_tick_ms < initialTickMs + WAKE_BUDGET_MS && typeof due === "number" && due > 0
        ? s
        : null;
    }, "scheduler wake and next_due_ms after POST", WAKE_BUDGET_MS);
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
        s.last_tick_ms < afterCreateTick + WAKE_BUDGET_MS &&
        s.next_due_ms !== undefined &&
        Object.prototype.hasOwnProperty.call(s.next_due_ms, BODY.id) &&
        s.next_due_ms[BODY.id] === null
        ? s
        : null;
    }, "scheduler wake clearing next_due_ms after PAUSED PATCH", WAKE_BUDGET_MS);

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

  /** A run as the runner records it, of the automation `bridge-check`. */
  function record(scratch: ScratchEnv, run: string, extra: Record<string, unknown> = {}): void {
    const dir = path.join(scratch.codexHome, "ragon-automations", "bridge-check", "runs");
    fs.mkdirSync(dir, { recursive: true });
    const now = Date.now();
    fs.writeFileSync(path.join(dir, `${run}.json`), JSON.stringify({
      run_id: run, automation_id: "bridge-check", scheduled_at_ms: now, started_at_ms: now, ended_at_ms: now, state: "done",
      final_message: "Two old crates.", findings: true, read: false, archived: false, pinned: false, ...extra,
    }));
  }

  it("reads and marks the runs of the real scheduler with scheduled_view on, and asks for none with it off", async () => {
    const scratch = homes();
    cleanup.push(scratch.home);
    await serve(scratch, await freePort());
    const ask = (method: string, route: string, body?: unknown) => automationsRequest(scratch.codexHome, scratch.home, method, route, body) as Promise<Record<string, any>>;
    const before = Date.now() - 1;
    const { automation } = await ask("POST", "/api/automations", { ...BODY, status: "PAUSED" });
    record(scratch, "run-1");
    record(scratch, "run-2", { findings: false, archived: true, final_message: "NO_FINDINGS" });

    await expect(ask("GET", "/api/automations/runs")).rejects.toThrow(/disallowed automations route/);
    fs.writeFileSync(path.join(scratch.codexHome, "config.toml"), "[features]\nscheduled_view = true\n");
    expect((await ask("GET", "/api/automations/runs")).runs.map((run: { run_id: string }) => run.run_id)).toEqual(["run-1", "run-2"]);
    expect((await ask("GET", "/api/automations/runs?archived=false")).runs).toHaveLength(1);
    expect((await ask("GET", `/api/automations/reports?after=${before}&desktop=1`)).reports).toMatchObject([{ run_id: "run-1", name: "Bridge check" }]);
    expect((await ask("POST", "/api/automations/runs/run-1/read", { value: true })).run).toMatchObject({ run_id: "run-1", read: true });
    expect((await ask("POST", "/api/automations/runs/run-1/pin", { value: true })).run).toMatchObject({ pinned: true });
    expect((await ask("POST", "/api/automations/runs/run-1/archive", { value: true })).run).toMatchObject({ archived: true });
    expect((await ask("GET", "/api/automations/runs?archived=false")).runs).toEqual([]);
    await expect(ask("POST", "/api/automations/runs/run-9/read", { value: true })).rejects.toThrow(/run-9|not found/i);
    expect(automation).toMatchObject({ id: "bridge-check", foreign: false });
  }, 90_000);

  // Bugs #3879 and #4155: `ragon web`, the app's own list and the doctor name one file for one state.
  // A name without a folder is read in the folder of the program that asks: all of them run in the scratch home here.
  it.each([path.join("policy", "machine.toml"), "invalid automation policy.toml"])("names the requirements file `ragon web` and the doctor name, wherever the scheduler reads the machine's (%s)", async (name) => {
    const scratch = homes();
    cleanup.push(scratch.home);
    const own = path.join(scratch.codexHome, "requirements.toml");
    const machines = name.includes(path.sep) ? path.join(scratch.home, name) : name;
    fs.mkdirSync(path.join(scratch.home, "policy"));
    const before = process.cwd();
    process.chdir(scratch.home);
    onTestFinished(() => process.chdir(before));
    scratch.env.RAGON_REQUIREMENTS_TOML = machines;
    const put = (file: string, text: string | null) => (text === null ? fs.rmSync(file, { force: true }) : fs.writeFileSync(file, text));
    const list = async () => {
      const answer = await automationsRequest(scratch.codexHome, scratch.home, "GET", "/api/automations", undefined, undefined, "linux",
        machineRequirements(() => scratch.launcher, scratch.env));
      return (answer as { not_run_here?: string }).not_run_here ?? null;
    };
    const doctor = () => {
      const run = spawnSync(scratch.launcher, ["automations", "doctor", "--json"], { cwd: scratch.home, env: scratch.env, encoding: "utf8", timeout: 30_000 });
      return (JSON.parse(run.stdout) as { issues: string[] }).issues.filter((issue) => issue.includes("could not be read"));
    };
    const GOOD = "[features]\n";
    const BAD = "[features\n";
    const named = (said: string | null) => said?.split(" could not be read")[0] ?? null;
    const states = [null, GOOD, BAD].flatMap((user) => [null, GOOD, BAD].map((machine) => ({ user, machine })));
    const fallback: (string | null)[] = [];
    for (const { user, machine } of states) {
      put(own, user);
      put(machines, machine);
      const said = await list();
      const first = user === BAD ? own : machine === BAD ? machines : null;
      expect(named(said)).toBe(first);
      expect(doctor().map(named).sort()).toEqual([...(user === BAD ? [own] : []), ...(machine === BAD ? [machines] : [])].sort());
      fallback.push(said);
    }
    await serve(scratch, await freePort());
    for (const [index, { user, machine }] of states.entries()) {
      put(own, user);
      put(machines, machine);
      const answer = await automationsRequest(scratch.codexHome, scratch.home, "GET", "/api/automations", undefined, undefined, "linux",
        async () => { throw new Error("`ragon web` did not answer"); });
      const said = (answer as { not_run_here?: string }).not_run_here ?? null;
      expect(answer).toMatchObject({ machine: "local" });
      expect(named(said)).toBe(named(fallback[index]));
      // The machine's file is read by the scheduler's own code in both, so the reason is the same too.
      if (user !== BAD) expect(said).toBe(fallback[index]);
    }
  }, 120_000);
});

it("writes the scheduler's owner for an automation saved without web (#6261)", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auto-owner-"));
  const codexHome = path.join(home, ".ragon");
  onTestFinished(() => {
    vi.unstubAllEnvs();
    fs.rmSync(home, { recursive: true, force: true });
  });
  fs.mkdirSync(codexHome);
  vi.stubEnv("RAGON_AUTOMATIONS_NODE", "");

  const save = (id: string) => automationsRequest(
    codexHome, home, "POST", "/api/automations", { ...BODY, id }, async () => null, "linux",
  );
  expect(await save("without-node-id")).toMatchObject({ automation: { owner: "local", sidecar: { node: "local" } } });
  const sidecar = path.join(codexHome, "ragon-automations", "without-node-id", "ragon.toml");
  expect(fs.readFileSync(sidecar, "utf8")).toContain('node = "local"');

  const config = path.join(home, ".config", "dreamference");
  fs.mkdirSync(config, { recursive: true });
  fs.writeFileSync(path.join(config, "node-id"), "  registered-node\n");
  expect(await save("with-node-id")).toMatchObject({ automation: { owner: "registered-node" } });

  vi.stubEnv("RAGON_AUTOMATIONS_NODE", "  chosen-node  ");
  expect(await save("with-override")).toMatchObject({ automation: { owner: "chosen-node" } });
});

describe("an automation an earlier app saved under the host name (#6261)", () => {
  const OLD = "saved-earlier";
  function earlier(node = os.hostname()) {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auto-earlier-"));
    const codexHome = path.join(home, ".ragon");
    onTestFinished(() => {
      vi.unstubAllEnvs();
      fs.rmSync(home, { recursive: true, force: true });
    });
    fs.mkdirSync(codexHome);
    vi.stubEnv("RAGON_AUTOMATIONS_NODE", "");
    const ask = (method: "GET" | "POST" | "PATCH" | "DELETE", route: string, body?: unknown) =>
      automationsRequest(codexHome, home, method, route, body, async () => null, "linux");
    const sidecar = path.join(codexHome, "ragon-automations", OLD, "ragon.toml");
    const save = async () => {
      await ask("POST", "/api/automations", { ...BODY, id: OLD });
      fs.writeFileSync(sidecar, `node = ${JSON.stringify(node)}\nrun_in = "worktree"\n`);
    };
    return { home, ask, save, sidecar, route: `/api/automations/${OLD}` };
  }

  it("is this machine's: listed, edited and paused, and saved with the scheduler's owner", async () => {
    const { ask, save, sidecar, route } = earlier();
    await save();
    expect(await ask("GET", "/api/automations")).toMatchObject({ machine: "local", automations: [{ id: OLD, owner: "local", foreign: false }] });
    expect(await ask("PATCH", route, { status: "PAUSED" })).toMatchObject({ automation: { owner: "local", foreign: false, file: { status: "PAUSED" } } });
    const written = fs.readFileSync(sidecar, "utf8");
    expect(written).toContain('node = "local"');
    expect(written).toContain('run_in = "worktree"');
  });

  it("can be deleted", async () => {
    const { ask, save, route } = earlier();
    await save();
    expect(await ask("DELETE", route)).toEqual({ deleted: OLD });
  });

  it("stays another machine's under another name, or once this machine has a name of its own", async () => {
    const other = earlier("another-computer");
    await other.save();
    await expect(other.ask("PATCH", other.route, { status: "PAUSED" })).rejects.toThrow("owned by another-computer");

    const { home, ask, save, route } = earlier();
    await save();
    vi.stubEnv("RAGON_AUTOMATIONS_NODE", "chosen-node");
    await expect(ask("DELETE", route)).rejects.toThrow(`owned by ${os.hostname()}`);
    vi.stubEnv("RAGON_AUTOMATIONS_NODE", "");
    const config = path.join(home, ".config", "dreamference");
    fs.mkdirSync(config, { recursive: true });
    fs.writeFileSync(path.join(config, "node-id"), "registered-node\n");
    await expect(ask("DELETE", route)).rejects.toThrow(`owned by ${os.hostname()}`);
  });
});

describe.each(["darwin", "win32"] as const)("the Automations bridge without a scheduler (%s)", (platform) => {
  it("refuses a new automation, which nothing here would run, and writes nothing", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auto-real-"));
    const codexHome = path.join(home, ".ragon");
    fs.mkdirSync(codexHome);
    try {
      await expect(automationsRequest(codexHome, home, "POST", "/api/automations", BODY, undefined, platform)).rejects.toThrow(nothingRunsHere(platform));
      expect(await automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, platform, async () => null)).toMatchObject({ automations: [], not_run_here: nothingRunsHere(platform) });
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});
