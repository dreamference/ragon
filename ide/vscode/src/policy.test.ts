// T1 (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §9): `ragon web`'s conformance cases
// (ragon-rs/web/vectors/outgoing.json and account.json) through the extension host's filter, with the
// stubs every implementation uses: a prompt composes to "PROMPT:<name>", scratch folders are
// "SCRATCH/1", "SCRATCH/2", ... counted across the whole file, a thread "ask-*" or "chat-*" is an Ask
// thread whose folder is "ASK/<id>", and "WORK/..." is a Work folder. A case's pending server requests
// reach the filter the way the child sends them, as server requests on its stdout.

import { stringsFor } from "./strings";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { FAILED as DESKTOP_FAILED } from "../../../desktop/electron/src/api";
import type { PromptSource, WorkspaceSandbox } from "../../../desktop/shared/policy";
import { automationsEnabledByRequirements, requirementsFiles } from "../../../desktop/electron/src/ask";
import { registered } from "../test/mocks/vscode";
import { EditorPrompts, FAILED, MAX_PLACES, POLICY, PolicyFilter, TEXT, isRefusal, promptToCompose, type FromPanel } from "./policy";

const WEB = path.join(__dirname, "..", "..", "..", "ragon-rs", "web");
const NO_EXTRAS: WorkspaceSandbox = { networkAccess: false, writableRoots: [], excludeTmpdirEnvVar: false, excludeSlashTmp: false };

interface Case {
  name: string;
  message: unknown;
  accept: boolean;
  out?: unknown;
  pending?: string[];
  pendingAfter?: string[];
  airgapped?: "off" | "on";
  automations?: "off" | "on";
  repoCheckouts?: Record<string, boolean>;
  repoThreads?: Record<string, string>;
  repoFullAccess?: string[];
  bridge?: boolean;
  profile?: "answers";
  browserSwitchable?: boolean;
  workspaceSandbox?: Partial<WorkspaceSandbox>;
}

const readJson = (...parts: string[]): unknown => JSON.parse(fs.readFileSync(path.join(WEB, ...parts), "utf8"));

/** A home of the test's own with one Ask thread, "ask-1", in its folder under the Ask root, and one project folder. */
const HOME = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-policy-"));
const ASK_ROOT = path.join(HOME, "ask");
fs.mkdirSync(path.join(ASK_ROOT, "ask-1"), { recursive: true });
fs.mkdirSync(path.join(HOME, "project"));
const ASK_FOLDER = fs.realpathSync(path.join(ASK_ROOT, "ask-1"));
afterAll(() => fs.rmSync(HOME, { recursive: true, force: true }));

/** The editor's source as a host builds it, over the test's Ask root, with the level given. */
const editor = (airgapped: boolean, prompt: { name: string; text: string } | null = null) => new EditorPrompts({ prompt, airgapped, askRoot: ASK_ROOT });

/** A filter whose child has asked for an answer to each of `ids` (JSON ids). */
function waitingOn(ids: string[]): PolicyFilter {
  const filter = new PolicyFilter();
  for (const id of ids) {
    expect(filter.fromServer(JSON.stringify({ id: JSON.parse(id), method: "item/commandExecution/requestApproval", params: {} }))).toHaveProperty("deliver");
  }
  return filter;
}

const sent = (answer: FromPanel): Record<string, unknown> => {
  if (!("send" in answer)) throw new Error(`refused: ${answer.refuse[FAILED]}`);
  return answer.send;
};

describe("the extension's policy", () => {
  it("is the file ragon web compiles in: 75 allowed requests, never fs/writeFile or account/login/start", () => {
    const file = readJson("policy.json") as { allowedRequests: string[]; droppedThreadFields: string[] };
    expect([...POLICY.allowedRequests].sort()).toEqual([...file.allowedRequests].sort());
    expect(POLICY.allowedRequests.size).toBe(75);
    expect(POLICY.allowedRequests.has("fs/writeFile")).toBe(false);
    expect(POLICY.allowedRequests.has("account/login/start")).toBe(false);
    expect([...POLICY.droppedThreadFields]).toEqual(file.droppedThreadFields);
  });

  it("holds every conformance case of vectors/outgoing.json", () => {
    const vectors = readJson("vectors", "outgoing.json") as { cases: Case[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(25);
    let made = 0;
    let testCase = vectors.cases[0];
    const stub: PromptSource = {
      composed: (name) => `PROMPT:${name}`,
      newScratchFolder: () => `SCRATCH/${++made}`,
      scratchFolderOf: (thread) => (thread.startsWith("ask-") || thread.startsWith("chat-") ? `ASK/${thread}` : null),
      airgappedOn: () => testCase.airgapped === "on",
      automationsEnabled: () => (testCase.automations ?? "on") === "on",
      repoCheckout: (cwd) => testCase.repoCheckouts?.[cwd] ?? null,
      repoThreadCwd: (thread) => testCase.repoThreads?.[thread] ?? null,
      repoThreadFullAccess: (thread) => (testCase.repoFullAccess ?? []).includes(thread),
      isBridge: () => Boolean(testCase.bridge),
      browserSwitchable: () => Boolean(testCase.browserSwitchable),
      workspaceSandbox: () => ({ ...NO_EXTRAS, ...testCase.workspaceSandbox }),
      workFolder: (cwd) => cwd.startsWith("WORK/"),
    };
    for (testCase of vectors.cases) {
      // The answers-only profile is a messenger group's link to `ragon web`, never a panel's.
      if (testCase.profile === "answers") continue;
      expect(["off", "on"], testCase.name).toContain(testCase.airgapped ?? "off");
      expect(["off", "on"], testCase.name).toContain(testCase.automations ?? "on");
      const filter = waitingOn(testCase.pending ?? []);
      const answer = filter.fromPanel(testCase.message, stub);
      if (testCase.accept) {
        expect(answer, testCase.name).toEqual({ send: testCase.out });
      } else {
        expect(answer, testCase.name).toHaveProperty("refuse");
        expect(isRefusal("refuse" in answer ? answer.refuse : null), testCase.name).toBe(true);
      }
      if (testCase.pendingAfter) expect(filter.pendingRequests().sort(), testCase.name).toEqual([...testCase.pendingAfter].sort());
    }
  });

  it("holds every case of vectors/account.json, and no refusal repeats what the message carried", () => {
    const vectors = readJson("vectors", "account.json") as { cases: { name: string; message: unknown; accept: boolean }[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(20);
    const filter = new PolicyFilter();
    for (const testCase of vectors.cases) {
      const answer = filter.account(testCase.message);
      if (testCase.accept) {
        expect(answer, testCase.name).toEqual({ accept: testCase.message });
        continue;
      }
      if (!("refuse" in answer)) throw new Error(`${testCase.name}: accepted`);
      const carried = testCase.message && typeof testCase.message === "object" && !Array.isArray(testCase.message) ? (testCase.message as Record<string, unknown>) : {};
      for (const key of ["username", "password", "confirm"]) {
        const value = carried[key];
        if (typeof value === "string" && value.length > 0) expect(answer.refuse[FAILED].includes(value), `${testCase.name}: the refusal names ${key}`).toBe(false);
      }
    }
  });

  it("reads the live requirements gate: automation_update is offered by default and dropped when requirements.toml turns in_app_local_automation off", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-req-"));
    try {
      const askRoot = path.join(home, "ask");
      fs.mkdirSync(askRoot);
      const start = { id: 1, method: "thread/start", params: { cwd: "/work/repo", windowTools: ["automation_update"] } };
      const offered = (): boolean => {
        const answer = new PolicyFilter().fromPanel(start, new EditorPrompts({ prompt: null, airgapped: false, askRoot }));
        const params = sent(answer).params as Record<string, unknown>;
        return JSON.stringify(params.dynamicTools ?? []).includes("automation_update");
      };
      expect(offered()).toBe(true);
      fs.writeFileSync(path.join(home, "requirements.toml"), "[features]\nin_app_local_automation = false\n");
      expect(offered()).toBe(false);
      fs.writeFileSync(path.join(home, "requirements.toml"), "[features]\nin_app_local_automation = true\n");
      expect(offered()).toBe(true);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("reads the machine-wide requirements file on Windows (%ProgramData%\\OpenAI\\Codex), not only the user's", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-win-"));
    try {
      const programData = path.join(home, "ProgramData");
      fs.mkdirSync(path.join(programData, "OpenAI", "Codex"), { recursive: true });
      const askRoot = path.join(home, "user", "ask");
      fs.mkdirSync(askRoot, { recursive: true });
      const start = { id: 1, method: "thread/start", params: { cwd: "/work/repo", windowTools: ["automation_update"] } };
      const offered = (): boolean => {
        const prompts = new EditorPrompts({ prompt: null, airgapped: false, askRoot, automationsEnabled: () => automationsEnabledByRequirements(path.dirname(askRoot), "win32", programData) });
        const params = sent(new PolicyFilter().fromPanel(start, prompts)).params as Record<string, unknown>;
        return JSON.stringify(params.dynamicTools ?? []).includes("automation_update");
      };
      expect(requirementsFiles("", "win32", "D:\\PD").at(-1)).toMatch(/PD.OpenAI.Codex.requirements\.toml$/);
      expect(offered()).toBe(true);
      fs.writeFileSync(path.join(programData, "OpenAI", "Codex", "requirements.toml"), "[features]\nin_app_local_automation = false\n");
      expect(offered()).toBe(false);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("ignores the process environment's ProgramData for the machine file, and an empty Ask root names no current-folder file", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-env-"));
    const before = process.env.ProgramData;
    const cwd = process.cwd();
    try {
      process.env.ProgramData = home;
      expect(requirementsFiles("", "win32").every((file) => !file.startsWith(home))).toBe(true);
      // An empty Ask root (no Ragon home known) must not read ./requirements.toml from the working folder.
      process.chdir(home);
      fs.writeFileSync(path.join(home, "requirements.toml"), "[features]\nin_app_local_automation = false\n");
      const prompts = new EditorPrompts({ prompt: null, airgapped: false, askRoot: "" });
      expect(prompts.automationsEnabled()).toBe(true);
    } finally {
      process.chdir(cwd);
      if (before === undefined) delete process.env.ProgramData;
      else process.env.ProgramData = before;
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("answers a refusal the way the desktop app does", () => {
    expect(FAILED).toBe(DESKTOP_FAILED);
    const answer = new PolicyFilter().fromPanel({ id: 1, method: "fs/writeFile", params: { path: "/etc/x", dataBase64: "" } }, editor(false));
    expect(answer).toEqual({ refuse: { [DESKTOP_FAILED]: "the Ragon UI does not send fs/writeFile" } });
    expect(new PolicyFilter().fromPanel({ id: 2, method: "account/login/start", params: {} }, editor(false))).toHaveProperty("refuse");
    expect(new PolicyFilter().fromPanel("not an object", editor(false))).toEqual({ refuse: { [FAILED]: "a message must be a JSON object" } });
  });

  it("refuses what fetches a plugin or runs a ! command while airgapped is on, and lets it through at off", () => {
    const messages = [
      { id: 1, method: "plugin/install", params: { pluginName: "x" } },
      { id: 2, method: "marketplace/add", params: { source: "a-marketplace" } },
      { id: 3, method: "marketplace/upgrade", params: {} },
      { id: 4, method: "thread/shellCommand", params: { threadId: "t1", command: "ls" } },
    ];
    expect([...POLICY.airgappedRefusedRequests].sort()).toEqual(messages.map((message) => message.method).sort());
    for (const message of messages) {
      const on = new PolicyFilter().fromPanel(message, editor(true));
      expect("refuse" in on && on.refuse[FAILED].includes("airgapped is on"), message.method).toBe(true);
      expect(new PolicyFilter().fromPanel(message, editor(false)), message.method).toHaveProperty("send");
    }
  });

  it("sends an answer only to a request the server is still waiting on", () => {
    const filter = new PolicyFilter();
    const answer = { id: 7, result: { decision: "accept" } };
    expect(filter.fromPanel(answer, editor(false))).toHaveProperty("refuse");
    filter.fromServer(JSON.stringify({ id: 7, method: "item/fileChange/requestApproval", params: { threadId: "t1" } }));
    expect(filter.pendingRequests()).toEqual(["7"]);
    expect(sent(filter.fromPanel(answer, editor(false)))).toEqual(answer);
    expect(filter.pendingRequests()).toEqual([]);
    // Answered once: a second answer is refused.
    expect(filter.fromPanel(answer, editor(false))).toHaveProperty("refuse");
    // Resolved by the server (answered elsewhere, or its turn ended): no answer any more.
    filter.fromServer(JSON.stringify({ id: "a", method: "item/commandExecution/requestApproval", params: {} }));
    filter.fromServer(JSON.stringify({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: "a" } }));
    expect(filter.fromPanel({ id: "a", result: { decision: "accept" } }, editor(false))).toHaveProperty("refuse");
    // A new child: nothing is pending.
    filter.fromServer(JSON.stringify({ id: 9, method: "item/commandExecution/requestApproval", params: {} }));
    filter.reset();
    expect(filter.fromPanel({ id: 9, result: {} }, editor(false))).toHaveProperty("refuse");
  });

  describe("which request an answer is for", () => {
    const file = { method: "item/fileChange/requestApproval", params: { threadId: "t", turnId: "u", itemId: "i" } };
    const command = { method: "item/commandExecution/requestApproval", params: { threadId: "t", turnId: "u", itemId: "i", command: "ls" } };
    const accept = (seen?: unknown) => ({ id: 7, result: { decision: "accept" }, ...(seen === undefined ? {} : { seen }) });
    const asked = (...requests: object[]) => {
      const filter = new PolicyFilter();
      for (const request of requests) filter.fromServer(JSON.stringify({ id: 7, ...request }));
      return filter;
    };
    const replaced = { refuse: { [FAILED]: stringsFor("en").approvalReplaced } };

    it("holds an answer to the request its card says it saw, and does not send that on", () => {
      const filter = asked(file, command);
      for (const seen of [file, { ...command, params: { ...command.params, command: "rm" } }, { method: command.method }, null, "x", 7]) {
        expect(filter.fromPanel(accept(seen), editor(false)), JSON.stringify(seen)).toEqual(replaced);
      }
      // The request still waits, and takes one answer.
      expect(sent(filter.fromPanel(accept(command), editor(false)))).toEqual(accept());
      expect(filter.fromPanel(accept(command), editor(false))).toHaveProperty("refuse");
    });

    it("takes an answer that does not say it only while the id has had one request", () => {
      expect(sent(asked(file).fromPanel(accept(), editor(false)))).toEqual(accept());
      expect(sent(asked(file, file).fromPanel(accept(), editor(false)))).toEqual(accept());
      expect(asked(file, command).fromPanel(accept(), editor(false))).toEqual(replaced);
      // Also when the first was answered, or ended elsewhere.
      const answered = asked(file);
      answered.fromPanel(accept(), editor(false));
      const ended = asked(file);
      ended.fromServer(JSON.stringify({ method: "serverRequest/resolved", params: { threadId: "t", requestId: 7 } }));
      for (const filter of [answered, ended]) {
        filter.fromServer(JSON.stringify({ id: 7, ...command }));
        expect(filter.fromPanel(accept(), editor(false))).toEqual(replaced);
        expect(filter.fromPanel({ id: 7, result: { permissions: {}, scope: "turn" } }, editor(false))).toEqual(replaced);
      }
    });

    it("does not take a card left open by a child that ended for the next child's request", () => {
      const open = asked(file);
      open.reset();
      open.fromServer(JSON.stringify({ id: 7, ...command }));
      expect(open.fromPanel(accept(), editor(false))).toEqual(replaced);
      expect(sent(open.fromPanel(accept(command), editor(false)))).toEqual(accept());
      const closed = asked(file);
      closed.fromPanel(accept(), editor(false));
      closed.reset();
      closed.fromServer(JSON.stringify({ id: 7, ...command }));
      expect(sent(closed.fromPanel(accept(), editor(false)))).toEqual(accept());
    });

    it.each([{ result: { decision: "decline" } }, { result: { decision: "cancel" } }, { result: { decision: "denied" } }, { error: { code: -1, message: "no" } }])(
      "sends a refusal whatever its card saw: %j", (answer) => {
        expect(sent(asked(file, command).fromPanel({ id: 7, ...answer }, editor(false)))).toEqual({ id: 7, ...answer });
        expect(sent(asked(file, command).fromPanel({ id: 7, ...answer, seen: file }, editor(false)))).toEqual({ id: 7, ...answer });
      });
  });

  it("drops every dropped thread field from a thread opener", () => {
    for (const method of POLICY.threadOpeners) {
      const params: Record<string, unknown> = { threadId: "t1", cwd: "/work/repo" };
      for (const field of POLICY.droppedThreadFields) params[field] = field === "config" ? { model_provider: "elsewhere" } : "from the page";
      const out = sent(new PolicyFilter().fromPanel({ id: 1, method, params }, editor(false))).params as Record<string, unknown>;
      for (const field of POLICY.droppedThreadFields) expect(out[field], `${method} ${field}`).toBeUndefined();
    }
  });

  it("starts no Ask thread from the editor and uses only a prompt composed beforehand", () => {
    for (const name of POLICY.scratchPrompts) {
      const start = { id: 1, method: "thread/start", params: { prompt: name } };
      expect(promptToCompose(start), name).toBeNull();
      expect(new PolicyFilter().fromPanel(start, editor(false, { name, text: "T" })), name).toEqual({ refuse: { [FAILED]: "Open Ask in the Ragon app to start an Ask thread." } });
      expect(new PolicyFilter().fromPanel(start, editor(false)), name).toEqual({ refuse: { [FAILED]: "Open Ask in the Ragon app to start an Ask thread." } });
    }
    for (const name of POLICY.repoPrompts) {
      const start = { id: 1, method: "thread/start", params: { prompt: name, cwd: "/work/repo" } };
      expect(promptToCompose(start), name).toBeNull();
      expect(new PolicyFilter().fromPanel(start, editor(false)), name).toHaveProperty("refuse");
    }
    const swe = { id: 1, method: "thread/start", params: { prompt: "high-swe" } };
    expect(promptToCompose(swe)).toBe("high-swe");
    expect(new PolicyFilter().fromPanel(swe, editor(false))).toEqual({ refuse: { [FAILED]: "The prompt high-swe could not be composed." } });
    expect((sent(new PolicyFilter().fromPanel(swe, editor(false, { name: "high-swe", text: "SWE" }))).params as Record<string, unknown>).baseInstructions).toBe("SWE");
    const prompts = editor(false);
    expect(prompts.isBridge()).toBe(false);
    expect(prompts.repoCheckout("/work/repo")).toBeNull();
    expect(prompts.workspaceSandbox("t1")).toEqual(NO_EXTRAS);
  });

  it("keeps the app's Ask threads in their folder and sandbox, told by the Ask root", () => {
    const prompts = editor(false);
    expect(prompts.scratchFolderOf("ask-1")).toBe(ASK_FOLDER);
    expect(prompts.scratchFolderOf("w1")).toBeNull();
    expect(prompts.scratchFolderOf("../project")).toBeNull();
    expect(prompts.workFolder(path.join(HOME, "project"))).toBe(true);
    expect(prompts.workFolder(ASK_FOLDER)).toBe(false);
    expect(prompts.workFolder("project")).toBe(false);
    const resume = { id: 1, method: "thread/resume", params: { threadId: "ask-1", cwd: "/", sandbox: "danger-full-access" } };
    const resumed = sent(new PolicyFilter().fromPanel(resume, prompts)).params as Record<string, unknown>;
    expect(resumed.cwd).toBe(ASK_FOLDER);
    expect(resumed.sandbox).not.toBe("danger-full-access");
    const turn = { id: 2, method: "turn/start", params: { threadId: "ask-1", input: [], cwd: "/", sandboxPolicy: { type: "dangerFullAccess" } } };
    const params = sent(new PolicyFilter().fromPanel(turn, prompts)).params as Record<string, unknown>;
    for (const field of POLICY.pinnedTurnFields) expect(params[field], field).toBeUndefined();
    // A Work thread's turn is not the policy's to place: as asked.
    const work = sent(new PolicyFilter().fromPanel({ ...turn, params: { ...turn.params, threadId: "w1" } }, prompts)).params as Record<string, unknown>;
    expect(work.sandboxPolicy).toEqual({ type: "dangerFullAccess" });
  });

  it("passes the server's frames on, remembers thread folders, and holds back a line that is not the protocol", () => {
    const filter = new PolicyFilter();
    expect(filter.fromServer("")).toBeNull();
    expect(filter.fromServer("Starting server…")).toEqual({ protocolError: "Starting server…" });
    expect(filter.fromServer("[1,2]")).toEqual({ protocolError: "[1,2]" });
    expect(filter.fromServer(JSON.stringify({ id: 3 }))).toEqual({ protocolError: JSON.stringify({ id: 3 }) });
    const started = { method: "thread/started", params: { thread: { id: "t1", cwd: "/work/repo" } } };
    expect(filter.fromServer(JSON.stringify(started))).toEqual({ deliver: started });
    expect(filter.placeOf("t1")).toBe("/work/repo");
    expect(filter.fromServer(JSON.stringify({ id: 4, result: { thread: { id: "t2", cwd: "/work/other" } } }))).toHaveProperty("deliver");
    expect(filter.placeOf("t2")).toBe("/work/other");
    expect(filter.pendingRequests()).toEqual([]);
  });
});

it("stops remembering thread folders at the bound, and still follows the threads it knows", () => {
  const filter = new PolicyFilter();
  const line = (thread: string) => JSON.stringify({ method: "thread/started", params: { thread: { id: thread, cwd: "/w" } } });
  for (let i = 0; i < MAX_PLACES; i++) expect(filter.fromServer(line(`t${i}`))).toHaveProperty("deliver");
  expect(filter.fromServer(line("t0"))).toHaveProperty("deliver");
  expect(filter.fromServer(line("one-more"))).toEqual({ stateLimit: true });
});

it("returns the editor-language refusal when a named prompt is unavailable", () => {
  const request = { id: 8, method: "thread/start", params: { prompt: "high-swe" } };
  const previous = registered.language;
  try {
    registered.language = "fr-CA";
    expect(new PolicyFilter().fromPanel(request, editor(false))).toEqual({
      refuse: { [FAILED]: "Impossible de préparer l’invite high-swe." },
    });
  } finally {
    registered.language = previous;
  }
});
