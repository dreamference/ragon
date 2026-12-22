// @vitest-environment happy-dom
// Command review (tracker #1026): the first Work task after a start, sent from the composer of the whole
// window while the app-server has not yet answered `config/read`, and never with Settings opened.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
type Reply = { result: unknown } | { error: { code: number; message: string } };

const FOLDER = "/scratch/project";
const ON: Reply = { result: { config: { approval_policy: "never", features: { desktop_review_settings: true } } } };
const OFF: Reply = { result: { config: { approval_policy: "never" } } };
const FAILED: Reply = { error: { code: -32603, message: "config.toml cannot be read" } };
const THREAD = {
  id: "thread-1", preview: "", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

/** The main process and the app-server behind it. It answers at once, except `config/read`: the test does that. */
function fakeBridge() {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  const reply = (id: number, answer: Reply) =>
    window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id, ...answer } } }));
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER };
      if (message.type === "prefs/read") return { welcomed: true, commandReviewer: "user", commandApprovalPolicy: "on-request" };
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (request.method !== "config/read") queueMicrotask(() => reply(request.id, { result: answers[request.method] ?? {} }));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  const of = (method: string) => requests.filter((request) => request.method === method);
  const answered = new Set<number>();
  /** Answers every `config/read` still waiting. */
  const answerConfig = (answer: Reply) => act(async () => {
    for (const { id } of of("config/read").filter((request) => !answered.has(request.id))) {
      answered.add(id);
      reply(id, answer);
    }
  });
  return { of, answerConfig };
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.history.replaceState(null, "", "#work");
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  vi.unstubAllGlobals();
});

/** Starts the window and sends one task from its ready folder. */
async function sendFirstTask() {
  const server = fakeBridge();
  await act(async () => root.render(<App />));
  const textarea = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    expect(host.textContent).toContain("project");
    return found!;
  });
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "the first task");
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
  // Long enough for a request that waits for nothing to leave the window.
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 50)); });
  return server;
}

describe("Command review on the first task after a start", () => {
  it("waits for the switch, then sends the saved choice", async () => {
    const server = await sendFirstTask();
    expect(server.of("thread/start")).toEqual([]);
    await server.answerConfig(ON);
    await vi.waitFor(() => expect(server.of("turn/start")).toHaveLength(1));
    expect(server.of("thread/start")).toHaveLength(1);
    expect(server.of("thread/start")[0].params).toMatchObject({ cwd: FOLDER, approvalPolicy: "on-request", approvalsReviewer: "user" });
  });

  it("sends no choice with the switch off", async () => {
    const server = await sendFirstTask();
    await server.answerConfig(OFF);
    await vi.waitFor(() => expect(server.of("turn/start")).toHaveLength(1));
    const { params } = server.of("thread/start")[0];
    expect(params.cwd).toBe(FOLDER);
    expect(params).not.toHaveProperty("approvalPolicy");
    expect(params).not.toHaveProperty("approvalsReviewer");
  });

  it("starts no task when the switch cannot be read, says so, and reads it again for the next one", async () => {
    const server = await sendFirstTask();
    await server.answerConfig(FAILED);
    expect(server.of("thread/start")).toEqual([]);
    expect(host.textContent).toContain("config.toml cannot be read");
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await server.answerConfig(ON);
    await vi.waitFor(() => expect(server.of("thread/start")).toHaveLength(1));
    expect(server.of("thread/start")[0].params).toMatchObject({ approvalPolicy: "on-request", approvalsReviewer: "user" });
  });
});
