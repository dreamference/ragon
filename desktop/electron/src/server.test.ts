// The app-server's process as AppServer runs it, against a stand-in `ragon` (test-ragon.ts).

import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { afterEach, describe, expect, it, vi } from "vitest";
import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import { ChildProcess } from "../../shared/server";
import type { ForView } from "./api";
import { composePrompt } from "./ask";
import { AppServer } from "./server";
import { nodeScript, runningHolder, shellStandIn } from "./test-ragon";

describe("the app-server's process", () => {
  const saved = { CODEX_HOME: process.env.CODEX_HOME, RAGON_BIN: process.env.RAGON_BIN };
  afterEach(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  describe.skipIf(process.platform === "win32")("the update notice (tracker #3409)", () => {
    /** Starts the server on a stand-in `ragon` that writes `lines` on its stderr; resolves with what the window was told. */
    async function told(lines: string[], feature: boolean, appVersion: string | undefined): Promise<{ delivered: ForView[]; started: ReturnType<AppServer["start"]> }> {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-update-"));
      const home = path.join(dir, "home");
      fs.mkdirSync(home);
      fs.writeFileSync(path.join(home, "config.toml"), `[features]\ndesktop_update_notice = ${feature}\n`);
      process.env.CODEX_HOME = home;
      // The node's side: what the launcher writes when a newer release is out, and the version the app asked about.
      process.env.RAGON_BIN = nodeScript(dir, "ragon", `${lines.map((line) => `console.error(${JSON.stringify(line)});`).join("\n")}\nconsole.error("seen " + process.env.RAGON_DESKTOP_UPDATE_NOTICE_VERSION);\nsetTimeout(() => {}, 20000);\n`);
      const delivered: ForView[] = [];
      const server = new AppServer(null, { deliver: (message) => void delivered.push(message), busyChanged: () => {} }, { appVersion });
      try {
        const started = server.start();
        for (let i = 0; i < 500 && !delivered.some((message) => String(message.payload).startsWith("seen ")); i++) await new Promise((resolve) => setTimeout(resolve, 20));
        return { delivered, started };
      } finally {
        await server.stop();
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }

    it("tells the window the newer version the server's line names, and asks the node only for this app's own version", async () => {
      const { delivered } = await told(["ragon-desktop-update: 9.9.9"], true, "9.0.0");
      expect(delivered).toContainEqual({ channel: "desktop/update", payload: "9.9.9" });
      expect(delivered).toContainEqual({ channel: "work://stderr", payload: "seen 9.0.0" });
      expect(delivered.map((message) => message.payload)).not.toContain("ragon-desktop-update: 9.9.9");
    });

    it("hands the line on as plain stderr, and asks nothing of the node, when the notice is switched off", async () => {
      const { delivered } = await told(["ragon-desktop-update: 9.9.9"], false, "9.0.0");
      expect(delivered.some((message) => message.channel === "desktop/update")).toBe(false);
      expect(delivered).toContainEqual({ channel: "work://stderr", payload: "ragon-desktop-update: 9.9.9" });
      expect(delivered).toContainEqual({ channel: "work://stderr", payload: "seen undefined" });
    });
  });

  it.skipIf(process.platform === "win32")("closing its input throws nothing in this process", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-closed-"));
    process.env.CODEX_HOME = path.join(dir, "home");
    // Closes its stdin and lives on a while, as a server going down does.
    process.env.RAGON_BIN = nodeScript(dir, "ragon", 'require("fs").closeSync(0); setTimeout(() => {}, 3000);\n');
    const server = new AppServer(null, { deliver: () => {}, busyChanged: () => {} });
    const uncaught: unknown[] = [];
    const record = (error: unknown) => uncaught.push(error);
    process.on("uncaughtException", record);
    try {
      server.start();
      await new Promise((resolve) => setTimeout(resolve, 500));
      await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" } } }).catch(() => undefined);
      await new Promise((resolve) => setTimeout(resolve, 200));
      expect(uncaught).toEqual([]);
    } finally {
      process.off("uncaughtException", record);
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // A window may not have heard the last messages yet; the connection has.
  it("sends a window's approval only for what its request asks now", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-orders-"));
    process.env.CODEX_HOME = path.join(dir, "home");
    // Says what it is told to say, and what it hears back.
    process.env.RAGON_BIN = nodeScript(dir, "ragon", `
require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "initialized") for (const said of message.params?.say ?? []) console.log(JSON.stringify(said));
  if (message.method === "initialized") console.log(JSON.stringify({ method: "said", params: message.params?.tag }));
  else if (!message.method) console.log(JSON.stringify({ method: "heard", params: message }));
});
setTimeout(() => {}, 60000);
`);
    const told: { method?: string; params?: unknown }[] = [];
    const server = new AppServer(null, { deliver: (message) => { if (message.channel === "work://message") told.push(message.payload as object); }, busyChanged: () => {} });
    const heard = () => told.filter((message) => message.method === "heard").map((message) => message.params);
    const say = async (tag: string, messages: unknown[]) => {
      await server.send({ method: "initialized", params: { say: messages, tag } });
      for (let i = 0; i < 500 && !told.some((message) => message.method === "said" && message.params === tag); i++) await new Promise((resolve) => setTimeout(resolve, 10));
    };
    try {
      server.start();
      const accepted: unknown[] = [];
      for (const [index, order] of vectors.orders.entries()) {
        const { name, before, approve, seen, after, passes } = order;
        // Request ids are never used again.
        const id = 100 + index * 2;
        const own = <T,>(value: T): T => JSON.parse(JSON.stringify(value).replaceAll('"f1"', `"f-${index}"`).replaceAll('"c1"', `"c-${index}"`)
          .replaceAll('"id":7,', `"id":${id},`).replaceAll('"id":8,', `"id":${id + 1},`).replaceAll('"requestId":7}', `"requestId":${id}}`)) as T;
        await say(`before-${index}`, own(before));
        const accept = { id, result: { decision: "accept" }, seen: own(seen) };
        const answered = () => server.send(accept).then(() => true, () => false);
        if (!approve) expect(await answered(), name).toBe(false);
        expect(await server.send({ id, result: { decision: "accept" } }).then(() => true, () => false), `${name}: without what was shown`).toBe(false);
        const from = told.length;
        await say(`after-${index}`, own(after));
        expect(await server.send({ id, result: { decision: "accept" } }).then(() => true, () => false), `${name}: afterwards, without what was shown`).toBe(false);
        expect(await answered(), name).toBe(passes);
        if (passes) accepted.push({ id, result: { decision: "accept" } });
        if ((order as { waits?: boolean }).waits === false) expect(told.slice(from), name).toContainEqual({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: id } });
      }
      // A grant with a word of refusal beside it is not a refusal: the server would read the grant alone.
      const permissions = { network: { enabled: true } };
      await say("permissions", [{ id: 90, method: "item/permissions/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "p", permissions } }]);
      for (const decision of ["decline", "cancel", "abort", "denied"]) {
        await expect(server.send({ id: 90, result: { decision, permissions } }), decision).rejects.toThrow("this answer does not fit the request that waits");
      }
      await server.send({ id: 90, result: { permissions: {}, scope: "turn" } });
      accepted.push({ id: 90, result: { permissions: {}, scope: "turn" } });
      await say("end", []);
      expect(accepted.length).toBeGreaterThan(5);
      expect(heard()).toEqual(accepted);
    } finally {
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  /** The path variables the child process gets when the app runs on `platform` with only `pathVars` set. */
  async function childPaths(platform: NodeJS.Platform, pathVars: Record<string, string>, replyDelay = 0): Promise<{ resources: string; paths: Record<string, string> }> {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-path-"));
    const resources = path.join(dir, "resources");
    fs.mkdirSync(resources);
    const savedPaths = Object.entries(process.env).filter(([name]) => /^path$/i.test(name));
    const clear = () => Object.keys(process.env).filter((name) => /^path$/i.test(name)).forEach((name) => delete process.env[name]);
    const realPlatform = Object.getOwnPropertyDescriptor(process, "platform")!;
    const source = `
const paths = Object.fromEntries(Object.entries(process.env).filter(([name]) => /^path$/i.test(name)));
setTimeout(() => {
  console.log(JSON.stringify({ jsonrpc: "2.0", method: "paths", params: paths }));
  setTimeout(() => {}, 3000);
}, ${replyDelay});
`;
    // With an extension: by the rules of Windows no other name starts as it is.
    const standIn = nodeScript(dir, process.platform === "win32" ? "ragon" : "ragon.run", source);
    // By Node's own place, not `env node`: the child's PATH is what this looks at.
    if (process.platform !== "win32") fs.writeFileSync(standIn, `#!${process.execPath}\n${source}`);
    process.env.CODEX_HOME = path.join(dir, "home");
    // `//tmp/x` is the same file here, and a full name by the rules of Windows too.
    process.env.RAGON_BIN = process.platform === "win32" ? standIn : `/${standIn}`;
    const savedRoot = process.env.SystemRoot;
    if (process.platform !== "win32" && platform === "win32") process.env.SystemRoot = runningHolder(dir).root;
    let paths: Record<string, string> | null = null;
    const server = new AppServer(resources, {
      deliver: (message) => {
        const payload = message.payload as { method?: string; params?: Record<string, string> } | null;
        if (message.channel === "work://message" && payload?.method === "paths") paths = payload.params ?? {};
      },
      busyChanged: () => {},
    });
    try {
      clear();
      Object.assign(process.env, pathVars);
      Object.defineProperty(process, "platform", { ...realPlatform, value: platform });
      server.start();
      const reply = await vi.waitFor(() => {
        if (!paths) throw new Error("the stand-in did not answer");
        return paths;
      }, { timeout: 36_000 });
      return { resources, paths: reply };
    } finally {
      Object.defineProperty(process, "platform", realPlatform);
      clear();
      for (const [name, value] of savedPaths) process.env[name] = value;
      if (savedRoot === undefined) delete process.env.SystemRoot;
      else process.env.SystemRoot = savedRoot;
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  // The user named one program: whichever else is there is not it.
  it.each([false, true])("starts no other ragon where the one RAGON_BIN names is not there (bundledOnly: %s)", (bundledOnly) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-named-"));
    const [resources, bin, local] = ["resources", "bin", "local"].map((name) => path.join(dir, name));
    const ran = path.join(dir, "ran");
    for (const folder of [resources, bin, local]) {
      fs.mkdirSync(folder);
      fs.writeFileSync(path.join(folder, process.platform === "win32" ? "ragon.exe" : "ragon"), `#!/bin/sh\necho x >> '${ran}'\n`, { mode: 0o755 });
    }
    const missing = path.join(dir, "chosen", "ragon.exe");
    vi.stubEnv("PATH", `${bin}${path.delimiter}${process.env.PATH}`);
    vi.stubEnv("RAGON_INSTALL_DIR", local);
    vi.stubEnv("CODEX_HOME", path.join(dir, "home"));
    vi.stubEnv("RAGON_BIN", missing);
    const server = new AppServer(resources, { deliver: () => {}, busyChanged: () => {} }, { bundledOnly });
    try {
      expect(() => server.start()).toThrow(`RAGON_BIN names ${missing}, and there is no such program`);
      expect(fs.existsSync(ran)).toBe(false);
    } finally {
      server.stop();
      vi.unstubAllEnvs();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("returns a plain path for a stand-in under a linked temp directory (#6622)", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-alias-"));
    try {
      const target = path.join(fs.realpathSync.native(dir), "target");
      const alias = path.join(dir, "alias");
      fs.mkdirSync(path.join(target, "shell"), { recursive: true });
      fs.symlinkSync(target, alias, process.platform === "win32" ? "junction" : "dir");

      const standIn = nodeScript(path.join(alias, "shell"), "ragon", 'console.log("ready")');
      expect(standIn).toBe(path.join(target, "shell", path.basename(standIn)));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("starts a .cmd through the system's shell on Windows, whatever ComSpec says", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-shell-"));
    const shell = shellStandIn(dir, "ragon", 'console.log(JSON.stringify({ jsonrpc: "2.0", method: "answered" })); setTimeout(() => {}, 3000);\n');
    process.env.CODEX_HOME = path.join(dir, "home");
    process.env.RAGON_BIN = shell.script;
    const said: unknown[] = [];
    const server = new AppServer(null, { deliver: (message) => said.push(message.payload), busyChanged: () => {} });
    try {
      shell.within(() => server.start());
      for (let i = 0; i < 250 && said.length === 0; i++) await new Promise((resolve) => setTimeout(resolve, 20));
      expect(said[0]).toMatchObject({ method: "answered" });
    } finally {
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  });

  it("keeps the user's whole path on Windows, where the variable is named Path", async () => {
    const user = "C:\\Windows\\System32;C:\\Program Files\\Git\\cmd";
    const { resources, paths } = await childPaths("win32", { Path: user });
    expect(Object.values(paths)).toEqual([`${resources};${user}`]);
  }, 45_000);

  describe.skipIf(process.platform === "win32")("with delayed startup", () => {
    it("leaves a variable named Path alone off Windows (bug #5211)", async () => {
      const { resources, paths } = await childPaths("linux", { Path: "/not/it", PATH: "/usr/bin:/bin" }, 6_000);
      expect(paths).toEqual({ Path: "/not/it", PATH: `${resources}:/usr/bin:/bin` });
    }, 45_000);
  });

  it.skipIf(process.platform === "win32")("delivers trailing stderr and protocol lines flushed after exit", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-post-exit-it's "));
    process.env.CODEX_HOME = path.join(dir, "home");
    // A helper inherits stdout/stderr while the main process exits right away, and writes only once
    // the test has seen `exit` (the file `go`), so the lines are always trailing ones.
    const go = path.join(dir, "go");
    const standIn = path.join(dir, "ragon");
    fs.writeFileSync(
      standIn,
      [
        "#!/bin/sh",
        // The folder from "$0", never written into the script: a temporary path may hold a quote.
        'd=$(dirname "$0")',
        "(",
        '  while [ ! -e "$d/go" ]; do [ -d "$d" ] || exit 0; sleep 0.02; done',
        "  echo 'launcher crash detail' >&2",
        `  echo '{"jsonrpc":"2.0","method":"bye"}'`,
        ") &",
        "exit 1",
      ].join("\n") + "\n",
      { mode: 0o755 },
    );
    process.env.RAGON_BIN = standIn;
    const delivered: ForView[] = [];
    const server = new AppServer(null, {
      deliver: (msg) => {
        delivered.push(msg);
        if (msg.channel === "work://exit") fs.writeFileSync(go, "");
      },
      busyChanged: () => {},
    });
    try {
      server.start();
      await vi.waitFor(() => expect(delivered.length).toBeGreaterThanOrEqual(3), { timeout: 15_000 });
      const exitIndex = delivered.findIndex((m) => m.channel === "work://exit" && m.payload === 1);
      const stderrIndex = delivered.findIndex((m) => m.channel === "work://stderr" && m.payload === "launcher crash detail");
      const msgIndex = delivered.findIndex(
        (m) => m.channel === "work://message" && JSON.stringify(m.payload) === '{"jsonrpc":"2.0","method":"bye"}',
      );
      expect(exitIndex).toBeGreaterThanOrEqual(0);
      expect(stderrIndex).toBeGreaterThan(exitIndex);
      expect(msgIndex).toBeGreaterThan(exitIndex);
    } finally {
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 20_000);

  it("refuses PATH and local install fallbacks when bundledOnly is enabled and resources/ragon is missing", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-bundled-only-"));
    const resources = path.join(dir, "resources");
    const pathBin = path.join(dir, "bin");
    const home = path.join(dir, "home");
    const localBin = path.join(home, ".local", "bin");
    const exeName = process.platform === "win32" ? "ragon.exe" : "ragon";
    fs.mkdirSync(resources, { recursive: true });
    fs.mkdirSync(pathBin, { recursive: true });
    fs.mkdirSync(localBin, { recursive: true });
    fs.writeFileSync(path.join(pathBin, exeName), "#!/bin/sh\n", { mode: 0o755 });
    fs.writeFileSync(path.join(localBin, exeName), "#!/bin/sh\n", { mode: 0o755 });
    const prevPath = process.env.PATH;
    const prevHome = process.env.HOME;
    const prevInstall = process.env.RAGON_INSTALL_DIR;
    delete process.env.RAGON_BIN;
    process.env.PATH = pathBin;
    process.env.HOME = home;
    process.env.RAGON_INSTALL_DIR = localBin;
    process.env.CODEX_HOME = path.join(home, ".ragon");
    const server = new AppServer(resources, { deliver: () => {}, busyChanged: () => {} }, { bundledOnly: true });
    try {
      expect(() => server.start()).toThrow(/ragon is not installed/);
    } finally {
      server.stop();
      if (prevPath === undefined) delete process.env.PATH;
      else process.env.PATH = prevPath;
      if (prevHome === undefined) delete process.env.HOME;
      else process.env.HOME = prevHome;
      if (prevInstall === undefined) delete process.env.RAGON_INSTALL_DIR;
      else process.env.RAGON_INSTALL_DIR = prevInstall;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
  // A stand-in app-server that keeps the last settings it was sent and names them when they change, as the pinned
  // one does: a turn writes them down, `thread/settings/update` alone does not. It answers with what it received.
  const POLICY_SERVER = `
const fs = require("fs");
if (!process.argv.includes("app-server")) { console.log("off"); process.exit(0); }
if (process.env.RAGON_DESKTOP_APPROVAL_REVIEW === "1") console.error("ragon-desktop-approval-review-v1");
const file = require("path").join(process.env.CODEX_HOME, "stand-in-policy.json");
const saved = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : { chat: { approvalPolicy: "never", approvalsReviewer: "user", permissions: ":workspace" } };
const live = structuredClone(saved);
const say = (message) => console.log(JSON.stringify(message));
const named = ({ permissions, ...rest }) => ({ ...rest, activePermissionProfile: { id: permissions, extends: null } });
const change = (thread, next) => {
  const before = JSON.stringify(live[thread]);
  live[thread] = { ...live[thread], ...next };
  return before === JSON.stringify(live[thread]) ? null : { method: "thread/settings/updated", params: { threadId: thread, threadSettings: named(live[thread]) } };
};
require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  const thread = method === "thread/fork" ? "fork" : params.threadId;
  const input = params.input && params.input[0];
  // The policy changed by another program on the same thread, just before this request.
  if (input === "elsewhere" || input === "elsewhere, then refuse") {
    say(change(thread, { approvalPolicy: "untrusted", approvalsReviewer: "user" }));
    delete params.approvalPolicy;
  }
  // A turn the server refuses takes nothing from its request.
  if (input && input.endsWith("refuse")) return say({ id, error: { code: -32600, message: "no turn" } });
  if (method === "thread/fork") live.fork = { ...live[params.threadId] };
  const next = {};
  for (const key of ["approvalPolicy", "approvalsReviewer", "permissions"]) if (params[key]) next[key] = params[key];
  const updated = change(thread, next);
  if (method === "turn/start" || method === "thread/fork") {
    saved[thread] = live[thread];
    fs.writeFileSync(file, JSON.stringify(saved));
  }
  const opened = ["thread/start", "thread/resume", "thread/fork"].includes(method) ? { thread: { id: thread, cwd: "/work" }, ...named(live[thread]) } : {};
  say({ id, result: { ...opened, args: process.argv.slice(2), sent: params, policy: live[thread].approvalPolicy } });
  if (updated) say(updated);
});
`;
  type PolicyAnswer = { args: string[]; sent: Record<string, unknown>; policy: unknown; approvalsReviewer?: string; activePermissionProfile?: { id: string } };

  async function withPolicyServer(work: (ask: (method: string, params: object) => Promise<PolicyAnswer>, restart: (enabled?: boolean) => Promise<void>) => Promise<void>, enabled = true) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-policy-"));
    const home = path.join(dir, "home");
    fs.mkdirSync(home);
    fs.writeFileSync(path.join(home, "model_catalog.json"), JSON.stringify({ models: [{ slug: "local" }] }));
    process.env.CODEX_HOME = home;
    process.env.RAGON_BIN = nodeScript(dir, "ragon", POLICY_SERVER);
    const answers = new Map<number, (answer: PolicyAnswer) => void>();
    const start = async (on: boolean) => {
      fs.writeFileSync(path.join(home, "config.toml"), `model_provider = "ragon"\n[features]\napprove_for_me = ${on}\n[model_providers.ragon]\nbase_url = "http://127.0.0.1:9/v1"\n`);
      const server = new AppServer(null, {
        deliver: (msg) => {
          const answer = msg.channel === "work://message" ? msg.payload as { id?: number; result: PolicyAnswer } : null;
          if (answer?.id !== undefined) answers.get(answer.id)?.(answer.result ?? { args: [], sent: {}, policy: "refused" });
        },
        busyChanged: () => {},
      });
      server.start();
      if (on) await expect.poll(() => server.approvalReviewStatus(), { timeout: 10_000 }).toBe(true);
      return server;
    };
    let server = await start(enabled);
    let id = 0;
    try {
      await work(
        async (method, params) => {
          const mine = ++id;
          const answered = new Promise<PolicyAnswer>((resolve) => answers.set(mine, resolve));
          await server.send({ id: mine, method, params });
          return answered;
        },
        async (on = true) => {
          server.stop();
          server = await start(on);
        },
      );
    } finally {
      await server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
  const turn = (permissions: string, threadId = "chat") => ({ threadId, input: [], permissions });

  it("gives a thread its own approval policy back when it leaves Approve for me", async () => {
    await withPolicyServer(async (ask, restart) => {
      expect((await ask("thread/resume", { threadId: "chat" })).policy).toBe("never");
      const reviewed = await ask("turn/start", turn(":approve-for-me"));
      expect(reviewed.sent).toMatchObject({ permissions: ":workspace", approvalsReviewer: "auto_review", approvalPolicy: "on-request" });
      // The probe the reviewer takes loads no shell profile, also when the model does not say so.
      expect(reviewed.args.join(" ")).toContain("-c allow_login_shell=false");
      // A fork is out of the mode: it takes the earlier policy along, and its first turn carries it.
      expect((await ask("thread/fork", { threadId: "chat" })).policy).toBe("never");
      const left = await ask("turn/start", turn(":workspace"));
      expect([left.sent.approvalsReviewer, left.policy]).toEqual(["user", "never"]);
      expect((await ask("turn/start", turn(":workspace", "fork"))).policy).toBe("never");

      // Left in the mode, then the app restarted, once with the switch off: the server resumes on the mode's policy.
      for (const on of [true, false]) {
        // The app opens a thread before its first turn after a start: the server knows no thread until then.
        expect((await ask("thread/resume", { threadId: "chat" })).policy).toBe("never");
        await ask("turn/start", turn(":approve-for-me"));
        await restart(on);
        expect((await ask("thread/resume", { threadId: "chat" })).policy).toBe("on-request");
        expect((await ask("turn/start", turn(":workspace"))).policy).toBe("never");
        await restart(true);
      }

      // A policy chosen since is the thread's own: the earlier one is not put back over it.
      await ask("turn/start", { ...turn(":workspace"), approvalPolicy: "untrusted" });
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("untrusted");
    });
  }, 60_000);

  it("forgets the earlier approval policy once the server has taken it back (#1048)", async () => {
    await withPolicyServer(async (ask, restart) => {
      await ask("thread/resume", { threadId: "chat" });
      await ask("turn/start", turn(":approve-for-me"));
      // A refused turn confirms nothing: the next one still carries the earlier policy.
      expect((await ask("turn/start", { ...turn(":workspace"), input: ["refuse"] })).policy).toBe("refused");
      const back = await ask("turn/start", turn(":workspace"));
      expect([back.sent.approvalPolicy, back.policy]).toEqual(["never", "never"]);
      // Confirmed: no later turn sends it again, so a policy set elsewhere since then stays.
      expect((await ask("turn/start", turn(":workspace"))).sent).not.toHaveProperty("approvalPolicy");
      await ask("turn/start", { ...turn(":workspace"), input: ["elsewhere"] });
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("untrusted");
      await restart();
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("untrusted");
    });
  }, 60_000);

  it("keeps the earlier approval policy when the mode is chosen again before the server answered (#1048)", async () => {
    await withPolicyServer(async (ask) => {
      await ask("thread/resume", { threadId: "chat" });
      await ask("turn/start", turn(":approve-for-me"));
      await Promise.all([ask("turn/start", turn(":workspace")), ask("turn/start", turn(":approve-for-me"))]);
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("never");
    });
  }, 60_000);

  it("gives a waiting message the approval mode chosen for it, in both directions (#1048)", async () => {
    await withPolicyServer(async (ask) => {
      const settings = (permissions: string) => ask("thread/settings/update", { threadId: "chat", permissions });
      await ask("thread/resume", { threadId: "chat" });
      expect((await settings(":approve-for-me")).sent).toEqual({ threadId: "chat", permissions: ":workspace", approvalsReviewer: "auto_review", approvalPolicy: "on-request" });
      expect((await settings(":workspace")).sent).toEqual({ threadId: "chat", permissions: ":workspace", approvalsReviewer: "user", approvalPolicy: "never" });
      // The server writes it down with a turn only, so the first one carries it again, and no later one.
      expect((await ask("turn/start", turn(":workspace"))).sent.approvalPolicy).toBe("never");
      expect((await ask("turn/start", turn(":workspace"))).sent).not.toHaveProperty("approvalPolicy");
    });
    await withPolicyServer(async (ask) => {
      await expect(ask("thread/settings/update", { threadId: "chat", permissions: ":approve-for-me" })).rejects.toThrow("feature switch");
    }, false);
  }, 60_000);

  it("keeps the earlier approval policy over a restart until a turn has carried it (#1048)", async () => {
    const granular = { granular: { sandbox_approval: false, rules: true, skill_approval: true, request_permissions: true, mcp_elicitations: true } };
    for (const own of ["never", granular]) {
      await withPolicyServer(async (ask, restart) => {
        await ask("thread/resume", { threadId: "chat" });
        await ask("turn/start", { ...turn(":workspace"), approvalPolicy: own });
        await ask("turn/start", turn(":approve-for-me"));
        expect((await ask("thread/settings/update", { threadId: "chat", permissions: ":workspace" })).policy).toEqual(own);
        await restart();
        // The server wrote nothing down and is in the mode again. The page is not told so: the mode was left.
        const opened = await ask("thread/resume", { threadId: "chat" });
        expect(opened.policy).toBe("on-request");
        expect([opened.activePermissionProfile?.id, opened.approvalsReviewer]).toEqual([":workspace", "user"]);
        const first = await ask("turn/start", turn(":workspace"));
        expect([first.sent.approvalsReviewer, first.policy]).toEqual(["user", own]);
        await restart();
        expect((await ask("thread/resume", { threadId: "chat" })).policy).toEqual(own);
        expect((await ask("turn/start", turn(":workspace"))).sent).not.toHaveProperty("approvalPolicy");
      });
    }
  }, 60_000);

  it("drops the earlier approval policy for a newer one that comes while it waits to go back (#1048)", async () => {
    await withPolicyServer(async (ask, restart) => {
      // Changed by another program while the chat is in the mode, and the turn that carried the earlier one failed.
      await ask("thread/resume", { threadId: "chat" });
      await ask("turn/start", turn(":approve-for-me"));
      expect((await ask("turn/start", { ...turn(":workspace"), input: ["elsewhere, then refuse"] })).policy).toBe("refused");
      const next = await ask("turn/start", turn(":workspace"));
      expect(next.sent).not.toHaveProperty("approvalPolicy");
      expect(next.policy).toBe("untrusted");

      // Changed after the server took the earlier one, before a turn carried it.
      await ask("turn/start", { ...turn(":workspace"), approvalPolicy: "never" });
      await ask("turn/start", turn(":approve-for-me"));
      await ask("thread/settings/update", { threadId: "chat", permissions: ":workspace" });
      await ask("turn/start", { ...turn(":workspace"), input: ["elsewhere, then refuse"] });
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("untrusted");
      await restart();
      expect((await ask("thread/resume", { threadId: "chat" })).policy).toBe("untrusted");
      expect((await ask("turn/start", turn(":workspace"))).policy).toBe("untrusted");
    });
  }, 60_000);

  it("changes no approval policy and no shell with the Approve for me switch off", async () => {
    await withPolicyServer(async (ask) => {
      await ask("thread/resume", { threadId: "chat" });
      const plain = await ask("turn/start", turn(":workspace"));
      expect(plain.sent).not.toHaveProperty("approvalPolicy");
      expect(plain.sent).not.toHaveProperty("approvalsReviewer");
      expect(plain.args.join(" ")).not.toContain("allow_login_shell");
      await expect(ask("turn/start", turn(":approve-for-me"))).rejects.toThrow("feature switch");
    }, false);
  }, 60_000);
});

// On Windows a `.cmd` is started through cmd.exe, so the process held here is the shell: killing it
// alone leaves the program behind it running (ragon-tracker#2533).
describe("stopping a child", () => {
  async function removeStoppingChildFixture(dir: string): Promise<void> {
    await fs.promises.rm(dir, { recursive: true, force: true, maxRetries: 10 });
  }

  it("cleans up the stopping-child fixture after a transient sharing violation (#7050)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-tree-"));
    const removeSync = fs.rmSync;
    const remove = vi.spyOn(fs, "rmSync").mockImplementation((target, options) => {
      if (target === dir) throw Object.assign(new Error("fixture folder still held"), { code: "EBUSY" });
      return removeSync(target, options);
    });
    const removal = vi.spyOn(fs.promises, "rm");
    try {
      await removeStoppingChildFixture(dir);
      expect(removal).toHaveBeenCalledWith(dir, { recursive: true, force: true, maxRetries: 10 });
      expect(fs.existsSync(dir)).toBe(false);
    } finally {
      removal.mockRestore();
      remove.mockRestore();
      removeSync(dir, { recursive: true, force: true });
    }
  });

  // Its end is its close: on Windows the holder, and with it what it held, such as the folders above a script, is gone
  // a moment after the kill, and only then can they be removed (tracker #4181).
  it("settles its stop when the child has closed, not at the kill", async () => {
    const child = Object.assign(new EventEmitter(), { pid: 1, stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(), kill: vi.fn(() => true) });
    const exits: (number | null)[] = [];
    const server = new ChildProcess({ file: "fixture-program", args: [] }, { line: () => {}, stderr: () => {}, exit: (code) => exits.push(code) }, { spawn: () => child as never });
    server.start();
    let settled = false;
    const stopped = Promise.resolve(server.stop()).then(() => { settled = true; });
    expect(child.kill).toHaveBeenCalledOnce();
    expect(exits).toEqual([null]);
    expect(server.running).toBe(false);
    child.emit("exit", null, "SIGKILL");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(settled).toBe(false);
    child.emit("close", null, "SIGKILL");
    await stopped;
    expect(exits).toEqual([null]);
    await expect(Promise.resolve(server.stop())).resolves.toBeUndefined();
  });

  // Windows, `Hold`: with a script everything its shell started ends, with a program only itself.
  it.skipIf(process.platform === "win32")("ends what was held with it", async () => {
    // By its full name: TMPDIR is a link on a Mac, and Windows' rules want the program's own path.
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-hold-")));
    const holder = runningHolder(dir);
    const program = `/${nodeScript(dir, "ragon", "setInterval(() => {}, 1000);\n")}`;
    const shell = shellStandIn(dir, "script", "setInterval(() => {}, 1000);\n");
    const realPlatform = Object.getOwnPropertyDescriptor(process, "platform")!;
    const servers: ChildProcess[] = [];
    const pids: number[] = [];
    try {
      for (const file of [shell.script, program]) {
        const exits: (number | null)[] = [];
        let pid = 0;
        const server = new ChildProcess({ file, args: [] }, { line: () => {}, stderr: () => {}, exit: (code) => exits.push(code), started: (id) => pids.push(pid = id) });
        servers.push(server);
        shell.within(() => server.start());
        for (let i = 0; i < 250 && !pid; i++) await new Promise((resolve) => setTimeout(resolve, 20));
        // The program's own, not the holder's: `ragon` leaves notes under it.
        expect(server.pid).toBe(pid);
        expect(pid).toBeGreaterThan(0);
        server.stop();
        expect(exits).toEqual([null]);
        expect(server.running).toBe(false);
      }
      expect(holder.told().map(({ hold, script }) => [hold, script])).toEqual([["tree", shell.script], ["server", ""]]);
    } finally {
      Object.defineProperty(process, "platform", realPlatform);
      for (const server of servers) await server.stop();
      for (const pid of pids) try { process.kill(pid, "SIGKILL"); } catch { /* Ended. */ }
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  });

  it.runIf(process.platform === "win32")("leaves no program behind a .cmd", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-tree-"));
    const pidFile = path.join(dir, "pid");
    const standIn = nodeScript(dir, "ragon", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
    const running = (pid: number) => {
      try {
        process.kill(pid, 0);
        return true;
      } catch {
        return false;
      }
    };
    const server = new ChildProcess({ file: standIn, args: [] }, { line: () => {}, stderr: () => {}, exit: () => {} });
    let pid = 0;
    try {
      server.start();
      for (let i = 0; i < 500 && !pid; i++) {
        await new Promise((resolve) => setTimeout(resolve, 20));
        if (fs.existsSync(pidFile)) pid = Number(fs.readFileSync(pidFile, "utf8"));
      }
      expect(pid).toBeGreaterThan(0);
      server.stop();
      for (let i = 0; i < 250 && running(pid); i++) await new Promise((resolve) => setTimeout(resolve, 20));
      expect(running(pid)).toBe(false);
    } finally {
      await server.stop();
      if (pid && running(pid)) process.kill(pid);
      await removeStoppingChildFixture(dir);
    }
  });
});

describe("the time limit of composing a prompt", () => {
  const realPlatform = Object.getOwnPropertyDescriptor(process, "platform")!;
  afterEach(() => {
    Object.defineProperty(process, "platform", realPlatform);
    vi.unstubAllEnvs();
  });

  it.skipIf(process.platform === "win32")("starts nothing where Windows does not hold the program, and says what to do", async () => {
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-compose-")));
    const ragon = `/${path.join(dir, "ragon.cmd")}`;
    const ran = path.join(dir, "ran");
    fs.writeFileSync(ragon, `#!/bin/sh\necho x > '${ran}'\nexec sleep 5\n`, { mode: 0o755 });
    // With the platform stood in there is no PowerShell; a start without it would run the shell that ComSpec names.
    vi.stubEnv("comspec", ragon);
    Object.defineProperty(process, "platform", { ...realPlatform, value: "win32" });
    await expect(composePrompt(ragon, "work", path.join(dir, "cwd"), process.env, 2000)).rejects.toThrow("so Ragon did not start it");
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(fs.existsSync(ran)).toBe(false);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it.runIf(process.platform === "win32")("leaves no program behind a .cmd", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-compose-"));
    const pidFile = path.join(dir, "pid");
    const ragon = nodeScript(dir, "ragon", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
    await expect(composePrompt(ragon, "work", path.join(dir, "cwd"), process.env, 5000)).rejects.toThrow("took too long");
    const pid = Number(fs.readFileSync(pidFile, "utf8"));
    expect(() => process.kill(pid, 0)).toThrow();
    await fs.promises.rm(dir, { recursive: true, force: true, maxRetries: 10 });
  });
});
