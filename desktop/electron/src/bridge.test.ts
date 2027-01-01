// The six cases of `ragon-desktop-bridge`'s tests, kept as they were when the bridge was Rust. The
// policy itself is held to `ragon web`'s conformance cases in policy.test.ts.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { countsAsOn } from "./airgapped";
import { busyMarker, BusyTracker, classify, clearSlowerMode, codexHome, findAdminTool, findRagon, HeartbeatTurns, levelWithoutRagon, noRagon, oldHome, oldHomeNotice, servedModel, slowerMode } from "./bridge";
import { remoteSessionsEnabled, remoteSessionsRequest } from "./remote-sessions";
import { vetOutgoing as vet, type PromptSource } from "../../shared/policy";

/** No prompt is named in these cases, and no thread is an Ask thread. */
const NO_PROMPTS: PromptSource = {
  composed: () => {
    throw new Error("no prompt is composed here");
  },
  newScratchFolder: () => {
    throw new Error("no folder is made here");
  },
  scratchFolderOf: () => null,
  airgappedOn: () => false,
  repoCheckout: () => null,
  repoThreadCwd: () => null,
  repoThreadFullAccess: () => false,
  isBridge: () => false,
};
const vetOutgoing = (message: unknown, pending: Set<string>) => vet(message, pending, NO_PROMPTS);

describe("the bridge", () => {
  it("tells apart what the server writes", () => {
    expect(classify('{"id":3,"result":{}}')[0]).toEqual({ kind: "response" });
    expect(classify('{"id":"a","error":{"code":-1,"message":"x"}}')[0]).toEqual({ kind: "response" });
    expect(classify('{"id":7,"method":"item/commandExecution/requestApproval","params":{}}')[0]).toEqual({
      kind: "serverRequest", key: "7", method: "item/commandExecution/requestApproval",
    });
    expect(classify('{"method":"turn/started","params":{"threadId":"t"}}')[0]).toEqual({ kind: "notification", method: "turn/started" });
    // The launcher's waiting dots on stdout, or anything else that is not a message.
    expect(classify("Waiting for the model server.....")[0].kind).toBe("notProtocol");
    expect(classify("[1,2]")[0].kind).toBe("notProtocol");
    expect(classify('{"id":1}')[0].kind).toBe("notProtocol");
  });

  it("lets only allowed methods out", () => {
    const pending = new Set<string>();
    expect(() => vetOutgoing({ id: 1, method: "turn/start", params: { threadId: "t", input: [] } }, pending)).not.toThrow();
    for (const method of ["feedback/upload", "account/login/start", "remoteControl/enable", "thread/realtime/start", "userVerification/enroll", "account/bedrock/setup"]) {
      expect(() => vetOutgoing({ id: 2, method, params: {} }, pending), method).toThrow();
    }
    expect(() => vetOutgoing({ method: "initialized" }, pending)).not.toThrow();
    expect(() => vetOutgoing({ method: "thread/realtime/appendText" }, pending)).toThrow();
    expect(() => vetOutgoing([1], pending)).toThrow();
    // The JSON-RPC field the app-server does not speak is dropped.
    expect(vetOutgoing({ jsonrpc: "2.0", id: 1, method: "thread/list", params: {} }, pending)).toEqual({ id: 1, method: "thread/list", params: {} });
  });

  it("never gives a thread a prompt, provider or policy from the window", () => {
    const pending = new Set<string>();
    for (const method of ["thread/start", "thread/resume", "thread/fork"]) {
      const vetted = vetOutgoing({
        id: 1, method, params: {
          threadId: "t", cwd: "/w", model: "m",
          baseInstructions: "be someone else", developerInstructions: "x",
          modelProvider: "openai", config: { sandbox_mode: "danger-full-access" }, personality: "friendly",
        },
      }, pending);
      expect(Object.keys(vetted.params as object).sort()).toEqual(["cwd", "model", "threadId"]);
    }
  });

  it("answers only a waiting server request, and only once", () => {
    const pending = new Set(["7", '"s"']);
    expect(() => vetOutgoing({ id: 7, result: { decision: "accept" } }, pending)).not.toThrow();
    expect(() => vetOutgoing({ id: 7, result: { decision: "accept" } }, pending)).toThrow();
    expect(() => vetOutgoing({ id: 8, result: { decision: "accept" } }, pending)).toThrow();
    // A string id is a different id from the number with the same digits.
    expect(() => vetOutgoing({ id: "7", result: {} }, pending)).toThrow();
    expect(() => vetOutgoing({ id: "s", error: { code: -32601, message: "not handled" } }, pending)).not.toThrow();
  });

  it("keeps the marker exactly while a turn runs", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-bridge-"));
    const marker = busyMarker(dir, 4242);
    expect(marker).toBe(path.join(dir, "night", "busy", "4242"));
    const busy = new BusyTracker();
    expect(busy.observe("turn/started", { threadId: "a", turn: {} })).toBe(true);
    expect(busy.observe("turn/started", { threadId: "b" })).toBe(true);
    expect(busy.observe("item/agentMessage/delta", { threadId: "a" })).toBe(false);
    expect(busy.observe("turn/started", undefined)).toBe(false);
    busy.syncMarker(marker);
    expect(fs.readFileSync(marker, "utf8")).toBe('{"threads":["a","b"]}');
    expect(busy.observe("turn/completed", { threadId: "a" })).toBe(true);
    expect(busy.observe("thread/closed", { threadId: "b" })).toBe(true);
    expect(busy.isBusy).toBe(false);
    // What the server says of a thread this app does not follow counts for the thread, not for the marker.
    expect(busy.observe("thread/status/changed", { threadId: "c", status: { type: "active", activeFlags: [] } })).toBe(false);
    expect([busy.isWorking("c"), busy.isWorking("a"), busy.isBusy]).toEqual([true, false, false]);
    expect(busy.observe("thread/status/changed", { threadId: "c", status: { type: "idle" } })).toBe(false);
    expect(busy.isWorking("c")).toBe(false);
    busy.syncMarker(marker);
    expect(fs.existsSync(marker)).toBe(false);
    // Removing a marker that is already gone is not an error.
    expect(() => busy.syncMarker(marker)).not.toThrow();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("reads the Slower mode label the launcher left, and nothing when it is missing or empty", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-bridge-slower-"));
    expect(slowerMode(dir)).toBeNull();
    fs.writeFileSync(path.join(dir, "slower_mode.txt"), "");
    expect(slowerMode(dir)).toBeNull();
    fs.writeFileSync(path.join(dir, "slower_mode.txt"), "Slower mode: the node's Mac is older Apple silicon.\n");
    expect(slowerMode(dir)).toBe("Slower mode: the node's Mac is older Apple silicon.");
    clearSlowerMode(dir);
    expect(slowerMode(dir)).toBeNull();
    expect(() => clearSlowerMode(dir)).not.toThrow();
    // The launcher writes it after the server started: a read then sees it.
    fs.writeFileSync(path.join(dir, "slower_mode.txt"), "Older-Mac mode: x\n");
    expect(slowerMode(dir)).toBe("Older-Mac mode: x");
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("names the catalog's first model as the served one", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-bridge-model-"));
    expect(servedModel(dir)).toBeNull();
    fs.writeFileSync(path.join(dir, "model_catalog.json"), '{"models":[{"id":"x","slug":"RadixArk/Qwen3.8-27B-NVFP4"}]}');
    expect(servedModel(dir)).toBe("RadixArk/Qwen3.8-27B-NVFP4");
    fs.writeFileSync(path.join(dir, "model_catalog.json"), '{"models":[]}');
    expect(servedModel(dir)).toBeNull();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  // Each system's own paths, on whatever system this runs (#4179).
  it.each([
    { platform: "linux" as const, rules: path.posix, top: "/t", name: "ragon" },
    { platform: "darwin" as const, rules: path.posix, top: "/t", name: "ragon" },
    { platform: "win32" as const, rules: path.win32, top: "D:\\t", name: "ragon.exe" },
  ])("finds ragon bundled beside the app before the one on PATH, and never a bare codex, by the rules of $platform", ({ platform, rules, top, name }) => {
    const [resources, bin] = [rules.join(top, "resources"), rules.join(top, "bin")];
    const present = new Set([rules.join(bin, "codex")]);
    const find = (from: string | null, env: NodeJS.ProcessEnv, bundledOnly = false) => findRagon(from, env, platform, { bundledOnly, isFile: (file) => present.has(file) });
    const env = { PATH: ["relative", "", rules.join(top, "other"), bin].join(rules.delimiter), HOME: top };
    expect(find(resources, env)).toBeNull();
    present.add(rules.join(bin, name));
    expect(find(resources, env)).toBe(rules.join(bin, name));
    // Packaged audit (`bundledOnly: true`) refuses PATH and the installer's folder when resources/ragon is missing,
    // while still honoring an explicit RAGON_BIN override (e.g. egress_audit.py).
    const local = platform === "win32" ? rules.join(top, "Programs", "Ragon", "bin") : rules.join(top, ".local", "bin");
    present.add(rules.join(local, name));
    const installed = { ...env, LOCALAPPDATA: top, RAGON_INSTALL_DIR: bin };
    expect(find(resources, installed, true)).toBeNull();
    expect(find(resources, { ...env, RAGON_BIN: rules.join(bin, name) }, true)).toBe(rules.join(bin, name));
    expect(find(resources, { ...env, RAGON_BIN: rules.join(bin, "missing") }, true)).toBeNull();
    // Where the installer puts it, when PATH has none.
    expect(find(null, { HOME: top, LOCALAPPDATA: top, PATH: rules.join(top, "nowhere") })).toBe(rules.join(local, name));
    expect(find(null, { PATH: rules.join(top, "nowhere") })).toBeNull();
    // Windows (Phase 3 item 12): where install.ps1 was told to put it.
    if (platform === "win32") expect(find(null, { RAGON_INSTALL_DIR: bin })).toBe(rules.join(bin, name));
    present.add(rules.join(resources, "app.asar.unpacked", name));
    expect(find(resources, env)).toBe(rules.join(resources, "app.asar.unpacked", name));
    present.add(rules.join(resources, name));
    expect(find(resources, env)).toBe(rules.join(resources, name));
    expect(find(resources, env, true)).toBe(rules.join(resources, name));
    expect(find(resources, { ...env, RAGON_BIN: rules.join(bin, name) })).toBe(rules.join(bin, name));
    // The one the user named, or none: not the one bundled, on PATH or installed.
    const missing = { ...installed, RAGON_BIN: rules.join(bin, "missing") };
    expect(find(resources, missing)).toBeNull();
    expect(noRagon(undefined, missing)).toContain(missing.RAGON_BIN);
    // Whether that one's air gap is on cannot be asked, so it counts as on; where nothing is installed there is none.
    expect(countsAsOn(levelWithoutRagon(missing))).toBe(true);
    expect(countsAsOn(levelWithoutRagon({}))).toBe(false);
  });

  it("finds real files by the rules of the system it runs on", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-find-"));
    const [resources, bin] = [path.join(dir, "resources"), path.join(dir, "bin")];
    const name = process.platform === "win32" ? "ragon.exe" : "ragon";
    // A folder of that name is no program.
    fs.mkdirSync(path.join(resources, name), { recursive: true });
    fs.mkdirSync(bin);
    try {
      expect(findRagon(resources, { PATH: bin, HOME: dir })).toBeNull();
      fs.writeFileSync(path.join(bin, name), "");
      expect(findRagon(resources, { PATH: bin, HOME: dir })).toBe(path.join(bin, name));
      fs.rmdirSync(path.join(resources, name));
      fs.writeFileSync(path.join(resources, name), "");
      expect(findRagon(resources, { PATH: bin, HOME: dir })).toBe(path.join(resources, name));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("names the drive, and the file that starts, on Windows", () => {
    const [from, files] = ["D:\\work", ["D:\\r\\ragon.exe", "D:\\r\\ragon", "\\r\\ragon.exe", "\\r\\ragon"]];
    const find = (env: NodeJS.ProcessEnv, at = from) => findRagon(null, env, "win32", { from: at, isFile: (file) => files.includes(file) });
    const envs: NodeJS.ProcessEnv[] = [{ RAGON_BIN: "\\r\\ragon.exe" }, { PATH: "\\r" }, { RAGON_INSTALL_DIR: "\\r" }];
    // Without a drive it is another file for each who reads it.
    for (const env of envs) for (const at of [from, "\\work"]) expect(find(env, at), `${JSON.stringify(env)} from ${at}`).toBeNull();
    for (const env of [{ RAGON_BIN: "D:\\r\\ragon.exe" }, { PATH: "D:\\r" }, { RAGON_INSTALL_DIR: "D:\\r" }]) expect(find(env), JSON.stringify(env)).toBe("D:\\r\\ragon.exe");
    // A program given by its full name is that file or none, whatever lies beside it.
    for (const RAGON_BIN of ["D:\\r\\ragon", "D:\\r\\ragon.run", "D:\\r\\other.exe"]) {
      expect(findRagon(null, { RAGON_BIN }, "win32", { from, isFile: (file) => ["D:\\r\\ragon", `${RAGON_BIN}.exe`, `${RAGON_BIN}.com`].includes(file) }), RAGON_BIN).toBeNull();
    }
    const admin = (env: NodeJS.ProcessEnv, found: string | null = null) => findAdminTool(env, () => found, "win32", { from, isFile: (file) => file === "D:\\h\\.local\\bin\\ragon-admin.exe" });
    expect(admin({ RAGON_ADMIN: "D:\\a\\ragon-admin.exe" })).toBe("D:\\a\\ragon-admin.exe");
    expect(admin({ RAGON_ADMIN: "\\a\\ragon-admin.exe" })).toBeNull();
    expect(admin({}, "\\a\\ragon-admin.exe")).toBeNull();
    expect(admin({ HOME: "\\h" })).toBeNull();
    expect(admin({ HOME: "D:\\h" })).toBe("D:\\h\\.local\\bin\\ragon-admin.exe");
  });

  it("answers with an absolute path, or not at all, whatever it was given", () => {
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-find-")));
    const [app, project] = [path.join(dir, "app"), path.join(dir, "project")];
    const name = process.platform === "win32" ? "ragon.exe" : "ragon";
    for (const folder of [app, project]) {
      fs.mkdirSync(path.join(folder, "bin"), { recursive: true });
      fs.writeFileSync(path.join(folder, "bin", name), folder);
    }
    const from = process.cwd();
    // The folder the app runs in: a relative path is looked for there, and would be run in a project's.
    process.chdir(app);
    try {
      expect(findRagon(null, { RAGON_BIN: path.join("bin", name) })).toBe(path.join(app, "bin", name));
      expect(findRagon("bin", {})).toBe(path.join(app, "bin", name));
      expect(findRagon(null, { PATH: ["bin", ""].join(path.delimiter) })).toBeNull();
      expect(findRagon(null, { PATH: ["bin", path.join(project, "bin")].join(path.delimiter) })).toBe(path.join(project, "bin", name));
      expect(findAdminTool({ RAGON_ADMIN: path.join("bin", "ragon-admin") }, () => null)).toBe(path.join(app, "bin", "ragon-admin"));
      expect(findAdminTool({}, () => path.join("bin", "ragon-admin"))).toBe(path.join(app, "bin", "ragon-admin"));
    } finally {
      process.chdir(from);
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("heartbeat turns", () => {
  const call = (threadId: string, args: unknown, turnId = "turn-1") => ({ id: 5, method: "item/tool/call", params: { threadId, turnId, namespace: "codex_app", tool: "automation_update", arguments: args } });
  it("withholds a heartbeat turn's automation_update (update, delete, create, cwds) until the turn ends", () => {
    const turns = new HeartbeatTurns();
    const modes = [{ mode: "update", id: "other", prompt: "x" }, { mode: "delete", id: "other" }, { mode: "create", name: "n" }, { mode: "update", id: "hb", cwds: ["/tmp"] }];
    for (const args of modes) expect(turns.withholds(call("t1", args))).toBe(false);
    turns.observe("item/started", { threadId: "t1", turnId: "turn-1", item: { type: "userMessage", clientId: "ragon-heartbeat:run-1", content: [{ type: "text", text: "<heartbeat>\n</heartbeat>" }] } });
    for (const args of modes) expect(turns.withholds(call("t1", args))).toBe(true);
    expect(turns.withholds(call("t2", modes[0]))).toBe(false);
    expect(turns.withholds(call("t1", modes[0], "other-turn"))).toBe(false);
    expect(turns.withholds({ id: 6, method: "item/tool/call", params: { threadId: "t1", tool: "other" } })).toBe(false);
    turns.observe("turn/completed", { threadId: "t1", turn: { id: "turn-1" } });
    expect(turns.withholds(call("t1", modes[0]))).toBe(false);
  });
  it("keeps an ordinary user message quoting the tag on the interactive route", () => {
    const turns = new HeartbeatTurns();
    turns.observe("item/started", { threadId: "t1", turnId: "turn-1", item: { type: "userMessage", clientId: "composer-1", content: [{ type: "text", text: "Can you describe `<heartbeat>` and change my schedule?" }] } });
    expect(turns.withholds(call("t1", { mode: "delete", id: "x" }))).toBe(false);
  });
});

describe("codexHome", () => {
  it("is in the profile folder on Windows when HOME names another one", () => {
    const env = { HOME: "E:\\shell-home", USERPROFILE: "D:\\profile" };
    expect(codexHome(env, "win32")).toBe(path.join("D:\\profile", ".ragon"));
    expect(codexHome({ HOME: "E:\\shell-home" }, "win32")).toBe(path.join("E:\\shell-home", ".ragon"));
    expect(codexHome({ HOME: "/home/a", USERPROFILE: "D:\\profile" }, "linux")).toBe(path.join("/home/a", ".ragon"));
  });
});

describe("oldHomeNotice", () => {
  it("shows the previous import failure once", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-import-notice-"));
    try {
      const home = path.join(dir, ".ragon");
      fs.mkdirSync(home);
      const detail = "Import failed: Earlier sessions are whole and untouched.";
      fs.writeFileSync(path.join(home, ".codex-import-failed"), detail);
      const env = { HOME: dir };
      const notice = oldHomeNotice(env, "linux");
      expect(notice?.detail).toBe(detail);
      const launched = oldHomeNotice({ ...env, CODEX_HOME: home }, "linux");
      expect(launched?.detail).toBe(detail);
      launched?.told();
      expect(oldHomeNotice(env, "linux")).toBeNull();
    } finally {
      fs.rmSync(dir, { recursive: true });
    }
  });

  it("names the files left in the folder that HOME names, once, and only on Windows", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-old-home-"));
    const [shell, profile] = [path.join(dir, "shell-home"), path.join(dir, "profile")];
    const env = { HOME: shell, USERPROFILE: profile };
    fs.mkdirSync(path.join(profile, ".ragon"), { recursive: true });
    expect(oldHomeNotice(env, "win32")).toBeNull();
    fs.mkdirSync(path.join(shell, ".ragon"), { recursive: true });
    fs.writeFileSync(path.join(shell, ".ragon", "auth.json"), "{}");
    expect(oldHomeNotice(env, "linux")).toBeNull();
    expect(oldHomeNotice({ ...env, CODEX_HOME: path.join(dir, "chosen") }, "win32")).toBeNull();
    const notice = oldHomeNotice(env, "win32");
    expect(notice?.detail).toContain(`CODEX_HOME environment variable to ${path.join(shell, ".ragon")}`);
    notice?.told();
    expect(oldHomeNotice(env, "win32")).toBeNull();
    expect(fs.existsSync(path.join(shell, ".ragon", "auth.json"))).toBe(true);
    fs.rmSync(dir, { recursive: true });
  });

  it("takes one folder spelled in two ways for one", () => {
    for (const home of ["D:\\profile", "d:/Profile/", "D:\\PROFILE\\"]) {
      expect(oldHome({ HOME: home, USERPROFILE: "D:\\profile" }, "win32")).toBeNull();
    }
    expect(oldHome({ HOME: "E:\\shell-home", USERPROFILE: "D:\\profile" }, "win32")).toBe("E:\\shell-home");
    expect(oldHome({ USERPROFILE: "D:\\profile" }, "win32")).toBeNull();
  });
});

describe("findAdminTool", () => {
  it("finds ragon-admin in ~/.local/bin when the launcher's PATH lacks it, and RAGON_ADMIN first", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-admin-"));
    fs.mkdirSync(path.join(home, ".local", "bin"), { recursive: true });
    const tool = path.join(home, ".local", "bin", process.platform === "win32" ? "ragon-admin.exe" : "ragon-admin");
    expect(findAdminTool({ HOME: home }, () => null)).toBeNull();
    fs.writeFileSync(tool, "#!/bin/sh\n", { mode: 0o755 });
    expect(findAdminTool({ HOME: home }, () => null)).toBe(tool);
    expect(findAdminTool({ HOME: home }, () => path.resolve("/usr/bin/ragon-admin"))).toBe(path.resolve("/usr/bin/ragon-admin"));
    expect(findAdminTool({ HOME: home, RAGON_ADMIN: path.resolve("/x/stand-in") }, () => "/usr/bin/ragon-admin")).toBe(path.resolve("/x/stand-in"));
  });
});


describe("desktop remote sessions", () => {
  it("uses only an explicit true value in the user's configuration", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-remote-sessions-"));
    try {
      const file = path.join(home, "config.toml");
      expect(remoteSessionsEnabled(home)).toBe(false);
      for (const [value, expected] of [["false", false], ['"true"', false], ["true", true], ["[", false]] as const) {
        fs.writeFileSync(file, `[features]\nremote_sessions = ${value}\n`);
        expect(remoteSessionsEnabled(home)).toBe(expected);
      }
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("refuses even a direct desktop request when the switch is off", async () => {
    const server = { request: async () => { throw new Error("unexpected app-server request"); } };
    expect(await remoteSessionsRequest(server, false, { action: "status" })).toBeNull();
    await expect(remoteSessionsRequest(server, false, { action: "enable" })).rejects.toThrow("switched off");
  });

  it("routes revocation to the desktop's app-server and surfaces its refusal", async () => {
    const requests: unknown[][] = [];
    const server = { request: async (...args: unknown[]) => {
      requests.push(args);
      return { error: { message: "Client not found" } };
    } };
    await expect(remoteSessionsRequest(server, true, { action: "revoke", environmentId: "env_1", clientId: "cli_2" }))
      .rejects.toThrow("Client not found");
    expect(requests).toEqual([["remoteControl/client/revoke", { environmentId: "env_1", clientId: "cli_2" }]]);
  });
});
