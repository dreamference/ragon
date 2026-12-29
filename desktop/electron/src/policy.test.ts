// The app's policy against `ragon web`'s own conformance cases (ragon-rs/web/vectors/outgoing.json),
// with the stubs every implementation uses: a prompt composes to "PROMPT:<name>", scratch folders
// are "SCRATCH/1", "SCRATCH/2", ... counted across the whole file, and a thread "ask-*" is an Ask
// thread whose folder is "ASK/<id>" (specs/DREAMFERENCE_RAGON_ASK.md §2.3, §13).

import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { AdminRefusal, DESK_PATH_KEY, DESK_VIEW_FIELD, POLICY, adminEffective, airgapThread, levelMatters, namedPrompt, parsePolicy, threadPlace, vetAdminInputs, vetAdminMessage, vetDesktopAccount, vetOutgoing, type PromptSource, type WorkspaceSandbox } from "../../shared/policy";

const WEB = path.join(__dirname, "..", "..", "..", "ragon-rs", "web");

interface Case {
  name: string;
  message: unknown;
  accept: boolean;
  out?: unknown;
  pending?: string[];
  pendingAfter?: string[];
  airgapped?: "off" | "on";
  repoCheckouts?: Record<string, boolean>;
  repoThreads?: Record<string, string>;
  repoFullAccess?: string[];
  bridge?: boolean;
  profile?: "answers";
  automations?: "on" | "off";
  browserSwitchable?: boolean;
  workspaceSandbox?: Partial<WorkspaceSandbox>;
}

/** A page's source with nothing recorded: no thread is an Ask or repository thread, airgapped is off. */
const PLAIN: PromptSource = {
  composed: (name) => name,
  newScratchFolder: () => "SCRATCH/1",
  scratchFolderOf: () => null,
  airgappedOn: () => false,
  repoCheckout: () => null,
  repoThreadCwd: () => null,
  repoThreadFullAccess: () => false,
  isBridge: () => false,
};

describe("the policy", () => {
  it("is the file ragon web compiles in", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    expect([...POLICY.allowedRequests].sort()).toEqual([...file.allowedRequests].sort());
    expect([...POLICY.droppedThreadFields]).toEqual(file.droppedThreadFields);
    expect([...POLICY.namedPrompts].sort()).toEqual([...file.namedPrompts].sort());
    expect(POLICY.namedPrompts.has("ask")).toBe(true);
    expect(POLICY.refusedImportItems.has("PLUGINS"), "plugins import while airgapped is off").toBe(false);
    expect(POLICY.airgappedRefusedImportItems.has("PLUGINS"), "an import fetches no plugin at on").toBe(true);
    for (const fetches of ["plugin/install", "marketplace/add", "marketplace/upgrade"]) {
      expect(POLICY.allowedRequests.has(fetches) && POLICY.airgappedRefusedRequests.has(fetches), fetches).toBe(true);
    }
    expect(POLICY.airgappedThreadConfig["features.plugins"]).toBe(false);
    // Deleting a thread for good is local: allowed at both levels (DESKTOP §16 B36).
    expect(POLICY.allowedRequests.has("thread/delete") && !POLICY.airgappedRefusedRequests.has("thread/delete")).toBe(true);
    for (const refused of ["feedback/upload", "account/login/start", "remoteControl/enable", "thread/realtime/start"]) {
      expect(POLICY.allowedRequests.has(refused), refused).toBe(false);
    }
  });

  it("holds every conformance case", () => {
    const vectors = JSON.parse(fs.readFileSync(path.join(WEB, "vectors", "outgoing.json"), "utf8")) as { cases: Case[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(25);
    let made = 0;
    let on = false;
    let repoCheckouts = new Map<string, boolean>();
    let repoThreads = new Map<string, string>();
    let repoFullAccess = new Set<string>();
    let bridge = false;
    let answersOnly = false;
    let automationsOn = true;
    let browserSwitchable = false;
    let workspace: WorkspaceSandbox = { networkAccess: false, writableRoots: [], excludeTmpdirEnvVar: false, excludeSlashTmp: false };
    const stub: PromptSource = {
      composed: (name) => `PROMPT:${name}`,
      newScratchFolder: (prefix) => {
        expect(prefix).toBe(answersOnly ? POLICY.answersOnly.folder : undefined);
        return `SCRATCH/${++made}`;
      },
      scratchFolderOf: (thread) => (thread.startsWith("ask-") || thread.startsWith("chat-") || thread.startsWith("answers-") ? `ASK/${thread}` : null),
      airgappedOn: () => on,
      repoCheckout: (cwd) => repoCheckouts.get(cwd) ?? null,
      repoThreadCwd: (threadId) => repoThreads.get(threadId) ?? null,
      repoThreadFullAccess: (threadId) => repoFullAccess.has(threadId),
      isBridge: () => bridge,
      isAnswersOnly: () => answersOnly,
      ownsAnswersThread: thread => thread === "answers-1",
      browserSwitchable: () => browserSwitchable,
      workspaceSandbox: () => workspace,
      workFolder: (cwd) => cwd.startsWith("WORK/"),
      automationsEnabled: () => automationsOn,
    };
    for (const testCase of vectors.cases) {
      expect(["off", "on"], testCase.name).toContain(testCase.airgapped ?? "off");
      expect(["on", "off"], testCase.name).toContain(testCase.automations ?? "on");
      on = testCase.airgapped === "on";
      automationsOn = (testCase.automations ?? "on") === "on";
      repoCheckouts = new Map(Object.entries(testCase.repoCheckouts ?? {}));
      repoThreads = new Map(Object.entries(testCase.repoThreads ?? {}));
      repoFullAccess = new Set(testCase.repoFullAccess ?? []);
      bridge = Boolean(testCase.bridge);
      answersOnly = testCase.profile === "answers";
      browserSwitchable = Boolean(testCase.browserSwitchable);
      // The user's workspace sandbox (`workspaceSandbox`), no network and no extra roots when absent.
      workspace = { networkAccess: false, writableRoots: [], excludeTmpdirEnvVar: false, excludeSlashTmp: false, ...testCase.workspaceSandbox };
      const pending = new Set(testCase.pending ?? []);
      if (testCase.accept) {
        let out: unknown;
        expect(() => (out = vetOutgoing(testCase.message, pending, stub)), testCase.name).not.toThrow();
        expect(out, testCase.name).toEqual(testCase.out);
      } else {
        expect(() => vetOutgoing(testCase.message, pending, stub), testCase.name).toThrow();
      }
      if (testCase.pendingAfter) expect([...pending].sort(), testCase.name).toEqual([...testCase.pendingAfter].sort());
    }
  });

  it("lets only an Ask thread's fork leave its folder, only for a Work folder (DESKTOP §16 B33)", () => {
    expect(POLICY.forkRequest).toBe("thread/fork");
    const source = (workFolder?: (cwd: string) => boolean): PromptSource => ({
      composed: (name) => name,
      newScratchFolder: () => "SCRATCH/1",
      scratchFolderOf: (thread) => (thread.startsWith("ask-") || thread.startsWith("chat-") ? `ASK/${thread}` : null),
      airgappedOn: () => false,
      repoCheckout: () => null,
      repoThreadCwd: () => null,
      repoThreadFullAccess: () => false,
      isBridge: () => false,
      ...(workFolder ? { workFolder } : {}),
    });
    const vet = (method: string, thread: string, cwd: string, prompts = source((folder) => folder.startsWith("WORK/"))) =>
      (vetOutgoing({ id: 1, method, params: { threadId: thread, cwd, sandbox: "danger-full-access", permissions: ":danger-full-access", runtimeWorkspaceRoots: ["/"] } }, new Set(), prompts).params as Record<string, unknown>);
    expect(vet("thread/fork", "ask-7", "WORK/repo")).toEqual({ threadId: "ask-7", cwd: "WORK/repo", sandbox: "workspace-write" });
    expect(vet("thread/fork", "ask-7", "/home/user").cwd).toBe("ASK/ask-7");
    expect(vet("thread/resume", "ask-7", "WORK/repo").cwd).toBe("ASK/ask-7");
    // A phone's thread continued in a project leaves its prompt's config behind.
    expect(vet("thread/fork", "chat-3", "WORK/repo").config).toBeUndefined();
    expect((vet("thread/fork", "chat-3", "/home/user").config as Record<string, unknown>).approval_policy).toBe("never");
    // A Work thread's fork is not the policy's to place: as asked, as before.
    expect(vet("thread/fork", "w1", "WORK/repo").sandbox).toBe("danger-full-access");
    // A source that cannot tell a Work folder keeps every Ask fork in its folder.
    expect(vet("thread/fork", "ask-7", "WORK/repo", source()).cwd).toBe("ASK/ask-7");
    expect(vet("thread/fork", "ask-7", "WORK/repo", source(() => false)).cwd).toBe("ASK/ask-7");
  });

  it("knows a resumed Ask thread's prompt by its folder's name, <prompt>-<hex>, and by no shorter prefix", () => {
    const resumed = (folder: string) =>
      vetOutgoing({ id: 1, method: "thread/resume", params: { threadId: "t1" } }, new Set(), { ...PLAIN, scratchFolderOf: () => folder }).params as Record<string, unknown>;
    expect((resumed("/scratch/chat-1a2b").config as Record<string, unknown>).approval_policy).toBe("never");
    expect(resumed("/scratch/chatter-1a2b").config).toBeUndefined();
  });

  it("names the prompt to compose before vetting, and only an allowed one other than default", () => {
    expect(namedPrompt({ id: 1, method: "thread/start", params: { prompt: "ask" } })).toBe("ask");
    expect(namedPrompt({ id: 1, method: "thread/start", params: { prompt: "default" } })).toBeNull();
    expect(namedPrompt({ id: 1, method: "thread/start", params: { prompt: "nonsense" } })).toBeNull();
    expect(namedPrompt({ id: 1, method: "thread/resume", params: { prompt: "ask" } })).toBeNull();
    expect(namedPrompt({ id: 1, method: "thread/start", params: {} })).toBeNull();
  });

  it("judges a request refused at on by the thread it names, and gives the ! command its own reason", () => {
    expect(airgapThread({ id: 1, method: "thread/shellCommand", params: { threadId: "t1", command: "ls" } })).toBe("t1");
    expect(airgapThread({ id: 1, method: "plugin/install", params: { pluginName: "x" } })).toBeNull();
    expect(airgapThread({ id: 1, method: "turn/start", params: { threadId: "t1" } })).toBeNull();
    expect(airgapThread({ method: "thread/shellCommand", params: { threadId: "t1", command: "ls" } })).toBeNull();
    const asked: (string | null)[] = [];
    const sealed: PromptSource = {
      composed: (name) => name,
      newScratchFolder: () => "SCRATCH",
      scratchFolderOf: () => null,
      airgappedOn: (thread) => (asked.push(thread), thread === "sealed"),
      repoCheckout: () => null,
      repoThreadCwd: () => null,
      repoThreadFullAccess: () => false,
      isBridge: () => false,
    };
    const shell = (thread: string) => ({ id: 1, method: "thread/shellCommand", params: { threadId: thread, command: "ls" } });
    expect(() => vetOutgoing(shell("open"), new Set(), sealed)).not.toThrow();
    expect(() => vetOutgoing(shell("sealed"), new Set(), sealed)).toThrow(/airgapped is on, and a ! command/);
    expect(asked).toEqual(["open", "sealed"]);
  });

  it("reads a thread and its folder from what the server says", () => {
    expect(threadPlace({ method: "thread/started", params: { thread: { id: "t1", cwd: "/work/repo" } } })).toEqual({ thread: "t1", cwd: "/work/repo" });
    expect(threadPlace({ id: 3, result: { thread: { id: "t2", cwd: "/work/other" } } })).toEqual({ thread: "t2", cwd: "/work/other" });
    expect(threadPlace({ id: 4, result: {} })).toBeNull();
    expect(threadPlace({ method: "thread/started", params: { thread: { id: "t1" } } })).toBeNull();
  });

  it("drops the import items the policy refuses at off too, and refuses an import it cannot read", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    const policy = parsePolicy({ ...file, refusedImportItems: ["CONFIG"] });
    const vet = (params: unknown) => vetOutgoing({ id: 1, method: policy.importRequest, params }, new Set(), PLAIN, policy).params;
    expect(vet({ migrationItems: [{ itemType: "CONFIG" }, { itemType: "PLUGINS" }] })).toEqual({ migrationItems: [{ itemType: "PLUGINS" }] });
    expect(() => vet({ migrationItems: [{ itemType: "CONFIG" }] })).toThrow(/^nothing left to import$/);
    expect(() => vet({})).toThrow(/must list its migrationItems/);
  });

  it("refuses window tools not given as a list of names", () => {
    const start = (tools: unknown) => vetOutgoing({ id: 1, method: "thread/start", params: { [POLICY.windowToolsField]: tools } }, new Set(), PLAIN);
    expect(() => start("x")).toThrow(/must list tool names/);
    expect(() => start([5])).toThrow(/must list tool names/);
  });

  it("refuses a reason for a request not refused at on", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    expect(() => parsePolicy({ ...file, airgappedRefusalReasons: { "thread/list": "no" } })).toThrow();
    expect(() => parsePolicy({ ...file, airgappedRefusalReasons: { "thread/shellCommand": 1 } })).toThrow();
  });

  it("refuses a policy whose scratch prompt is not named", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    expect(() => parsePolicy({ ...file, scratchPrompts: ["unnamed"] })).toThrow();
    expect(() => parsePolicy({ ...file, promptOpeners: ["turn/start"] })).toThrow();
  });

  it("validates every section of policy.json and reports levelMatters accurately", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    expect(() => parsePolicy(null)).toThrow();
    expect(() => parsePolicy({ ...file, allowedRequests: "not-a-list" })).toThrow();
    expect(() => parsePolicy({ ...file, allowedRequests: [123] })).toThrow();
    expect(() => parsePolicy({ ...file, forkRequest: 123 })).toThrow();
    expect(() => parsePolicy({ ...file, airgappedRefusalReasons: null })).toThrow();
    expect(() => parsePolicy({ ...file, repoThreadParams: null })).toThrow();
    expect(() => parsePolicy({ ...file, airgappedThreadConfig: null })).toThrow();
    expect(() => parsePolicy({ ...file, promptThreadConfig: null })).toThrow();
    expect(() => parsePolicy({ ...file, promptThreadConfig: { ask: null } })).toThrow();
    expect(() => parsePolicy({ ...file, windowTools: null })).toThrow();
    expect(() => parsePolicy({ ...file, windowTools: { bad: {} } })).toThrow();
    expect(() => parsePolicy({ ...file, windowTools: { automation_update: { type: "namespace", name: "codex_app", tools: [{ type: "function", name: "other" }] } } })).toThrow();
    expect(() => parsePolicy({ ...file, bridgeWindowTools: ["not_a_window_tool"] })).toThrow();
    expect(() => parsePolicy({ ...file, repoPrompts: ["unnamed"] })).toThrow();
    expect(() => parsePolicy({ ...file, repoPrompts: ["ask"] })).toThrow();
    expect(() => parsePolicy({ ...file, airgappedRefusedRequests: [...file.airgappedRefusedRequests, "not/allowed"] })).toThrow(/must be allowed at off/);

    expect(levelMatters(null)).toBe(false);
    expect(levelMatters({ method: "initialized" })).toBe(false);
    expect(levelMatters({ id: 1, method: "thread/shellCommand", params: {} })).toBe(true);
    expect(levelMatters({ id: 1, method: "thread/start", params: {} })).toBe(true);
    expect(levelMatters({ id: 1, method: "thread/list", params: {} })).toBe(false);
    // An import loses its plugins at on; a notification is never vetted by level, whatever its name.
    expect(levelMatters({ id: 1, method: POLICY.importRequest, params: {} })).toBe(true);
    expect(levelMatters({ method: "thread/start", params: {} })).toBe(false);
  });
});

describe("the answers-only profile (answersOnly, GR-9)", () => {
  const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
  it.each(["ASK/answers-1", String.raw`C:\Ask\answers-1`])("recognizes an owned answers-only folder at %s", (folder) => {
    const prompts = { ...PLAIN, isAnswersOnly: () => true, ownsAnswersThread: () => true, scratchFolderOf: () => folder };
    const message = { id: 1, method: "thread/name/set", params: { threadId: "thread-1", name: "question" } };
    expect(vetOutgoing(message, new Set(), prompts)).toEqual(message);
  });

  it("is required, and narrower than a phone bridge", () => {
    expect(() => parsePolicy({ ...file, answersOnly: undefined })).toThrow(/answersOnly/);
    for (const tool of ["shell_tool", "unified_exec", "js_repl", "code_mode", "view_image", "apply_patch_freeform", "plugins", "memories", "apps"]) {
      expect(POLICY.answersOnly.threadConfig[`features.${tool}`], tool).toBe(false);
    }
    for (const never of ["thread/resume", "thread/turns/list", "turn/steer", "thread/shellCommand", "command/exec", "fs/readFile"]) {
      expect(POLICY.answersOnly.allowedRequests.has(never), never).toBe(false);
    }
    expect(() => parsePolicy({ ...file, answersOnly: { ...file.answersOnly, allowedRequests: [...file.answersOnly.allowedRequests, "command/exec"] } })).toThrow(/answers-only/);
  });
});

describe("the desktop window's account messages (desktopAccount)", () => {
  it("holds every case of vectors/account.json, and no refusal repeats what the message carried", () => {
    const vectors = JSON.parse(fs.readFileSync(path.join(WEB, "vectors", "account.json"), "utf8")) as { cases: { name: string; message: unknown; accept: boolean }[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(20);
    for (const testCase of vectors.cases) {
      if (testCase.accept) {
        expect(vetDesktopAccount(testCase.message), testCase.name).toEqual(testCase.message);
        continue;
      }
      let refusal = "";
      expect(() => {
        try {
          vetDesktopAccount(testCase.message);
        } catch (error) {
          refusal = (error as Error).message;
          throw error;
        }
      }, testCase.name).toThrow();
      const carried = testCase.message && typeof testCase.message === "object" && !Array.isArray(testCase.message) ? (testCase.message as Record<string, unknown>) : {};
      for (const key of ["username", "password", "confirm", "newPassword", "binding"]) {
        const value = carried[key];
        if (typeof value === "string" && value.length > 0) expect(refusal.includes(value), `${testCase.name}: the refusal names ${key}'s value`).toBe(false);
      }
    }
  });

  it("names the account messages and loads no field kind it does not know", () => {
    expect([...POLICY.desktopAccount.keys()].sort()).toEqual(["account/adminSignIn", "account/adminState", "account/companyCancel", "account/companyStart", "account/lookPrimary", "account/replacePassword", "account/replacePasswordAt", "account/signIn", "account/signInAt", "account/signOut", "account/state", "account/usePrimary"]);
    expect([...(POLICY.desktopAccount.get("account/signIn")?.keys() ?? [])].sort()).toEqual(["mode", "password", "username"]);
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    const withFields = (fields: unknown) => ({ ...file, desktopAccount: { messages: { "account/x": fields } } });
    expect(() => parsePolicy({ ...file, desktopAccount: undefined })).toThrow(/desktopAccount/);
    expect(() => parsePolicy({ ...file, desktopAccount: { messages: [] } })).toThrow(/desktopAccount/);
    expect(() => parsePolicy(withFields(null))).toThrow(/must be an object of fields/);
    expect(() => parsePolicy(withFields({ password: "plain" }))).toThrow(/text, secret or a list/);
    expect(() => parsePolicy(withFields({ mode: [] }))).toThrow(/text, secret or a list/);
    expect(() => parsePolicy(withFields({ mode: [1] }))).toThrow(/text, secret or a list/);
    expect(() => parsePolicy(withFields({ type: "text" }))).toThrow(/cannot name `type`/);
    expect(parsePolicy(withFields({ mode: ["a"], name: "text", key: "secret" })).desktopAccount.get("account/x")?.size).toBe(3);
  });
});

interface AdminCase { name: string; message: Record<string, unknown>; accept: boolean; risk?: string; root?: string; long?: boolean; network?: boolean; cuts?: boolean }

/** Every string a message carries, keys included. */
function carriedStrings(value: unknown): string[] {
  if (typeof value === "string") return [value];
  if (Array.isArray(value)) return value.flatMap(carriedStrings);
  if (value && typeof value === "object") return Object.entries(value).flatMap(([key, item]) => [key, ...carriedStrings(item)]);
  return [];
}

describe("Admin mode's action catalogue (adminActions)", () => {
  const vectors = JSON.parse(fs.readFileSync(path.join(WEB, "vectors", "admin.json"), "utf8")) as { lists: Record<string, string[]>; cases: AdminCase[] };
  const named = new Set([...Object.keys(POLICY.adminActions.actions), ...Object.keys(POLICY.adminActions.messages)]);

  it("holds every case of vectors/admin.json, and no refusal repeats what the message carried", () => {
    expect(vectors.cases.length).toBeGreaterThanOrEqual(100);
    for (const testCase of vectors.cases) {
      let refusal: unknown = null;
      try {
        vetAdminMessage(testCase.message, vectors.lists);
      } catch (error) {
        refusal = error;
      }
      if (testCase.accept) {
        expect(refusal, testCase.name).toBeNull();
        if (testCase.message.type !== "admin/run") continue;
        const got = adminEffective(testCase.message.action as string, testCase.message.inputs as Record<string, unknown>);
        for (const key of ["risk", "root", "long", "network", "cuts"] as const) {
          if (testCase[key] !== undefined) expect(got[key], `${testCase.name}: ${key}`).toBe(testCase[key]);
        }
        continue;
      }
      expect(refusal, testCase.name).toBeInstanceOf(AdminRefusal);
      const text = (refusal as Error).message;
      for (const value of carriedStrings(testCase.message)) {
        if (value.length >= 8 && !named.has(value) && !/^[A-Za-z_][A-Za-z0-9_]*$/.test(value)) {
          expect(text.includes(value), `${testCase.name}: the refusal repeats a value`).toBe(false);
        }
      }
    }
  });

  it("carries every action of the newer areas (\u00a77.17)", () => {
    for (const name of ["dashboard.summary", "metrics.history", "alerts.list", "alerts.set", "fleet.tag.set", "fleet.run", "placement.show", "placement.set", "maintenance.on", "maintenance.off", "audit.search", "audit.export", "admin.key.mint", "admin.key.list", "backup.status", "backup.set", "backup.now", "backup.restore", "storage.usage", "storage.clean", "settings.get", "settings.set", "cert.list", "cert.renew", "cert.revoke", "labs.list", "energy.show", "quiet-hours.set", "services.restart", "diag.bundle", "fleet.export", "fleet.import"]) {
      expect(Object.hasOwn(POLICY.adminActions.actions, name), name).toBe(true);
    }
  });

  it("checks a pick value without its list for form only, and an inherited name is not an action", () => {
    const inputs = { name: "charlie", offSeconds: 20, waitMinutes: 10 };
    expect(() => vetAdminInputs("node.power-cycle", inputs)).not.toThrow();
    expect(() => vetAdminInputs("node.power-cycle", { ...inputs, name: "a/b" })).toThrow(AdminRefusal);
    expect(() => vetAdminInputs("constructor", {})).toThrow(AdminRefusal);
    expect(() => vetAdminMessage({ type: "toString" })).toThrow(AdminRefusal);
  });

  it("lets fleet.run carry the danger and the root of the action it wraps", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    file.adminActions.actions["host.setup"].risk = "danger";
    file.adminActions.actions["host.setup"].root = "manual";
    const patched = parsePolicy(file);
    const got = adminEffective("fleet.run", { action: "host.setup", inputs: {}, tag: "lab" }, patched);
    expect(got.risk).toBe("danger");
    expect(got.root).toBe("manual");
    expect(adminEffective("fleet.run", { action: "host.setup", inputs: {}, tag: "lab" }).root).toBe("helper");
  });

  it("offers an admin key only the actions no rule, inherit or noKey touches", () => {
    const mint = (name: string) => () => vetAdminInputs("admin.key.mint", { name: "monitor", actions: [name], expires: "1d" });
    for (const name of ["fleet.run", "node.user.invite", "node.user.key", "remote.code", "signal.pair-code", "chat.pair-code", "chat.telegram.pair", "admin.key.list", "backup.destination", "host.root-helper.install", "node.power-cycle", "fleet.export"]) {
      expect(mint(name), name).toThrow(AdminRefusal);
    }
    expect(mint("node.list")).not.toThrow();
  });

  it("refuses a text that starts with a dash and keeps text:N working", () => {
    expect(() => vetAdminInputs("gmail.search", { query: "--help" })).toThrow(AdminRefusal);
    expect(() => vetAdminInputs("night.every.add", { daily: true, task: "-x" })).toThrow(AdminRefusal);
    expect(() => vetAdminInputs("gmail.search", { query: "a-b" })).not.toThrow();
    expect(() => vetAdminInputs("night.every.add", { daily: true, task: "x".repeat(4000) })).not.toThrow();
  });

  it("refuses a malformed catalogue at load", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    const broken = (change: (start: Record<string, unknown>) => void) => {
      const copy = structuredClone(file);
      change(copy.adminActions.actions["server.start"]);
      return () => parsePolicy(copy);
    };
    expect(broken((start) => { (start.inputs as Record<string, unknown>).port = "port:big"; })).toThrow(/not a field kind/);
    expect(broken((start) => { (start.inputs as Record<string, unknown>).engine = "pick:no.such.list"; })).toThrow(/picker list/);
    expect(broken((start) => { start.when = [{ field: "absent", equals: true, risk: "danger" }]; })).toThrow(/a rule names/);
    expect(broken((start) => { start.risk = "scary"; })).toThrow(/risk or root/);
    expect(() => parsePolicy({ ...file, adminActions: undefined })).toThrow(/adminActions/);
  });
});

describe("what the policy refuses or pins without a conformance case", () => {
  it("refuses a message that is neither a request, a notification nor an answer, and an answer to no id", () => {
    for (const message of [{}, { id: 1 }, { id: 1, method: 7 }, { id: 1, params: {} }, { result: {} }, { error: { code: 1 } }]) {
      expect(() => vetOutgoing(message, new Set(["1", "undefined"]), PLAIN), JSON.stringify(message)).toThrow(/^not a request, a notification or an answer$/);
    }
  });

  it("refuses an import item that is not an object naming its type, and an import with no params", () => {
    const vet = (message: Record<string, unknown>) => vetOutgoing({ id: 1, method: POLICY.importRequest, ...message }, new Set(), PLAIN);
    for (const item of ["PLUGINS", null, ["PLUGINS"], { itemType: 3 }]) {
      expect(() => vet({ params: { migrationItems: [{ itemType: "SKILLS" }, item] } }), JSON.stringify(item)).toThrow(/^every migration item must name its itemType$/);
    }
    expect(() => vet({})).toThrow(/^an import must list its migrationItems$/);
    expect(() => vet({ params: null })).toThrow(/^an import must list its migrationItems$/);
  });

  it("does not take a turn that names no thread for a repository thread with Full Access", () => {
    const repo: PromptSource = { ...PLAIN, repoThreadCwd: () => "WORK/repo", repoCheckout: () => false, repoThreadFullAccess: () => true };
    const sandboxPolicy = { type: "workspaceWrite", writableRoots: ["/"], networkAccess: true };
    const out = vetOutgoing({ id: 1, method: "turn/start", params: { input: [], sandboxPolicy } }, new Set(), repo);
    expect((out.params as Record<string, unknown>).sandboxPolicy).toEqual(sandboxPolicy);
    // From a phone bridge the pinned fields still go, thread or not.
    const bridged = vetOutgoing({ id: 1, method: "turn/start", params: { input: [], sandboxPolicy, cwd: "/", approvalPolicy: "never" } }, new Set(), { ...repo, isBridge: () => true });
    expect(bridged.params).toEqual({ input: [] });
  });

  it("gives a repository turn the bare workspace sandbox when the user's own is unknown, whatever the page asked", () => {
    const repo: PromptSource = { ...PLAIN, repoThreadCwd: () => "WORK/repo", repoCheckout: () => false };
    const out = vetOutgoing({ id: 1, method: "turn/start", params: { threadId: "w1", input: [], sandboxPolicy: { type: "dangerFullAccess" } } }, new Set(), repo);
    expect((out.params as Record<string, unknown>).sandboxPolicy).toEqual({ type: "workspaceWrite", writableRoots: [], networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false });
    const readOnly = vetOutgoing({ id: 1, method: "turn/start", params: { threadId: "w1", input: [] } }, new Set(), { ...repo, repoCheckout: () => true, repoThreadFullAccess: () => true });
    expect((readOnly.params as Record<string, unknown>).sandboxPolicy).toEqual({ type: "readOnly", networkAccess: false });
  });

  it("will not load a policy.json whose phone bridge may send a request the page may not", () => {
    const file = JSON.parse(fs.readFileSync(path.join(WEB, "policy.json"), "utf8"));
    expect(() => parsePolicy({ ...file, bridgeAllowedRequests: [...file.bridgeAllowedRequests, "account/login/start"] })).toThrow(/every request a phone bridge may send must be allowed/);
  });
});

describe("the desk folder's PATH (DESK_WORK §4.2, §6.1)", () => {
  const DESK: PromptSource = { ...PLAIN, deskShellPath: (cwd, view) => ((cwd.startsWith("/desk/") && view !== "code") || view === "files" ? "/DESK/bin:/usr/bin" : null) };
  const vet = (method: string, params: Record<string, unknown>, source: PromptSource = DESK) => vetOutgoing({ id: 1, method, params }, new Set(), source).params as Record<string, any>;

  it("sets the PATH of a thread opened in a desk folder, on every thread opener, and never takes one from the page", () => {
    for (const method of ["thread/start", "thread/resume", "thread/fork"]) {
      expect(vet(method, { threadId: "t1", cwd: "/desk/budget", config: { [DESK_PATH_KEY]: "/evil" } }).config[DESK_PATH_KEY], method).toBe("/DESK/bin:/usr/bin");
    }
  });

  it("leaves a code project and a thread without a folder alone", () => {
    expect(vet("thread/start", { cwd: "/work/repo" }).config).toBeUndefined();
    expect(vet("thread/resume", { threadId: "t1" }).config).toBeUndefined();
    expect(vet("thread/start", { cwd: "/desk/budget" }, PLAIN).config).toBeUndefined();
  });

  it("lets the header's choice decide per folder, and does not send it on", () => {
    const code = vet("thread/start", { cwd: "/desk/budget", [DESK_VIEW_FIELD]: "code" });
    expect(code.config).toBeUndefined();
    expect(DESK_VIEW_FIELD in code).toBe(false);
    expect(vet("thread/start", { cwd: "/work/repo", [DESK_VIEW_FIELD]: "files" }).config[DESK_PATH_KEY]).toBe("/DESK/bin:/usr/bin");
    expect(() => vet("thread/start", { cwd: "/desk/x", [DESK_VIEW_FIELD]: "sideways" })).toThrow(/must be "files" or "code"/);
  });

  it("gives an Ask thread, whose scratch folder replaces the page's, no override, and keeps the air gap's config beside it", () => {
    expect(vet("thread/start", { cwd: "/desk/budget", prompt: "ask" }).config).toBeUndefined();
    const sealed: PromptSource = { ...DESK, airgappedOn: () => true };
    const config = vet("thread/start", { cwd: "/desk/x" }, sealed).config;
    expect(config["features.plugins"]).toBe(false);
    expect(config[DESK_PATH_KEY]).toBe("/DESK/bin:/usr/bin");
  });
});
