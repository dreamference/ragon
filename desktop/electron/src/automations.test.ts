import { execFileSync, spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import type http from "node:http";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import tls from "node:tls";
import { beforeAll, describe, expect, it, vi } from "vitest";

import {
  automationsRequest,
  closeLocalWebSession,
  machineRequirements,
  localWebSession,
  localAutomationsRequest,
  patchTomlPreservingFormat,
  setStoreLockOptionsForTests,
  validateRrule,
  scheduledViewEnabled,
  WEB_NEEDED,
  type AutomationHttpMethod,
} from "./automations";
import { openFoldersAsHere } from "./flush-record.testkit";
import { MONITOR_PATH, maxMonitorBytes, monitorChip } from "./monitor";

function tempHome(): { home: string; codexHome: string; cleanup: () => void } {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-auto-"));
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  return {
    home,
    codexHome,
    cleanup: () => fs.rmSync(home, { recursive: true, force: true }),
  };
}

const isWindows = process.platform === "win32";
const windowsLockRefusal = {
  status: 503,
  message: "Local automation edits need ragon web on Windows to lock the store.",
};

/** Exercise store logic with the lock supplied by the caller on Windows. */
function requestWithStoreLock(
  ...[codexHome, home, method, route, body, nowMs]: Parameters<typeof localAutomationsRequest>
): unknown {
  return localAutomationsRequest(codexHome, home, method, route, body, nowMs, isWindows);
}

/** What the scheduler's doctor answers where the machine's requirements file is absent or can be read. */
const MACHINE_FILE_OK = async () => null;

function privateWebDir(codexHome: string): string {
  const webDir = path.join(codexHome, "web");
  fs.mkdirSync(webDir, { mode: 0o700 });
  return webDir;
}

const hasOpenSsl = spawnSync("openssl", ["version"], { stdio: "ignore" }).status === 0;
function testIdentity(): { key: string; cert: string } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-tls-"));
  try {
    const config = path.join(dir, "test.cnf");
    const key = path.join(dir, "key.pem");
    const cert = path.join(dir, "cert.pem");
    fs.writeFileSync(config, "[req]\ndistinguished_name = dn\n[dn]\n[test]\nsubjectAltName = DNS:ragon-desktop.localhost\n");
    execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert,
      "-days", "1", "-subj", "/CN=ragon-desktop.localhost", "-config", config, "-extensions", "test"], { stdio: "ignore" });
    return { key: fs.readFileSync(key, "utf8"), cert: fs.readFileSync(cert, "utf8") };
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

let identity: ReturnType<typeof testIdentity>;

beforeAll(() => {
  if (hasOpenSsl) identity = testIdentity();
});

async function listen(server: net.Server, webDir: string, certificate?: string): Promise<void> {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as net.AddressInfo).port;
  fs.writeFileSync(path.join(webDir, "server.json"), JSON.stringify({ port, desktop_certificate: certificate }), { mode: 0o600 });
}

describe("desktop automations bridge", () => {
  it("preserves comments, key order and unknown keys byte-for-byte across edits (§6.3)", () => {
    const fixture = [
      "# Upstream comment kept byte for byte",
      "version = 1",
      'id = "morning-check"',
      'kind = "cron"',
      'name = "Original Name"',
      'prompt = "Inspect flaky tests."',
      'status = "ACTIVE"',
      'rrule = "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0"',
      'cwds = [ "/x/project" ]',
      'future_alpha = "keep-alpha"',
      "future_beta = 42",
      "created_at = 1700000000000",
      "updated_at = 1700000000000",
      "",
    ].join("\n");

    const renamed = patchTomlPreservingFormat(fixture, { name: "Renamed Check", updated_at: 1700000001000 });
    const paused = patchTomlPreservingFormat(renamed, { status: "PAUSED", updated_at: 1700000002000 });
    expect(paused).toBe(
      fixture
        .replace('name = "Original Name"', 'name = "Renamed Check"')
        .replace('status = "ACTIVE"', 'status = "PAUSED"')
        .replace("updated_at = 1700000000000", "updated_at = 1700000002000"),
    );
  });

  it("leaves the lines of a multi-line prompt alone when it patches the keys around it", () => {
    const raw = ['name = "n"', 'prompt = """', "name = in the prompt", "[x] a checklist line", '"""', 'status = "ACTIVE"', "updated_at = 1", ""].join("\n");
    const patched = patchTomlPreservingFormat(raw, { name: "m", status: "PAUSED", updated_at: 2 });
    expect(patched).toBe(
      ['name = "m"', 'prompt = """', "name = in the prompt", "[x] a checklist line", '"""', 'status = "PAUSED"', "updated_at = 2", ""].join("\n"),
    );
  });

  it("removes a key by its name, bare or quoted, and leaves every other byte (#1264)", () => {
    const gone = new Set(["model", "reasoning_effort"]);
    const prompt = ["model = in the prompt", '"model" = "in the prompt"', "[x] a checklist line"];
    for (const eol of ["\n", "\r\n"]) {
      for (const [model, effort] of [['"model"', "'reasoning_effort'"], ["'model'", '"reasoning_effort"'], ['"mod\\u0065l"', "reasoning_effort"], ["model", '"reasoning_effort" ']]) {
        const removed = [`${model} = "custom/a # b"  # the small one`, `  ${effort}= "high"`];
        const lines = [
          "# model = kept", '"name" = "n" # model', removed[0], '"prompt" = """', ...prompt, '"""', "'notes' = '''", ...prompt, "'''",
          '"cwds" = [', '  "model = x",', "]", "model.name = 1", '"model.name" = 2', '"model name" = 3', "", removed[1], "[extra]", '"model" = "kept"', 'reasoning_effort = "kept"',
        ];
        const text = (kept: string[]) => kept.join(eol) + eol;
        expect(patchTomlPreservingFormat(text(lines), {}, gone)).toBe(text(lines.filter((line) => !removed.includes(line))));
      }
    }
    // A quoted key is changed where it stands, and not written a second time.
    expect(patchTomlPreservingFormat(`"model" = "a"\n'name' = "n"\n`, { model: "b" })).toBe(`model = "b"\n'name' = "n"\n`);
  });

  it("clears a model and an effort sent as null, and keeps those not sent (#1264)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const send = (method: AutomationHttpMethod, id: string, body: Record<string, unknown>, at: number) =>
        (requestWithStoreLock(codexHome, home, method, `/api/automations${id}`, body, at) as { automation: { file: Record<string, unknown> } }).automation.file;
      send("POST", "", {
        id: "deps", kind: "cron", name: "Deps", prompt: "Look.", status: "PAUSED", rrule: "FREQ=DAILY;BYHOUR=8;BYMINUTE=30",
        cwds: ["/work/repo"], model: "custom/local-model", reasoning_effort: "high",
      }, 1_780_000_000_000);
      const saved = () => fs.readFileSync(path.join(codexHome, "automations", "deps", "automation.toml"), "utf8");
      expect(send("PATCH", "/deps", { name: "Crates" }, 1_780_000_001_000)).toMatchObject({ model: "custom/local-model", reasoning_effort: "high" });
      const cleared = send("PATCH", "/deps", { model: null }, 1_780_000_002_000);
      expect(cleared.model ?? null).toBeNull();
      expect(cleared.reasoning_effort).toBe("high");
      expect(saved()).not.toMatch(/^model\b/m);
      expect(send("PATCH", "/deps", { reasoning_effort: null }, 1_780_000_003_000).reasoning_effort ?? null).toBeNull();
      expect(saved()).not.toMatch(/^reasoning_effort\b/m);
      expect(saved()).toMatch(/^name = "Crates"/m);
      // The same for a file somebody wrote with quoted keys.
      const file = path.join(codexHome, "automations", "deps", "automation.toml");
      const plain = saved();
      fs.writeFileSync(file, `"model" = "custom/local-model"\n'reasoning_effort' = "high"\n${plain}`);
      const both = send("PATCH", "/deps", { model: null, reasoning_effort: null }, 1_780_000_004_000);
      expect([both.model ?? null, both.reasoning_effort ?? null]).toEqual([null, null]);
      expect(saved().replace(/^updated_at.*$/m, "")).toBe(plain.replace(/^updated_at.*$/m, ""));
    } finally {
      cleanup();
    }
  });

  it("names this computer's zone on the list it reads from the store itself (bug #6387)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
      const list = () => localAutomationsRequest(codexHome, home, "GET", "/api/automations") as { timezone?: string; machine: string; automations: { id: string; timezone?: string }[] };
      // A new automation has no row to read the zone from.
      expect(list().timezone).toBe(zone);
      for (const [id, node] of [["mine", list().machine], ["theirs", "node-elsewhere"]]) {
        const folder = path.join(codexHome, "automations", id);
        fs.mkdirSync(folder, { recursive: true });
        fs.writeFileSync(path.join(folder, "automation.toml"), `version = 1\nid = "${id}"\n`);
        const state = path.join(codexHome, "ragon-automations", id);
        fs.mkdirSync(state, { recursive: true });
        fs.writeFileSync(path.join(state, "ragon.toml"), `node = "${node}"\n`);
      }
      expect(list().automations.map((view) => [view.id, view.timezone])).toEqual([["mine", zone], ["theirs", undefined]]);
    } finally {
      cleanup();
    }
  });

  it("handles create, list, partial patch and trash delete on the local store (#36256, #24007, #23798, #36225)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const created = requestWithStoreLock(
        codexHome,
        home,
        "POST",
        "/api/automations",
        {
          id: "custom-paused",
          kind: "cron",
          name: "Custom Paused",
          prompt: "Check alerts.",
          status: "PAUSED",
          rrule: "FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=8;BYMINUTE=30",
          cwds: ["/work/repo"],
          model: "custom/local-model",
          reasoning_effort: "high",
          extra: { execution_environment: "worktree", upstream_extra: "kept" },
          sidecar: { run_in: "worktree" },
        },
        1_780_000_000_000,
      ) as { automation: { id: string; file: Record<string, unknown>; sidecar: Record<string, unknown> } };

      expect(created.automation.file.status).toBe("PAUSED");
      expect(created.automation.file.model).toBe("custom/local-model");
      expect((created.automation.file.extra as Record<string, unknown>).upstream_extra).toBe("kept");
      expect(created.automation.sidecar.run_in).toBe("worktree");

      // Patching prompt without model or status keeps both PAUSED and the custom model id.
      const patched = requestWithStoreLock(
        codexHome,
        home,
        "PATCH",
        "/api/automations/custom-paused",
        { prompt: "Updated prompt." },
        1_780_000_005_000,
      ) as { automation: { file: Record<string, unknown> } };
      expect(patched.automation.file.prompt).toBe("Updated prompt.");
      expect(patched.automation.file.status).toBe("PAUSED");
      expect(patched.automation.file.model).toBe("custom/local-model");

      // Invalid 3-letter weekday (#36225) is refused with a message naming the rule.
      expect(() =>
        requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/custom-paused", {
          rrule: "RRULE:FREQ=WEEKLY;BYDAY=MON",
        }),
      ).toThrow(/BYDAY/);

      const deleted = requestWithStoreLock(codexHome, home, "DELETE", "/api/automations/custom-paused", undefined, 1_780_000_010_000);
      expect(deleted).toEqual({ deleted: "custom-paused" });
      const listed = localAutomationsRequest(codexHome, home, "GET", "/api/automations") as { automations: unknown[] };
      expect(listed.automations).toEqual([]);
      expect(fs.readdirSync(path.join(codexHome, "automations-trash")).length).toBe(1);
    } finally {
      cleanup();
    }
  });

  it("does not publish an automation when its sidecar cannot be saved (bug #5939)", () => {
    const { home, codexHome, cleanup } = tempHome();
    const id = "unpublished";
    const sidecars = path.join(codexHome, "ragon-automations");
    fs.mkdirSync(sidecars);
    fs.writeFileSync(path.join(sidecars, id), "obstruct the sidecar directory");
    try {
      expect(() => requestWithStoreLock(codexHome, home, "POST", "/api/automations", {
        id,
        kind: "cron",
        name: "Unpublished",
        prompt: "Check alerts.",
        status: "ACTIVE",
        rrule: "FREQ=DAILY;BYHOUR=8;BYMINUTE=30",
        cwds: ["/work/repo"],
        sidecar: { max_minutes: 5 },
      })).toThrow(/EEXIST|ENOTDIR/);
      expect(fs.existsSync(path.join(codexHome, "automations", id, "automation.toml"))).toBe(false);
    } finally {
      cleanup();
    }
  });

  describe("an automation whose ragon.toml cannot be read (bug #6145)", () => {
    const route = "/api/automations/hand-edited";
    const broken = 'node = "another-machine"\nmax_minutes = 45\nnotify = "always\n';

    function handEdited(sidecar: string) {
      const { home, codexHome, cleanup } = tempHome();
      const request = (method: "GET" | "POST" | "PATCH" | "DELETE", at: string, body?: unknown) => requestWithStoreLock(codexHome, home, method, at, body);
      request("POST", "/api/automations", {
        id: "hand-edited",
        kind: "cron",
        name: "Hand edited",
        prompt: "Check alerts.",
        status: "PAUSED",
        rrule: "FREQ=DAILY;BYHOUR=8;BYMINUTE=30",
        cwds: ["/work/repo"],
      });
      const files = [path.join(codexHome, "automations", "hand-edited", "automation.toml"), path.join(codexHome, "ragon-automations", "hand-edited", "ragon.toml")];
      fs.writeFileSync(files[1], sidecar);
      return { codexHome, cleanup, request, bytes: () => files.map((file) => (fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null)) };
    }

    it.each([
      ["broken syntax", broken, /TOML parse error/],
      ["a value that is not allowed", "max_minutes = 500\n", /max_minutes must be 1\.\.90/],
    ])("lists it as invalid with the reason: %s", (_what, sidecar, reason) => {
      const { cleanup, request } = handEdited(sidecar);
      try {
        const { automations } = request("GET", "/api/automations") as { automations: { valid: boolean; validation_error: string | null }[] };
        expect(automations).toHaveLength(1);
        expect(automations[0].valid).toBe(false);
        expect(automations[0].validation_error).toMatch(reason);
      } finally {
        cleanup();
      }
    });

    it.each([
      ["edit", "PATCH" as const, { name: "Renamed", sidecar: { run_in: "worktree", notify: "findings", max_minutes: 30 } }],
      ["resume", "PATCH" as const, { status: "ACTIVE" }],
      ["delete", "DELETE" as const, undefined],
    ])("refuses to %s it and writes nothing", (_what, method, body) => {
      const { codexHome, cleanup, request, bytes } = handEdited(broken);
      try {
        const before = bytes();
        let refused: unknown = null;
        try {
          request(method, route, body);
        } catch (err) {
          refused = err;
        }
        expect(bytes()).toEqual(before);
        expect(refused).toMatchObject({ status: 409, message: expect.stringMatching(/ragon\.toml.*fix the file first/) });
        expect(fs.existsSync(path.join(codexHome, "automations-trash"))).toBe(false);
      } finally {
        cleanup();
      }
    });
  });

  it.skipIf(!hasOpenSsl)("forwards to local ragon web when it is running and signed in via a one-time code", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.mkdirSync(path.join(webDir, "app-logins"), { mode: 0o700 });
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");

    const seen: string[] = [];
    const server = https.createServer(identity, (req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      if (url.pathname === "/login") {
        const code = url.searchParams.get("code") ?? "";
        const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
        const codeFile = path.join(webDir, "app-logins", hash);
        if (fs.existsSync(codeFile)) {
          fs.unlinkSync(codeFile);
          res.writeHead(200, { "Set-Cookie": "ragon_app_session=testcookie; HttpOnly" });
          res.write("{}\n");
          return;
        }
        res.writeHead(401);
        res.end();
        return;
      }
      seen.push(`${req.method} ${url.pathname} cookie=${req.headers.cookie ?? ""}`);
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ machine: "node-1", automations: [] }));
    });

    await listen(server, webDir, identity.cert);

    try {
      const result = await automationsRequest(codexHome, home, "GET", "/api/automations");
      expect(result).toEqual({ machine: "node-1", automations: [] });
      expect(seen).toEqual(["GET /api/automations cookie=ragon_app_session=testcookie"]);
    } finally {
      closeLocalWebSession();
      await new Promise<void>((resolve) => server.close(() => resolve()));
      cleanup();
    }
  });

  /** A `ragon web` the app can sign in to; `answer` serves everything after the sign-in. */
  async function signedInWeb(codexHome: string, answer: (req: http.IncomingMessage, body: string) => { status: number; body: unknown } | null) {
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    const seen: string[] = [];
    const server = https.createServer(identity, (req, res) => {
      if (req.url?.startsWith("/login")) {
        res.writeHead(200, { "Set-Cookie": "ragon_app_session=t; HttpOnly" });
        return void res.write("{}\n");
      }
      let body = "";
      req.on("data", (chunk) => (body += chunk));
      req.on("end", () => {
        seen.push(`${req.method} ${req.url} ${body}`.trim());
        const reply = answer(req, body);
        if (!reply) return void req.socket.destroy();
        res.writeHead(reply.status, { "Content-Type": "application/json" });
        res.end(JSON.stringify(reply.body));
      });
    });
    await listen(server, webDir, identity.cert);
    const close = async () => {
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    };
    return { seen, close };
  }
  const RUN_ROUTES: Array<[string, string]> = [
    ["GET", "/api/automations/runs"],
    ["GET", "/api/automations/runs?archived=false"],
    ["GET", "/api/automations/reports?after=17&desktop=1"],
    ["GET", "/api/automations/runs/run-1/diff"],
    ["POST", "/api/automations/runs/run-1/read"],
    ["POST", "/api/automations/runs/run-1/archive"],
    ["POST", "/api/automations/runs/run-1/pin"],
    ["POST", "/api/automations/runs/run-1/apply"],
    ["POST", "/api/automations/runs/run-1/discard"],
    ["POST", "/api/automations/daily/run"],
    ["POST", "/api/automations/owners/node%20b/entries"],
    ["PATCH", "/api/automations/owners/node-b/entries/daily"],
    ["DELETE", "/api/automations/owners/node-b/entries/daily"],
    ["POST", "/api/automations/owners/node-b/entries/daily/run"],
  ];

  it.skipIf(!hasOpenSsl)("asks ragon web for runs and their actions with scheduled_view on, and refuses every such route with it off", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const web = await signedInWeb(codexHome, () => ({ status: 200, body: { ok: true } }));
    try {
      for (const config of [null, "", "[features]\nscheduled_view = false\n", '[features]\nscheduled_view = "true"\n', "[features\n"]) {
        if (config !== null) fs.writeFileSync(path.join(codexHome, "config.toml"), config);
        expect(scheduledViewEnabled(codexHome)).toBe(false);
        for (const [method, route] of RUN_ROUTES) {
          await expect(automationsRequest(codexHome, home, method, route, {})).rejects.toThrow(/disallowed automations route/);
        }
      }
      expect(scheduledViewEnabled(null)).toBe(false);
      expect(web.seen).toEqual([]);
      fs.writeFileSync(path.join(codexHome, "config.toml"), "[features]\nscheduled_view = true\n");
      for (const [method, route] of RUN_ROUTES) {
        expect(await automationsRequest(codexHome, home, method, route, method === "GET" ? undefined : {})).toEqual({ ok: true });
      }
      expect(web.seen).toEqual(RUN_ROUTES.map(([method, route]) => `${method} ${route}${method === "GET" ? "" : " {}"}`));
    } finally {
      closeLocalWebSession();
      await web.close();
      cleanup();
    }
  });

  it("refuses other routes with scheduled_view on", async () => {
    const { home, codexHome, cleanup } = tempHome();
    fs.writeFileSync(path.join(codexHome, "config.toml"), "[features]\nscheduled_view = true\n");
    try {
      for (const [method, route] of [
        ["GET", "/api/automations/reports?after=17"],
        ["GET", "/api/automations/runs?after=1&x=2"],
        ["POST", "/api/automations/runs/run-1/delete"],
        ["POST", "/api/automations/runs/../../sessions/apply"],
        ["POST", "/api/automations/runs/run"],
        ["POST", "/api/automations/owners/../entries"],
        ["POST", "/api/automations/owners/%2E%2E/entries"],
        ["POST", "/api/automations/owners/a%2Fb/entries"],
        ["DELETE", "/api/automations/owners/node-b/entries"],
        ["PUT", "/api/automations"],
      ]) {
        await expect(automationsRequest(codexHome, home, method, route, {})).rejects.toThrow(/automations (route|method)/);
      }
    } finally {
      cleanup();
    }
  });

  // Trackers #1296 and #1350: a Mac and a PC without a scheduler that runs, and a system without one.
  describe.each([
    ["darwin", /Nothing on this Mac runs.*ragon web start/],
    ["win32", /Nothing on this PC runs.*ragon web start.*sandbox/],
    ["freebsd", /run on Linux, macOS and Windows only/],
  ] as const)("where nothing runs a schedule (%s)", (platform, why) => {
    const DAILY = { kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] };
    const on = async <T>(run: () => Promise<T>): Promise<T> => {
      const real = Object.getOwnPropertyDescriptor(process, "platform")!;
      openFoldersAsHere();
      Object.defineProperty(process, "platform", { ...real, value: platform });
      try {
        return await run();
      } finally {
        vi.restoreAllMocks();
        Object.defineProperty(process, "platform", real);
      }
    };
    // Bug #6995: one request for both cases below, so that a simulated host here turns the Linux case red.
    const clockRequest = (codexHome: string, home: string) =>
      automationsRequest(codexHome, home, "POST", "/api/automations", DAILY, undefined, platform);

    it("refuses it still when the last tick is old or cannot be read", async () => {
      const { home, codexHome, cleanup } = tempHome();
      const sidecars = path.join(codexHome, "ragon-automations");
      fs.mkdirSync(sidecars, { recursive: true });
      try {
        for (const state of [JSON.stringify({ last_tick_ms: Date.now() - 600_000 }), JSON.stringify({ last_tick_ms: null }), "[]", "{"]) {
          fs.writeFileSync(path.join(sidecars, "scheduler.json"), state);
          await expect(on(() => automationsRequest(codexHome, home, "POST", "/api/automations", DAILY))).rejects.toThrow(why);
        }
      } finally {
        cleanup();
      }
    });

    if (platform === "win32") {
      it("uses the host lock even for a Windows scheduler scenario (bug #6995)", async () => {
        const { home, codexHome, cleanup } = tempHome();
        try {
          const sidecars = path.join(codexHome, "ragon-automations");
          fs.mkdirSync(sidecars, { recursive: true });
          fs.writeFileSync(path.join(sidecars, "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now() + 3 * 60_000 }));
          if (isWindows) {
            await expect(clockRequest(codexHome, home)).rejects.toMatchObject(windowsLockRefusal);
          } else {
            setStoreLockOptionsForTests({ commands: [] });
            await expect(clockRequest(codexHome, home)).rejects.toThrow("automations store lock unavailable");
          }
        } finally {
          setStoreLockOptionsForTests(null);
          cleanup();
        }
      });
    }

    if (platform !== "freebsd") {
      it("accepts a live scheduler after a short clock correction (bug #5811)", async () => {
        const { home, codexHome, cleanup } = tempHome();
        const sidecars = path.join(codexHome, "ragon-automations");
        fs.mkdirSync(sidecars, { recursive: true });
        try {
          const state = path.join(sidecars, "scheduler.json");
          fs.writeFileSync(state, JSON.stringify({ last_tick_ms: Date.now() + 6 * 60_000 }));
          await expect(clockRequest(codexHome, home)).rejects.toThrow(why);
          fs.writeFileSync(state, JSON.stringify({ last_tick_ms: Date.now() + 3 * 60_000 }));
          const request = clockRequest(codexHome, home);
          // The store lock follows the real host: on Windows a local write is refused (bug #5938).
          if (isWindows) {
            await expect(request).rejects.toMatchObject(windowsLockRefusal);
          } else {
            await expect(request).resolves.toBeTruthy();
          }
        } finally {
          cleanup();
        }
      });
    }

    it("refuses a new automation and writes nothing", async () => {
      const { home, codexHome, cleanup } = tempHome();
      try {
        for (const status of ["ACTIVE", "PAUSED"]) {
          await expect(on(() => automationsRequest(codexHome, home, "POST", "/api/automations", { ...DAILY, status }))).rejects.toThrow(why);
        }
        expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      } finally {
        cleanup();
      }
    });

    it("resumes none, still edits, pauses and deletes, and says so for a run", async () => {
      const { home, codexHome, cleanup } = tempHome();
      fs.writeFileSync(path.join(codexHome, "config.toml"), "[features]\nscheduled_view = true\n");
      const ask = (method: string, route: string, body?: unknown) => automationsRequest(codexHome, home, method, `/api/automations/${route}`, body, undefined, platform);
      const status = () => (localAutomationsRequest(codexHome, home, "GET", "/api/automations") as { automations: { file: { status: string } }[] }).automations[0]?.file.status;
      try {
        requestWithStoreLock(codexHome, home, "POST", "/api/automations", { ...DAILY, id: "daily" });
        if (isWindows) {
          const saved = path.join(codexHome, "automations", "daily", "automation.toml");
          const before = fs.readFileSync(saved, "utf8");
          await expect(ask("PATCH", "daily", { name: "Renamed" })).rejects.toMatchObject(windowsLockRefusal);
          await expect(ask("PATCH", "daily", { status: "PAUSED" })).rejects.toMatchObject(windowsLockRefusal);
          requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/daily", { status: "PAUSED" });
          await expect(ask("PATCH", "daily", { status: "ACTIVE" })).rejects.toThrow(why);
          expect(status()).toBe("PAUSED");
          await expect(ask("POST", "daily/run", {})).rejects.toThrow(why);
          await expect(ask("GET", "runs")).rejects.toThrow(why);
          const paused = fs.readFileSync(saved, "utf8");
          expect(paused).not.toBe(before);
          expect(paused).toContain('name = "Daily"');
          await expect(ask("DELETE", "daily")).rejects.toMatchObject(windowsLockRefusal);
          expect(fs.readFileSync(saved, "utf8")).toBe(paused);
          expect(fs.existsSync(path.join(codexHome, "automations-trash"))).toBe(false);
          return;
        }
        expect(await ask("PATCH", "daily", { name: "Renamed", status: "ACTIVE" })).toMatchObject({ automation: { file: { name: "Renamed" } }, not_run_here: expect.any(String) });
        await ask("PATCH", "daily", { status: "PAUSED" });
        await expect(ask("PATCH", "daily", { status: "ACTIVE" })).rejects.toThrow(why);
        expect(status()).toBe("PAUSED");
        await expect(ask("POST", "daily/run", {})).rejects.toThrow(why);
        await expect(ask("GET", "runs")).rejects.toThrow(why);
        await ask("DELETE", "daily");
        expect(status()).toBeUndefined();
      } finally {
        cleanup();
      }
    });

    it("keeps showing the ones already saved, and says that they do not run", async () => {
      const { home, codexHome, cleanup } = tempHome();
      try {
        requestWithStoreLock(codexHome, home, "POST", "/api/automations", { ...DAILY, id: "daily" });
        expect(await on(() => automationsRequest(codexHome, home, "GET", "/api/automations"))).toMatchObject({
          automations: [{ id: "daily", file: { name: "Daily" } }],
          not_run_here: expect.stringMatching(why),
        });
      } finally {
        cleanup();
      }
    });
  });

  it.each(["darwin", "win32"] as const)("saves where the scheduler of `ragon web` ticks (%s)", async (platform) => {
    const { home, codexHome, cleanup } = tempHome();
    const daily = { kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] };
    fs.mkdirSync(path.join(codexHome, "ragon-automations"), { recursive: true });
    fs.writeFileSync(path.join(codexHome, "ragon-automations", "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now() - 30_000, next_due_ms: {} }));
    const ask = (method: string, on: NodeJS.Platform) => automationsRequest(codexHome, home, method, "/api/automations", method === "POST" ? daily : undefined, undefined, on, MACHINE_FILE_OK);
    try {
      await expect(ask("POST", "freebsd")).rejects.toThrow(/run on Linux, macOS and Windows only/);
      if (isWindows) {
        await expect(ask("POST", platform)).rejects.toMatchObject(windowsLockRefusal);
        expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      } else {
        expect(await ask("POST", platform)).not.toHaveProperty("not_run_here");
      }
      const listed = await ask("GET", platform);
      expect(listed).toMatchObject({ automations: isWindows ? [] : [{ file: { name: "Daily" } }] });
      expect(listed).not.toHaveProperty("not_run_here");
    } finally {
      cleanup();
    }
  });

  it("uses the local store policy when the Web record is missing and its default port is busy (bug #7064)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "fixture-token\n");
    const probe = vi.spyOn(net, "createConnection").mockImplementation(() => {
      const socket = new net.Socket();
      process.nextTick(() => socket.emit("connect"));
      return socket;
    });
    try {
      const daily = { id: "after-stop", kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] };
      const save = automationsRequest(codexHome, home, "POST", "/api/automations", daily, undefined, "linux");
      const saved = path.join(codexHome, "automations", daily.id, "automation.toml");
      if (isWindows) {
        await expect(save).rejects.toMatchObject(windowsLockRefusal);
        expect(fs.existsSync(saved)).toBe(false);
      } else {
        expect(await save).not.toHaveProperty("not_run_here");
        expect(fs.existsSync(saved)).toBe(true);
      }
      expect(probe).not.toHaveBeenCalled();
      expect(fs.existsSync(path.join(webDir, "app-logins"))).toBe(false);
    } finally {
      probe.mockRestore();
      cleanup();
    }
  });

  it("refuses a Mac schedule after its Web listener stops despite a recent tick (bug #6620, bug #6926)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const defaultPort = 3100;
    let stoppedPort: number | undefined;
    const probe = vi.spyOn(net, "createConnection").mockImplementation(((options: net.TcpNetConnectOpts) => {
      if (options.port !== defaultPort && options.port !== stoppedPort) {
        throw new Error(`Unexpected probe on port ${options.port}`);
      }
      const socket = new net.Socket();
      process.nextTick(() => {
        if (options.port === defaultPort) {
          socket.emit("connect");
        } else {
          socket.destroy(Object.assign(new Error("Connection refused"), { code: "ECONNREFUSED" }));
        }
      });
      return socket;
    }) as typeof net.createConnection);
    try {
      const daily = { id: "after-stop", kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] };
      const save = () => automationsRequest(codexHome, home, "POST", "/api/automations", daily, undefined, "darwin");
      const message = /The automation was not saved.*Nothing on this Mac runs/;
      await expect(save()).rejects.toThrow(message);

      const webDir = privateWebDir(codexHome);
      const listener = net.createServer();
      await listen(listener, webDir);
      stoppedPort = (listener.address() as net.AddressInfo).port;
      await new Promise<void>((resolve, reject) => listener.close((err) => err ? reject(err) : resolve()));
      fs.writeFileSync(path.join(webDir, "token"), "fixture-token\n");
      const sidecars = path.join(codexHome, "ragon-automations");
      fs.mkdirSync(sidecars);
      fs.writeFileSync(path.join(sidecars, "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now() }));

      await expect(save()).rejects.toThrow(message);
      fs.unlinkSync(path.join(webDir, "server.json"));
      probe.mockClear();
      await expect(save()).rejects.toThrow(message);
      expect(probe).not.toHaveBeenCalled();
      expect(fs.existsSync(path.join(codexHome, "automations", daily.id, "automation.toml"))).toBe(false);
    } finally {
      probe.mockRestore();
      cleanup();
    }
  });

  it("saves and resumes on a Mac whose own scheduler ticks beside a stopped Web's token (bug #6780)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const webDir = privateWebDir(codexHome);
      const listener = net.createServer();
      await listen(listener, webDir);
      await new Promise<void>((resolve, reject) => listener.close((err) => err ? reject(err) : resolve()));
      fs.writeFileSync(path.join(webDir, "token"), "fixture-token\n");
      const agents = path.join(home, "Library", "LaunchAgents");
      fs.mkdirSync(agents, { recursive: true });
      fs.writeFileSync(path.join(agents, "ai.dreamference.ragon-automations.plist"), "<plist/>\n");
      const sidecars = path.join(codexHome, "ragon-automations");
      fs.mkdirSync(sidecars);
      fs.writeFileSync(path.join(sidecars, "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now() }));

      const send = (method: string, route: string, body?: object) =>
        automationsRequest(codexHome, home, method, `/api/automations${route}`, body, undefined, "darwin", MACHINE_FILE_OK);
      const daily = { id: "standalone", kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] };
      if (isWindows) {
        await expect(send("POST", "", daily)).rejects.toMatchObject(windowsLockRefusal);
        requestWithStoreLock(codexHome, home, "POST", "/api/automations", { ...daily, status: "PAUSED" });
        await expect(send("PATCH", "/standalone", { status: "ACTIVE" })).rejects.toMatchObject(windowsLockRefusal);
        expect(await send("GET", "")).toMatchObject({ automations: [{ file: { status: "PAUSED" } }] });
        expect(await send("GET", "")).not.toHaveProperty("not_run_here");
        return;
      }
      await expect(send("POST", "", daily)).resolves.toMatchObject({ automation: { id: "standalone" } });
      await send("PATCH", "/standalone", { status: "PAUSED" });
      await expect(send("PATCH", "/standalone", { status: "ACTIVE" })).resolves.toMatchObject({ automation: { file: { status: "ACTIVE" } } });
      expect(await send("GET", "")).not.toHaveProperty("not_run_here");
    } finally {
      cleanup();
    }
  });

  it("refuses a non-string optional field that the scheduler cannot read (bug #6781)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const daily = { id: "typed", kind: "cron", name: "Daily", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [] };
      requestWithStoreLock(codexHome, home, "POST", "/api/automations", daily);
      const toml = path.join(codexHome, "automations", "typed", "automation.toml");
      const before = fs.readFileSync(toml, "utf8");
      for (const key of ["model", "reasoning_effort", "target_thread_id"]) {
        expect(() => requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/typed", { [key]: 123 }), key)
          .toThrow(`key '${key}' must be a string`);
      }
      expect(fs.readFileSync(toml, "utf8")).toBe(before);
      // PATCH itself already refuses another destination; a file written by hand is only read.
      fs.writeFileSync(toml, `${before}destination = 123\n`);
      expect(localAutomationsRequest(codexHome, home, "GET", "/api/automations")).toMatchObject({
        automations: [{ id: "typed", valid: false, validation_error: "validation error: key 'destination' must be a string" }],
      });
    } finally {
      cleanup();
    }
  });

  it("refuses a heartbeat thread id that the scheduler rejects (bug #6781)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const beat = { id: "beat", kind: "heartbeat", name: "Beat", prompt: "p", status: "ACTIVE", rrule: "FREQ=HOURLY", cwds: [] };
      for (const tid of ["a/b", "a\\b", " abc", "abc ", "a b", "a\u0085b", "a\u3000b", "a\u0001b", ".", "..", "x://y", "a".repeat(129), "é".repeat(65)]) {
        expect(() => requestWithStoreLock(codexHome, home, "POST", "/api/automations", { ...beat, target_thread_id: tid }), JSON.stringify(tid))
          .toThrow("invalid heartbeat target_thread_id");
      }
      expect(fs.existsSync(path.join(codexHome, "automations", "beat"))).toBe(false);
    } finally {
      cleanup();
    }
  });

  it("keeps an automation whole when its second folder cannot be moved to the trash (bug #6782)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const daily = { id: "kept", kind: "cron", name: "Daily", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [] };
      requestWithStoreLock(codexHome, home, "POST", "/api/automations", daily);
      const toml = path.join(codexHome, "automations", "kept", "automation.toml");
      const before = fs.readFileSync(toml, "utf8");
      const remove = () => requestWithStoreLock(codexHome, home, "DELETE", "/api/automations/kept");
      const rename = fs.renameSync;
      const spy = vi.spyOn(fs, "renameSync").mockImplementation((from, to) => {
        if (path.basename(String(to)) === "sidecar") throw Object.assign(new Error("EBUSY: fixture"), { code: "EBUSY" });
        rename(from, to);
      });
      try {
        expect(remove).toThrow("EBUSY: fixture");
      } finally {
        spy.mockRestore();
      }
      expect(fs.readFileSync(toml, "utf8")).toBe(before);
      expect(fs.existsSync(path.join(codexHome, "ragon-automations", "kept", "ragon.toml"))).toBe(true);
      expect(fs.readdirSync(path.join(codexHome, "automations-trash"))).toEqual([]);
      expect(remove()).toEqual({ deleted: "kept" });
    } finally {
      cleanup();
    }
  });

  // Bug #3879: as `ragon web` says it (automations-sched/src/api.rs).
  it("says that a requirements file cannot be read where `ragon web` does not answer", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const file = path.join(codexHome, "requirements.toml");
    try {
      requestWithStoreLock(codexHome, home, "POST", "/api/automations", { id: "daily", kind: "cron", name: "Daily", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [] });
      fs.writeFileSync(file, "[features\n");
      expect(await automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, "linux")).toMatchObject({
        automations: [{ id: "daily" }],
        not_run_here: expect.stringContaining(`${file} could not be read, so what it can restrict is off: `),
      });
      fs.writeFileSync(file, "[features]\n");
      expect(await automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, "linux", MACHINE_FILE_OK)).not.toHaveProperty("not_run_here");
    } finally {
      cleanup();
    }
  });

  // Bug #4155: `ragon web` answers the same (automations-sched/tests/api.rs).
  it("names the requirements file on Windows also where no scheduler ticks", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const file = path.join(codexHome, "requirements.toml");
    const list = () => automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, "win32");
    try {
      fs.writeFileSync(file, "[features\n");
      expect(await list()).toMatchObject({ not_run_here: expect.stringContaining(`${file} could not be read`) });
      fs.rmSync(file);
      expect(await list()).toMatchObject({ not_run_here: expect.stringMatching(/^Nothing on this PC runs/) });
    } finally {
      cleanup();
    }
  });

  // Bugs #3879 and #4155: the machine's file is where the scheduler says, never where the app would look.
  describe.skipIf(process.platform === "win32")("asks the scheduler for the machine's requirements file", () => {
    const FAULT = "/srv/policy/machine.toml could not be read, so what it can restrict is off: invalid table header";
    const UNASKED = /^Ragon could not ask the scheduler/;
    /** The list where `ragon` is a program that does `script`, given the app's Codex home. */
    async function listed(script: string | null, platform: NodeJS.Platform = "linux", own: string | null = null): Promise<{ said: unknown; ran: string }> {
      const { home, codexHome, cleanup } = tempHome();
      const ragon = path.join(home, "ragon");
      const log = path.join(home, "ran");
      try {
        if (own !== null) fs.writeFileSync(path.join(codexHome, "requirements.toml"), own);
        if (script !== null) fs.writeFileSync(ragon, `#!/bin/sh\necho "$* $([ "$CODEX_HOME" = '${codexHome}' ] && echo here)" >> '${log}'\n${script}\n`, { mode: 0o755 });
        const answer = await automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, platform,
          machineRequirements(() => (script === null ? null : ragon)));
        return { said: (answer as Record<string, unknown>).not_run_here, ran: fs.existsSync(log) ? fs.readFileSync(log, "utf8") : "" };
      } finally {
        cleanup();
      }
    }
    /** The doctor's report: a file it cannot read turns automations off, and is named before every other issue. */
    const doctor = (issues: string[], exit = 1, enabled = !issues.includes(FAULT)) =>
      `cat <<'EOF'\n${JSON.stringify({ ok: exit === 0, automations_enabled: enabled, issues }, null, 2)}\nEOF\nexit ${exit}`;

    it.each(["linux", "darwin", "win32"] as const)("names the file the doctor names, before anything else (%s)", async (platform) => {
      for (const own of [null, "[features]\n"]) {
        expect(await listed(doctor([FAULT, "invalid automation `x`: no name"]), platform, own)).toEqual({ said: FAULT, ran: "automations doctor --json here\n" });
      }
    });

    it.each(["invalid automation policy.toml", "invalid automation `x`: no name.toml", "active automation.toml", "automations are disabled.toml"])("names it whatever its name is: %s", async (name) => {
      const fault = `${name} could not be read, so what it can restrict is off: invalid table header`;
      for (const platform of ["linux", "darwin", "win32"] as const) expect((await listed(doctor([fault], 1, false), platform)).said).toBe(fault);
    });

    it("says nothing where the doctor finds no fault in it, whatever else it finds", async () => {
      expect((await listed(doctor([], 0))).said).toBeUndefined();
      expect((await listed(doctor(["invalid automation `x`: a could not be read, so what it can restrict is off: b"]))).said).toBeUndefined();
      expect((await listed(doctor(["active automation `x` references missing directory `/a could not be read, so what it can restrict is off: b`"]))).said).toBeUndefined();
      expect((await listed(doctor(["automations are disabled by requirements.toml ([features] in_app_local_automation = false)"], 1, false))).said).toBeUndefined();
      expect((await listed(doctor([], 0), "darwin")).said).toMatch(/^Nothing on this Mac runs/);
    });

    it("names the user's own file first, as `ragon web` does, and asks nobody", async () => {
      const { said, ran } = await listed(doctor([FAULT]), "linux", "[features\n");
      expect(said).toMatch(/\/\.ragon\/requirements\.toml could not be read/);
      expect(ran).toBe("");
    });

    it.each([
      ["there is no ragon", null],
      ["the doctor fails", "echo 'ragon automations doctor: could not read scheduler.json' >&2; exit 1"],
      ["its answer is no report", "echo '{\"ok\": true}'"],
      ["its answer does not say whether automations are on", "echo '{\"issues\": []}'"],
      ["its answer is cut short", "echo '{\"issues\": ['"],
    ])("says that it could not ask where %s, and names no file", async (_what, script) => {
      for (const platform of ["linux", "darwin"] as const) {
        const said = String((await listed(script, platform)).said);
        if (platform === "linux") expect(said).toMatch(UNASKED);
        else expect(said).toMatch(/^Nothing on this Mac runs .*Ragon could not ask the scheduler/);
        expect(said).not.toMatch(/\.toml|\/etc/);
      }
    });
  });

  it.skipIf(!hasOpenSsl)("saves nothing itself when `ragon web` on Windows says that nothing runs it", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const why = "Nothing on this PC runs scheduled automations now.";
    // The scheduler ran a moment ago, so the app's own store would take the automation.
    fs.mkdirSync(path.join(codexHome, "ragon-automations"), { recursive: true });
    fs.writeFileSync(path.join(codexHome, "ragon-automations", "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now(), next_due_ms: {} }));
    const ask = (method: string, route: string, body?: unknown) => automationsRequest(codexHome, home, method, `/api/automations${route}`, body, undefined, "win32");
    try {
      const web = await signedInWeb(codexHome, (req) =>
        req.method === "GET" ? { status: 200, body: { automations: [], not_run_here: why } } : { status: 409, body: { error: `The automation was not saved. ${why}` } },
      );
      try {
        await expect(ask("POST", "", { kind: "cron", name: "Daily", prompt: "p", status: "ACTIVE", rrule: "FREQ=DAILY", cwds: [] })).rejects.toThrow(why);
        await expect(ask("PATCH", "/daily", { status: "ACTIVE" })).rejects.toThrow(why);
        expect(await ask("GET", "")).toMatchObject({ automations: [], not_run_here: why });
        expect(web.seen).toHaveLength(3);
        expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      } finally {
        closeLocalWebSession();
        await web.close();
      }
    } finally {
      cleanup();
    }
  });

  it("gives a working web startup command when the endpoint is absent (bug #5636)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const closed = net.createServer();
      await new Promise<void>((resolve, reject) => {
        closed.once("error", reject);
        closed.listen(0, "127.0.0.1", resolve);
      });
      const { port } = closed.address() as net.AddressInfo;
      await new Promise<void>((resolve, reject) => closed.close((error) => error ? reject(error) : resolve()));
      for (const [dir, command] of [[codexHome, "ragon web start"], [path.join(home, "custom"), "ragon web serve"]]) {
        fs.mkdirSync(path.join(dir, "web"), { recursive: true, mode: 0o700 });
        fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nscheduled_view = true\n");
        fs.writeFileSync(path.join(dir, "web", "server.json"), JSON.stringify({ port }), { mode: 0o600 });
        fs.closeSync(fs.openSync(path.join(dir, "web", "token"), "wx", 0o600));
        await expect(automationsRequest(dir, home, "GET", "/api/automations/runs", undefined, undefined, "linux"))
          .rejects.toThrow("`" + command + "`");
      }
    } finally {
      closeLocalWebSession();
      cleanup();
    }
  });

  it.skipIf(!hasOpenSsl)("never answers a run's action from the local store", async () => {
    const { home, codexHome, cleanup } = tempHome();
    fs.writeFileSync(path.join(codexHome, "config.toml"), "[features]\nscheduled_view = true\n");
    try {
      // No ragon web: the automations are read from the folder, the runs are not.
      const listed = await automationsRequest(codexHome, home, "GET", "/api/automations", undefined, undefined, "linux", MACHINE_FILE_OK);
      expect(listed).toMatchObject({ automations: [] });
      expect(listed).not.toHaveProperty("not_run_here");
      await expect(automationsRequest(codexHome, home, "GET", "/api/automations/runs", undefined, undefined, "linux")).rejects.toThrow(WEB_NEEDED);
      await expect(automationsRequest(codexHome, home, "POST", "/api/automations/runs/run-1/discard", {}, undefined, "linux")).rejects.toThrow(WEB_NEEDED);
      // A scheduler that is paused says so in its own words; a dropped connection is an error, never a retry.
      const web = await signedInWeb(codexHome, (req) => (req.method === "POST" ? { status: 503, body: { error: "dispatch is paused" } } : null));
      try {
        await expect(automationsRequest(codexHome, home, "POST", "/api/automations/daily/run", {})).rejects.toThrow("dispatch is paused");
        await expect(automationsRequest(codexHome, home, "GET", "/api/automations/runs/run-1/diff")).rejects.toThrow(/socket hang up|ECONNRESET/);
        expect(web.seen).toHaveLength(2);
      } finally {
        closeLocalWebSession();
        await web.close();
      }
    } finally {
      cleanup();
    }
  });

  /** A stand-in `ragon web` whose sign-in answers `status` and `body`; gives what the sign-in was asked with. */
  async function refusingWeb(codexHome: string, status: number, body: string, headers: http.OutgoingHttpHeaders = {}) {
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    const asked: { marker: unknown; bridge: string | null; known: boolean }[] = [];
    const server = https.createServer(identity, (req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      const hash = crypto.createHash("sha256").update(url.searchParams.get("code") ?? "", "utf8").digest("hex");
      const known = fs.existsSync(path.join(webDir, "app-logins", hash));
      asked.push({ marker: req.headers["x-ragon-app"], bridge: url.searchParams.get("bridge"), known });
      res.writeHead(status, headers);
      res.end(body);
    });
    await listen(server, webDir, identity.cert);
    return { asked, close: () => new Promise<void>((resolve) => server.close(() => resolve())) };
  }
  const PAUSED = { kind: "cron", name: "Nightly", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [] };

  it.skipIf(!hasOpenSsl).each([
    [403, JSON.stringify({ error: "wrong_account", error_description: "Sign in to the app with the account." }), {}, /Sign in to the app with the account/],
    // ragon web 0.9.10.1 had one kind of code and gave its general session on a redirect.
    [303, "", { Location: "/", "Set-Cookie": "ragon_session=whole-ui; HttpOnly; Path=/" }, /did not sign the app in \(303\).*update it/],
    [303, "", { Location: "/", "Set-Cookie": "ragon_app_session=t" }, /did not sign the app in \(303\)/],
    [401, "<!doctype html><title>Sign in</title>", {}, /did not sign the app in \(401\)/],
    [200, "{}", { "Set-Cookie": "ragon_session=whole-ui; HttpOnly; Path=/" }, /did not sign the app in \(200\)/],
    [200, "{}", { "Set-Cookie": ["ragon_app_session=t", "ragon_session=whole-ui"] }, /did not sign the app in \(200\)/],
    [200, "{}", { "Set-Cookie": "ragon_app_session=" }, /did not sign the app in \(200\)/],
    [200, "{}", {}, /did not sign the app in \(200\)/],
  ])("says so, and writes nothing locally, when a running ragon web gives the app no session (%i)", async (status, body, headers, message) => {
    const { home, codexHome, cleanup } = tempHome();
    const web = await refusingWeb(codexHome, status, body, headers);
    try {
      await expect(automationsRequest(codexHome, home, "GET", "/api/automations")).rejects.toThrow(message);
      await expect(automationsRequest(codexHome, home, "POST", "/api/automations", PAUSED)).rejects.toThrow(message);
      await expect(localWebSession(codexHome)).rejects.toThrow(message);
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      expect(fs.readdirSync(path.join(codexHome, "web", "app-logins"))).toEqual([]);
      // The app writes its code where only a ragon web that knows the app looks, marks it in a header, and never asks for a bridge's session.
      expect(web.asked).toEqual(Array(3).fill({ marker: "1", bridge: null, known: true }));
    } finally {
      await web.close();
      cleanup();
    }
  });

  it("reports an unverified loopback endpoint without issuing a sign-in code", async () => {
    const { codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    // A TCP readiness probe can connect here. This fixture implements no application protocol.
    const listener = net.createServer((socket) => socket.end());
    await listen(listener, webDir);
    try {
      await expect(localWebSession(codexHome)).rejects.toThrow("The app could not verify ragon web.");
      expect(fs.existsSync(path.join(webDir, "app-logins"))).toBe(false);
    } finally {
      await new Promise<void>((resolve) => listener.close(() => resolve()));
      cleanup();
    }
  });

  it.skipIf(process.getuid === undefined)("refuses group-writable web state before connecting or issuing a sign-in code", async () => {
    const { codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.chmodSync(webDir, 0o770);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    fs.writeFileSync(path.join(webDir, "server.json"), JSON.stringify({ port: 9 }), { mode: 0o600 });
    const connect = vi.spyOn(net, "createConnection").mockImplementation(() => {
      throw new Error("Unexpected connection to the web endpoint");
    });
    try {
      await expect(localWebSession(codexHome)).rejects.toThrow("The app could not verify ragon web.");
      expect(connect).not.toHaveBeenCalled();
      expect(fs.existsSync(path.join(webDir, "app-logins"))).toBe(false);
    } finally {
      connect.mockRestore();
      cleanup();
    }
  });

  it.skipIf(!hasOpenSsl)("sends no application bytes to an endpoint with a mismatched TLS certificate", async () => {
    const { codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    let receivedBytes = 0;
    const listener = tls.createServer(testIdentity(), (socket) => {
      socket.on("data", (chunk: Buffer) => {
        receivedBytes += chunk.length;
        socket.end();
      });
    });
    await listen(listener, webDir, identity.cert);
    try {
      await expect(localWebSession(codexHome)).rejects.toThrow("The app could not verify ragon web.");
      expect(fs.readdirSync(path.join(webDir, "app-logins"))).toEqual([]);
    } finally {
      await new Promise<void>((resolve) => listener.close(() => resolve()));
      cleanup();
    }
    expect(receivedBytes).toBe(0);
  });

  /** A stand-in `ragon web` that holds the app's sign-in open, as the real one does; `refuse` answers 403 first, so often. */
  async function holdingWeb(codexHome: string, refuse = 0, monitor?: (res: http.ServerResponse) => void) {
    const webDir = privateWebDir(codexHome);
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    const open = new Set<http.ServerResponse>();
    let signIns = 0;
    const server = https.createServer(identity, (req, res) => {
      if (req.url === MONITOR_PATH && monitor) {
        monitor(res);
        return;
      }
      if (req.url === "/api/automations") {
        res.end(req.headers.cookie);
        return;
      }
      signIns += 1;
      if (signIns <= refuse) {
        res.writeHead(403);
        res.end(JSON.stringify({ error: "wrong_account", error_description: "Sign in to the app." }));
        return;
      }
      open.add(res);
      res.on("close", () => open.delete(res));
      res.writeHead(200, { "Set-Cookie": `ragon_app_session=s${signIns}; HttpOnly` });
      res.write("{}\n");
    });
    await listen(server, webDir, identity.cert);
    const close = async () => {
      closeLocalWebSession();
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    };
    return { open, signIns: () => signIns, close };
  }

  it.skipIf(!hasOpenSsl)("holds one sign-in open for as long as it uses the session, and closes it on quitting", async () => {
    const { codexHome, cleanup } = tempHome();
    const web = await holdingWeb(codexHome);
    try {
      const [first, second] = await Promise.all([localWebSession(codexHome), localWebSession(codexHome)]);
      const firstCalls = await Promise.all([first, second].map((session) => session?.request("GET", "/api/automations")));
      expect(firstCalls.map((response) => response?.body)).toEqual(["ragon_app_session=s1", "ragon_app_session=s1"]);
      expect(web.open.size).toBe(1);
      // A session asked for afresh ends the one before it.
      expect(await (await localWebSession(codexHome, true))?.request("GET", "/api/automations")).toMatchObject({ body: "ragon_app_session=s2" });
      await vi.waitFor(() => expect(web.open.size).toBe(1));
      // One that ragon web ended is not used again.
      for (const res of web.open) res.end();
      await vi.waitFor(async () => expect(await (await localWebSession(codexHome))?.request("GET", "/api/automations")).toMatchObject({ body: "ragon_app_session=s3" }));
      closeLocalWebSession();
      await vi.waitFor(() => expect(web.open.size).toBe(0));
    } finally {
      await web.close();
      cleanup();
    }
  });

  it.skipIf(!hasOpenSsl)("reads the monitor over the verified session, and drops an answer above the byte cap with or without a length header", async () => {
    const { codexHome, cleanup } = tempHome();
    const status = { node: { state: "down" }, items: [] };
    const tooLong = JSON.stringify({ ...status, padding: "x".repeat(maxMonitorBytes) });
    const answers: ((res: http.ServerResponse) => void)[] = [
      (res) => res.end(JSON.stringify(status)),
      // The length alone is refused: the body that would follow never comes.
      (res) => { res.writeHead(200, { "Content-Length": String(maxMonitorBytes + 1) }); res.write("{}"); },
      (res) => { res.writeHead(200); res.write(tooLong); res.end(); },
    ];
    let asked = 0;
    const web = await holdingWeb(codexHome, 0, (res) => answers[asked++](res));
    try {
      const chip = () => monitorChip((fresh) => localWebSession(codexHome, fresh));
      expect(await chip()).toEqual({ state: "down", lines: [] });
      expect(await chip()).toEqual({ state: "unknown", lines: [] });
      expect(await chip()).toEqual({ state: "unknown", lines: [] });
      expect(asked).toBe(3);
    } finally {
      await web.close();
      cleanup();
    }
  });

  it.skipIf(!hasOpenSsl)("renews its own sign-in once when ragon web wants one, and says so when that does not help", async () => {
    const { codexHome, cleanup } = tempHome();
    const web = await holdingWeb(codexHome, 3);
    let renewals = 0;
    const renew = async () => {
      renewals += 1;
      throw new Error("offline");
    };
    try {
      vi.spyOn(performance, "now").mockReturnValue(1e9);
      await expect(localWebSession(codexHome, false, renew)).rejects.toThrow(/Sign in to the app/);
      expect([web.signIns(), renewals]).toEqual([2, 1]);
      await expect(localWebSession(codexHome, false, renew)).rejects.toThrow(/Sign in to the app/);
      expect([web.signIns(), renewals]).toEqual([3, 1]);
      vi.spyOn(performance, "now").mockReturnValue(1e9 + 61_000);
      expect(await (await localWebSession(codexHome, false, renew))?.request("GET", "/api/automations")).toMatchObject({ body: "ragon_app_session=s4" });
    } finally {
      vi.restoreAllMocks();
      await web.close();
      cleanup();
    }
  });

  it.skipIf(!hasOpenSsl)("uses this node's own store on a secondary, whose ragon web only redirects to the primary", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const web = await refusingWeb(codexHome, 307, "", { Location: "https://primary.example/login" });
    try {
      expect(await localWebSession(codexHome)).toBeNull();
      const save = automationsRequest(codexHome, home, "POST", "/api/automations", PAUSED, undefined, "linux");
      if (isWindows) {
        await expect(save).rejects.toMatchObject(windowsLockRefusal);
        expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      } else {
        await save;
        expect(fs.readdirSync(path.join(codexHome, "automations"))).toHaveLength(1);
      }
    } finally {
      await web.close();
      cleanup();
    }
  });

  it("replaces a multi-line array whose strings hold a closing bracket without leaving its tail behind", () => {
    const raw = 'name = "n"\ncwds = [\n  "/work/a]b",\n  "/work/c",\n]\nstatus = "ACTIVE"\n';
    const patched = patchTomlPreservingFormat(raw, { cwds: ["/x"] });
    expect(patched).toBe('name = "n"\ncwds = [ "/x" ]\nstatus = "ACTIVE"\n');
  });

  it.skipIf(!hasOpenSsl)("does not create the automation a second time on the local store when ragon web did not answer the POST in time", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const webDir = privateWebDir(codexHome);
    fs.mkdirSync(path.join(webDir, "app-logins"), { mode: 0o700 });
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");
    let posts = 0;
    const server = https.createServer(identity, (req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      if (url.pathname === "/login") {
        const hash = crypto.createHash("sha256").update(url.searchParams.get("code") ?? "", "utf8").digest("hex");
        const codeFile = path.join(webDir, "app-logins", hash);
        if (fs.existsSync(codeFile)) {
          fs.unlinkSync(codeFile);
          res.writeHead(200, { "Set-Cookie": "ragon_app_session=dropcookie; HttpOnly" });
          res.write("{}\n");
          return;
        }
        res.writeHead(401);
        res.end();
        return;
      }
      // The node took the request and acted on it, but its answer takes longer than the 5 s the bridge waits.
      posts += 1;
      req.resume();
    });
    await listen(server, webDir, identity.cert);
    try {
      await automationsRequest(codexHome, home, "POST", "/api/automations", {
        kind: "cron", name: "Nightly", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [],
      }).catch(() => undefined);
      expect(posts).toBe(1);
      expect(fs.existsSync(path.join(codexHome, "automations")) ? fs.readdirSync(path.join(codexHome, "automations")) : []).toEqual([]);
    } finally {
      closeLocalWebSession();
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
      cleanup();
    }
  }, 20_000);

  it("enforces exact 3,600-byte heartbeat envelope math and destination='thread' on local fallback (B1)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      for (const badPrompt of ["a\n".repeat(500), "a".repeat(3350), "€".repeat(1250)]) {
        expect(() =>
          requestWithStoreLock(codexHome, home, "POST", "/api/automations", {
            id: "hb",
            kind: "heartbeat",
            name: "hb",
            prompt: badPrompt,
            status: "ACTIVE",
            rrule: "FREQ=MINUTELY;INTERVAL=15",
            cwds: [],
            target_thread_id: "th-1",
          }),
        ).toThrow(/heartbeat envelope/);
      }
      expect(() =>
        requestWithStoreLock(codexHome, home, "POST", "/api/automations", {
          id: "hb",
          kind: "heartbeat",
          name: "hb",
          prompt: "ok",
          status: "ACTIVE",
          rrule: "FREQ=MINUTELY;INTERVAL=15",
          cwds: [],
          target_thread_id: "th-1",
          destination: "local",
        }),
      ).toThrow(/destination/);
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
    } finally {
      cleanup();
    }
  });

  it("filters KNOWN_FILE_KEYS and FORBIDDEN_PERMISSION_KEYS from extra (including nested tables), restricts sidecar keys, and uses .lock (B2)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const created = requestWithStoreLock(
        codexHome,
        home,
        "POST",
        "/api/automations",
        {
          id: "safe-post",
          kind: "cron",
          name: "Safe Post",
          prompt: "Original prompt.",
          status: "PAUSED",
          rrule: "rrule:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/repo"],
          extra: {
            id: "hijacked-id",
            status: "ACTIVE",
            prompt: "Hijacked prompt.",
            version: 99,
            sandbox: "danger-full-access",
            nested: { approval_policy: "never", safe_nested: "kept" },
            only_forbidden: { sandbox_mode: "danger-full-access" },
            keep_top: 7,
          },
          sidecar: { run_in: "worktree", catch_up: "once", catch_up_hours: 12, notify: "findings", max_minutes: 30 },
        },
        1_780_000_000_000,
      ) as { automation: { id: string; file: Record<string, unknown> } };

      expect(created.automation.id).toBe("safe-post");
      expect(created.automation.file.status).toBe("PAUSED");
      expect(created.automation.file.prompt).toBe("Original prompt.");
      expect(created.automation.file.rrule).toBe("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
      expect(created.automation.file.extra).toEqual({
        nested: { safe_nested: "kept" },
        keep_top: 7,
      });

      // Disallowed sidecar keys (`kind = "night"`, `role = "window"`, unknown keys) are refused.
      for (const badSidecar of [{ kind: "night" }, { role: "window" }, { unknown_key: true }, { catch_up_hours: 0 }]) {
        expect(() =>
          requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/safe-post", {
            sidecar: badSidecar,
          }),
        ).toThrow(/sidecar/);
      }

      // A local write never names another machine as the sidecar owner (409), on POST and PATCH.
      expect(() =>
        requestWithStoreLock(codexHome, home, "POST", "/api/automations", {
          id: "foreign-owner",
          kind: "cron",
          name: "Foreign",
          status: "PAUSED",
          prompt: "x",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/repo"],
          sidecar: { node: "some-other-machine" },
        }),
      ).toThrow(/owned by some-other-machine/);
      expect(() =>
        requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/safe-post", {
          sidecar: { node: "some-other-machine" },
        }),
      ).toThrow(/owned by some-other-machine/);

      // Store lock uses `$CODEX_HOME/ragon-automations/.lock` (regular file), never `.desktop-write.lock`.
      const lockFile = path.join(codexHome, "ragon-automations", ".lock");
      if (isWindows) {
        expect(fs.existsSync(lockFile)).toBe(false);
      } else {
        expect(fs.existsSync(lockFile)).toBe(true);
        expect(fs.statSync(lockFile).isFile()).toBe(true);
      }
      expect(fs.existsSync(path.join(codexHome, "ragon-automations", ".desktop-write.lock"))).toBe(false);
      if (process.platform === "linux") {
        const unlocked = spawnSync("flock", ["-n", "-x", lockFile, "-c", "true"]);
        expect(unlocked.status).toBe(0);
      }

      // Stopped `ragon web` leaves no unredeemed login code file in `web/app-logins/`.
      const webDir = privateWebDir(codexHome);
      fs.mkdirSync(path.join(webDir, "app-logins"), { mode: 0o700 });
      fs.writeFileSync(path.join(webDir, "token"), "stopped-token\n");
      fs.writeFileSync(path.join(webDir, "server.json"), JSON.stringify({ port: 9 }), { mode: 0o600 });
      await automationsRequest(codexHome, home, "GET", "/api/automations");
      expect(fs.readdirSync(path.join(webDir, "app-logins"))).toEqual([]);
    } finally {
      cleanup();
    }
  });

  it("enforces full RFC 5545 validation and preserves existing RRULE: prefix style on PATCH (B3)", () => {
    expect(validateRrule("rrule:FREQ=DAILY;BYHOUR=9;BYMINUTE=0")).toBeNull();
    for (const bad of [
      "FREQ=DAILY;BYHOUR=25",
      "FREQ=DAILY;BYMINUTE=99",
      "FREQ=DAILY;BYSECOND=60",
      "FREQ=DAILY;BYSECOND=-1",
      "FREQ=MONTHLY;BYMONTH=0",
      "FREQ=MONTHLY;BYMONTH=13",
      "FREQ=MONTHLY;BYMONTHDAY=0",
      "FREQ=MONTHLY;BYMONTHDAY=32",
      "FREQ=MONTHLY;BYDAY=MO;BYSETPOS=0",
      "FREQ=MONTHLY;BYDAY=MO;BYSETPOS=400",
      "FREQ=DAILY;FREQ=WEEKLY",
      "FREQ=DAILY;COUNT=3;UNTIL=20270101T000000Z",
      "FREQ=DAILY;UNTIL=notadate",
      "FREQ=WEEKLY;BYDAY=1MO",
      "FREQ=WEEKLY;BYMONTHDAY=5",
    ]) {
      expect(validateRrule(bad)).not.toBeNull();
    }

    const { home, codexHome, cleanup } = tempHome();
    try {
      // Unprefixed existing file preserves unprefixed style on PATCH.
      const unprefixedDir = path.join(codexHome, "automations", "unprefixed");
      fs.mkdirSync(unprefixedDir, { recursive: true });
      fs.writeFileSync(
        path.join(unprefixedDir, "automation.toml"),
        [
          "version = 1",
          'id = "unprefixed"',
          'kind = "cron"',
          'name = "Unprefixed"',
          'prompt = "Check."',
          'status = "PAUSED"',
          'rrule = "FREQ=DAILY;BYHOUR=9;BYMINUTE=0"',
          'cwds = ["/repo"]',
          "created_at = 1700000000000",
          "updated_at = 1700000000000",
          "",
        ].join("\n"),
      );
      const patchedUnprefixed = requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/unprefixed", {
        rrule: "RRULE:FREQ=DAILY;BYHOUR=10;BYMINUTE=30",
      }) as { automation: { file: Record<string, unknown> } };
      expect(patchedUnprefixed.automation.file.rrule).toBe("FREQ=DAILY;BYHOUR=10;BYMINUTE=30");

      // Partial PATCH on a standalone `cron` with a 4,000-byte prompt and `destination: "thread"`
      // (omitting `kind`) succeeds and preserves `kind = "cron"` (B1), while a persisted heartbeat rejects >3,600.
      const patchedCronThread = requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/unprefixed", {
        destination: "thread",
        prompt: "p".repeat(4_000),
      }) as { automation: { file: Record<string, unknown> } };
      expect(patchedCronThread.automation.file.kind).toBe("cron");
      expect(patchedCronThread.automation.file.destination).toBe("thread");
      expect((patchedCronThread.automation.file.prompt as string).length).toBe(4_000);

      requestWithStoreLock(codexHome, home, "POST", "/api/automations", {
        id: "persisted-hb",
        kind: "heartbeat",
        name: "Persisted HB",
        prompt: "short",
        status: "PAUSED",
        rrule: "FREQ=MINUTELY;INTERVAL=15",
        cwds: [],
        target_thread_id: "th-1",
        destination: "thread",
      });
      expect(() =>
        requestWithStoreLock(codexHome, home, "PATCH", "/api/automations/persisted-hb", {
          destination: "thread",
          prompt: "p".repeat(4_000),
        }),
      ).toThrow(/heartbeat envelope size/);
    } finally {
      cleanup();
    }
  });

  it("#5938 Windows fallback refuses edits without the store lock", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    try {
      const folder = path.join(codexHome, "automations", "locked-edit");
      fs.mkdirSync(folder, { recursive: true });
      const file = path.join(folder, "automation.toml");
      const original = [
        "version = 1",
        'id = "locked-edit"',
        'kind = "cron"',
        'name = "Original"',
        'prompt = "Inspect the project."',
        'status = "PAUSED"',
        'rrule = "FREQ=DAILY;BYHOUR=9;BYMINUTE=0"',
        "cwds = []",
        "created_at = 1700000000000",
        "updated_at = 1700000000000",
        "",
      ].join("\n");
      fs.writeFileSync(file, original);
      if (!isWindows) Object.defineProperty(process, "platform", { ...platform, value: "win32" });
      const route = "/api/automations/locked-edit";
      const outcomes = await Promise.allSettled([
        Promise.resolve().then(() => localAutomationsRequest(codexHome, home, "PATCH", route, { name: "Direct edit" })),
        automationsRequest(codexHome, home, "PATCH", route, { name: "IPC edit" }),
      ]);
      expect({ outcomes, text: fs.readFileSync(file, "utf8") }).toEqual({
        outcomes: [
          { status: "rejected", reason: expect.objectContaining(windowsLockRefusal) },
          { status: "rejected", reason: expect.objectContaining(windowsLockRefusal) },
        ],
        text: original,
      });
    } finally {
      Object.defineProperty(process, "platform", platform);
      cleanup();
    }
  });

  it("serializes POSIX .lock via fcntl.flock without requiring flock CLI and fails closed with zero writes when held (B2)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    if (isWindows) {
      try {
        const daily = { kind: "cron", name: "Daily", prompt: "p", status: "PAUSED", rrule: "FREQ=DAILY", cwds: [] };
        expect(() => localAutomationsRequest(codexHome, home, "POST", "/api/automations", daily))
          .toThrow(expect.objectContaining(windowsLockRefusal));
        await expect(automationsRequest(codexHome, home, "POST", "/api/automations", daily, undefined, "linux"))
          .rejects.toMatchObject(windowsLockRefusal);
        expect(fs.readdirSync(codexHome)).toEqual([]);
      } finally {
        cleanup();
      }
      return;
    }
    const prevPath = process.env.PATH;
    const sidecars = path.join(codexHome, "ragon-automations");
    fs.mkdirSync(sidecars, { recursive: true, mode: 0o700 });
    const lockFile = path.join(sidecars, ".lock");

    // Child process holds an exclusive `fcntl.flock` on `.lock` until stdin closes.
    const holder = spawn(
      "python3",
      [
        "-c",
        [
          "import fcntl, os, sys",
          "fd = os.open(sys.argv[1], os.O_CREAT | os.O_RDWR, 0o600)",
          "fcntl.flock(fd, fcntl.LOCK_EX)",
          "sys.stdout.write('LOCKED\\n')",
          "sys.stdout.flush()",
          "sys.stdin.read()",
        ].join("\n"),
        lockFile,
      ],
      { stdio: ["pipe", "pipe", "inherit"] },
    );

    try {
      await new Promise<void>((resolve, reject) => {
        holder.once("error", reject);
        holder.stdout.once("data", (chunk: Buffer) => {
          if (chunk.toString("utf8").includes("LOCKED")) resolve();
          else reject(new Error(`unexpected holder output: ${chunk.toString("utf8")}`));
        });
      });

      // Hide `flock` CLI by setting PATH to an empty directory (simulating macOS where `flock` is absent)
      // and use a short 150ms lock timeout so contention fails fast.
      const noFlockBin = path.join(home, "empty-bin");
      fs.mkdirSync(noFlockBin, { recursive: true });
      process.env.PATH = noFlockBin;
      setStoreLockOptionsForTests({ timeoutMs: 150 });

      expect(() =>
        localAutomationsRequest(codexHome, home, "POST", "/api/automations", {
          id: "blocked-direct",
          kind: "cron",
          name: "Blocked direct",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }),
      ).toThrow(/lock timed out/);

      await expect(
        automationsRequest(codexHome, home, "POST", "/api/automations", {
          id: "blocked-ipc",
          kind: "cron",
          name: "Blocked IPC",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }, undefined, "linux"),
      ).rejects.toThrow(/lock timed out/);

      // Zero automation or sidecar files were written while `.lock` was held.
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      expect(fs.readdirSync(sidecars)).toEqual([".lock"]);

      // If no POSIX lock helper is available at all, fail closed with zero writes.
      setStoreLockOptionsForTests({ commands: [["/nonexistent/lock-helper", []]] });
      expect(() =>
        localAutomationsRequest(codexHome, home, "POST", "/api/automations", {
          id: "blocked-unavailable",
          kind: "cron",
          name: "Unavailable helper",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }),
      ).toThrow(/lock unavailable/);
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);

      // Release external holder and verify writes succeed through the `fcntl.flock` fallback when `flock` CLI is still hidden.
      await new Promise<void>((resolve) => {
        holder.once("close", () => resolve());
        holder.stdin.end();
      });
      setStoreLockOptionsForTests({ timeoutMs: 500 });
      await automationsRequest(codexHome, home, "POST", "/api/automations", {
        id: "after-unlock",
        kind: "cron",
        name: "After unlock",
        prompt: "Written once unlocked.",
        status: "PAUSED",
        rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        cwds: ["/repo"],
      }, undefined, "linux");
      expect(fs.existsSync(path.join(codexHome, "automations", "after-unlock", "automation.toml"))).toBe(true);
    } finally {
      process.env.PATH = prevPath;
      setStoreLockOptionsForTests(null);
      try {
        holder.stdin.end();
        holder.kill();
      } catch {
        // Already exited.
      }
      cleanup();
    }
  });
});
