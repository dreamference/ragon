// @vitest-environment happy-dom
// The whole window: <App /> against a fake desktop bridge.
// A command or a queued-message edit that the server refuses gives the person's words back (trackers #4134, #4132).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };

const FOLDER = "/scratch/project";
const STORED = { welcomed: true, summarizeThreads: false };
const chat = (id: string, more: Record<string, unknown> = {}) => ({
  id, preview: `about ${id}`, cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode", ...more,
});
const asked = (thread: ReturnType<typeof chat>, question: string) => ({
  ...thread,
  turns: [{
    id: `${thread.id}-turn`, status: "completed", error: null, durationMs: 1,
    items: [{ type: "userMessage", id: "q", content: [{ type: "text", text: question, text_elements: [] }] }],
  }],
});

/** The server refuses what `refused` names (a JSON-RPC error); the main process refuses the message types of `failing`. */
function fakeBridge({ refused = [], failing = [], declined = [], answers: extra = {} }: { refused?: string[]; failing?: string[]; declined?: string[]; answers?: Record<string, unknown> } = {}) {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/list": { data: [chat("thread-1")], nextCursor: null },
    "thread/resume": { thread: asked(chat("thread-1"), "the first task") },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
    ...extra,
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (failing.includes(message.type)) throw new Error("Synthetic refusal");
      if (declined.includes(message.type)) return { ok: false, reason: "The advisor could not be reached." };
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER, thread: "thread-1" };
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "prefs/read") return STORED;
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        const answer = answers[request.method];
        const result = typeof answer === "function" ? (answer as (asking: Request) => unknown)(request) : answer;
        const payload = refused.includes(request.method) ? { id: request.id, error: { code: -32000, message: "Synthetic refusal" } } : { id: request.id, result: result ?? {} };
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return requests;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
  window.location.hash = "";
});

const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
const methods = (requests: Request[]) => requests.map((request) => request.method);

async function typeInComposer(text: string): Promise<void> {
  const textarea = composer();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
    textarea.setSelectionRange(text.length, text.length);
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(key: string, target: Element = document.body): Promise<void> {
  await act(async () => { target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
}

async function openWindow(requests: Request[]): Promise<void> {
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(methods(requests)).toContain("thread/resume"));
  await vi.waitFor(() => expect(host.querySelector(".thread-pane .turns .item.user")).not.toBeNull());
}

describe("a slash command refused by the window keeps the draft", () => {
  // Expected failure, bug #6190.
  it.fails.each([
    ["work", "/goal fix the tests", "Open a chat to set its goal."],
    ["work", "/rename draft name", "Open a chat to rename it."],
    ["work", "/plan think this through", "The server offers no Plan mode."],
    ["work", "/night add update the docs", "Open a chat in a project to queue a task for it."],
    ["ask", "/init keep these words", "/init is Work's: open a chat in a project."],
  ])("in %s keeps %s when the window refuses it (#6190)", async (view, words, message) => {
    window.location.hash = `#${view}`;
    const requests = fakeBridge({ answers: { "thread/list": { data: [], nextCursor: null } } });
    const bridge = window.electronBridge!;
    const send = bridge.sendMessageFromView.bind(bridge);
    bridge.sendMessageFromView = async (value) =>
      (value as { type: string }).type === "work/target" ? { cwd: null } : send(value);
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(methods(requests)).toContain("thread/list"));
    await vi.waitFor(() => expect(composer()?.disabled).toBe(false));
    await typeInComposer(words);
    expect(composer().value).toBe(words);
    await press("Enter", composer());
    expect(composer().value).toBe(words);
    expect(host.querySelector(".toast.notice")?.textContent).toContain(message);
  });
});

describe("a command the server refuses gives its words back", () => {
  it("puts /goal and its words back in the composer when thread/goal/set is refused (#4134)", async () => {
    const requests = fakeBridge({ refused: ["thread/goal/set"] });
    await openWindow(requests);
    await typeInComposer("/goal ship the release");
    await press("Enter", composer());
    await vi.waitFor(() => expect(methods(requests)).toContain("thread/goal/set"));
    await vi.waitFor(() => expect(composer().value).toBe("/goal ship the release"));
  });

  it("puts /night add and its words back in the composer when the task cannot be queued (#4134)", async () => {
    const requests = fakeBridge({ failing: ["night/add"] });
    await openWindow(requests);
    await typeInComposer("/night add tidy the logs");
    await press("Enter", composer());
    await vi.waitFor(() => expect(composer().value).toBe("/night add tidy the logs"));
  });

  it("puts /advisor and its question back in the composer when the advisor cannot be reached (#4134)", async () => {
    const requests = fakeBridge({ failing: ["work/advise"] });
    await openWindow(requests);
    await typeInComposer("/advisor is this safe?");
    await press("Enter", composer());
    await vi.waitFor(() => expect(composer().value).toBe("/advisor is this safe?"));
  });

  it("puts /advisor and its question back when the advisor answers with a refusal line instead of throwing (#4134)", async () => {
    const requests = fakeBridge({ declined: ["work/advise"] });
    await openWindow(requests);
    await typeInComposer("/advisor is this safe?");
    await press("Enter", composer());
    await vi.waitFor(() => expect(composer().value).toBe("/advisor is this safe?"));
  });

  it("leaves the composer empty when /goal is accepted", async () => {
    const requests = fakeBridge({ answers: { "thread/goal/set": { goal: { threadId: "thread-1", objective: "ship", status: "active", tokenBudget: null, tokensUsed: 0, timeUsedSeconds: 0, createdAt: 1, updatedAt: 1 } } } });
    await openWindow(requests);
    await typeInComposer("/goal ship");
    await press("Enter", composer());
    await vi.waitFor(() => expect(methods(requests)).toContain("thread/goal/set"));
    await act(async () => undefined);
    expect(composer().value).toBe("");
  });
});

describe("an edit of a queued message the server refuses stays in its field", () => {
  const running = () => ({ ...asked(chat("thread-1"), "the first task"), status: { type: "active", activeFlags: [] }, turns: [{ ...asked(chat("thread-1"), "x").turns[0], id: "turn-1", status: "inProgress" }] });

  it("keeps the field open with the edited words when the change is refused (#4132)", async () => {
    const queued = { id: "q1", clientUserMessageId: "c1", input: [{ type: "text", text: "a follow-up", text_elements: [] }] };
    const requests = fakeBridge({ refused: ["thread/queue/update"], answers: { "thread/resume": { thread: running() }, "thread/queue/list": { data: [queued], items: [queued], queue: [queued] } } });
    await openWindow(requests);
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { method: "thread/queue/changed", params: { threadId: "thread-1" } } } })); });
    const edit = await vi.waitFor(() => { const button = host.querySelector<HTMLButtonElement>('.queued button[aria-label="Edit the queued message"]'); expect(button).not.toBeNull(); return button!; });
    await act(async () => edit.click());
    const field = () => host.querySelector<HTMLInputElement>(".queued-edit")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), "an edited follow-up");
      field().dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Enter", field());
    await vi.waitFor(() => expect(methods(requests).some((method) => method.includes("queue"))).toBe(true));
    await act(async () => undefined);
    expect(field()?.value).toBe("an edited follow-up");
  });
});
