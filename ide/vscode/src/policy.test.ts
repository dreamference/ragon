// T1 (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §9): `ragon web`'s conformance cases
// (ragon-rs/web/vectors/outgoing.json and account.json) through the extension host's filter, with the
// stubs every implementation uses: a prompt composes to "PROMPT:<name>", scratch folders are
// "SCRATCH/1", "SCRATCH/2", ... counted across the whole file, a thread "ask-*" or "chat-*" is an Ask
// thread whose folder is "ASK/<id>", and "WORK/..." is a Work folder. A case's pending server requests
// reach the filter the way the child sends them, as server requests on its stdout.

import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { FAILED as DESKTOP_FAILED } from "../../../desktop/electron/src/api";
import type { PromptSource, WorkspaceSandbox } from "../../../desktop/shared/policy";
import { EditorPrompts, FAILED, POLICY, PolicyFilter, TEXT, isRefusal, type FromPanel } from "./policy";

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
  repoCheckouts?: Record<string, boolean>;
  repoThreads?: Record<string, string>;
  repoFullAccess?: string[];
  bridge?: boolean;
  workspaceSandbox?: Partial<WorkspaceSandbox>;
}

const readJson = (...parts: string[]): unknown => JSON.parse(fs.readFileSync(path.join(WEB, ...parts), "utf8"));

/** The editor's source as a host builds it, with no Ask thread known and the level given. */
const editor = (airgapped: boolean, prompt: { name: string; text: string } | null = null) =>
  new EditorPrompts({ prompt, airgapped, scratchFolderOf: () => null });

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
  it("is the file ragon web compiles in: 74 allowed requests, never fs/writeFile or account/login/start", () => {
    const file = readJson("policy.json") as { allowedRequests: string[]; droppedThreadFields: string[] };
    expect([...POLICY.allowedRequests].sort()).toEqual([...file.allowedRequests].sort());
    expect(POLICY.allowedRequests.size).toBe(74);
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
      repoCheckout: (cwd) => testCase.repoCheckouts?.[cwd] ?? null,
      repoThreadCwd: (thread) => testCase.repoThreads?.[thread] ?? null,
      repoThreadFullAccess: (thread) => (testCase.repoFullAccess ?? []).includes(thread),
      isBridge: () => Boolean(testCase.bridge),
      workspaceSandbox: () => ({ ...NO_EXTRAS, ...testCase.workspaceSandbox }),
      workFolder: (cwd) => cwd.startsWith("WORK/"),
    };
    for (testCase of vectors.cases) {
      expect(["off", "on"], testCase.name).toContain(testCase.airgapped ?? "off");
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

  it("drops every dropped thread field from a thread opener", () => {
    for (const method of POLICY.threadOpeners) {
      const params: Record<string, unknown> = { threadId: "t1", cwd: "/work/repo" };
      for (const field of POLICY.droppedThreadFields) params[field] = field === "config" ? { model_provider: "elsewhere" } : "from the page";
      const out = sent(new PolicyFilter().fromPanel({ id: 1, method, params }, editor(false))).params as Record<string, unknown>;
      for (const field of POLICY.droppedThreadFields) expect(out[field], `${method} ${field}`).toBeUndefined();
    }
  });

  it("starts no Ask thread from the editor and uses only a prompt composed beforehand", () => {
    const ask = new PolicyFilter().fromPanel({ id: 1, method: "thread/start", params: { prompt: "ask" } }, editor(false, { name: "ask", text: "T" }));
    expect(ask).toEqual({ refuse: { [FAILED]: TEXT.noAskThreads } });
    const prompts = editor(false);
    expect(() => prompts.composed("ask")).toThrow(TEXT.noPrompt("ask"));
    expect(prompts.isBridge()).toBe(false);
    expect(prompts.repoCheckout("/work/repo")).toBeNull();
    expect(prompts.workFolder("/work/repo")).toBe(false);
    expect(prompts.workspaceSandbox("t1")).toEqual(NO_EXTRAS);
    // An existing Ask thread resumes in its folder, as in the desktop app.
    const resumed = new EditorPrompts({ prompt: null, airgapped: false, scratchFolderOf: (thread) => (thread === "ask-1" ? "ASK/ask-1" : null) });
    const out = sent(new PolicyFilter().fromPanel({ id: 1, method: "thread/resume", params: { threadId: "ask-1", cwd: "/" } }, resumed)).params as Record<string, unknown>;
    expect(out.cwd).toBe("ASK/ask-1");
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
