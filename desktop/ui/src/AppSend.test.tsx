// @vitest-environment happy-dom
// The whole window (tracker #262): <App /> against a fake desktop bridge, one message typed into the
// composer and sent, and the app-server requests that must leave the window for it.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
/** A message the window sends its own main process (bridge.ts `send`). */
type Sent = { type: string; message?: Request; cwd?: string; root?: string; values?: Record<string, unknown> };

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

/** The main process and, behind `work/send`, the app-server: it answers every request it reads. */
function fakeBridge({ stallFirstInitialize = false } = {}) {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (stallFirstInitialize && request.method === "initialize" && requests.length === 1) return undefined;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: answers[request.method] ?? {} } },
        })));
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
  window.location.hash = "";
  // The window also asks its origin for things a desktop app serves itself; none of them matter here.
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
});

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("App", () => {
  it("still says why a silent model node's turn was stopped, and how to go on, after the page is reloaded", async () => {
    const stopped = "The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume thread-1";
    const turn = (status: string) => ({ id: "turn-1", items: [], status, error: null });
    let status = "inProgress";
    window.location.hash = "#work";
    const open = async () => {
      const requests = fakeBridge();
      const bridge = window.electronBridge!;
      const answer = bridge.sendMessageFromView;
      bridge.sendMessageFromView = async (sent) => {
        const message = sent as { type: string; message?: Request };
        if (message.type === "work/target") return { cwd: null, thread: "thread-1" };
        const request = message.message;
        if (message.type !== "work/send" || request?.method !== "thread/resume") return answer(sent);
        // What the server knows of the turn: that it was interrupted, not why.
        queueMicrotask(() => say({ id: request.id, result: { thread: { ...THREAD, turns: [turn(status)] } } }));
        return undefined;
      };
      await act(async () => root.render(<App />));
      await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
      await vi.waitFor(() => expect(host.querySelector(`.turn-${status}`)).not.toBeNull());
    };
    const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));

    await open();
    await act(async () => {
      say({ method: "warning", params: { threadId: "thread-1", message: stopped } });
      say({ method: "turn/completed", params: { threadId: "thread-1", turn: turn("interrupted") } });
    });
    expect(host.querySelector(".turn-interrupted")?.textContent).toContain(stopped);

    status = "interrupted";
    act(() => root.unmount());
    root = createRoot(host);
    await open();
    expect(host.querySelector(".turn-interrupted")?.textContent).toContain(stopped);
    expect(host.querySelector(".turn-interrupted")?.textContent).not.toContain("Stopped.");
  });

  it("shows a startup exit and initializes again when Start again is clicked", async () => {
    const requests = fakeBridge({ stallFirstInitialize: true });
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toEqual(["initialize"]));
    expect(host.querySelector(".composer")).toBeNull();

    await act(async () => {
      for (const [channel, payload] of [["work://stderr", "fixture startup failure"], ["work://exit", 1]]) {
        window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } }));
      }
    });
    expect(host.querySelector("h1")?.textContent).toBe("The agent's server stopped");
    expect(host.querySelector(".startup .log")?.textContent).toContain("fixture startup failure");

    const retry = host.querySelector<HTMLButtonElement>(".startup button.primary");
    expect(retry?.textContent).toBe("Start again");
    await act(async () => retry!.click());
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
    expect(requests.filter((request) => request.method === "initialize")).toHaveLength(2);
    expect(host.querySelector(".composer textarea")).not.toBeNull();
  });

  it("starts a thread and a turn for a message sent from the composer", async () => {
    const requests = fakeBridge();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("thread/list"));
    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => type(textarea, "what does this window send?"));
    expect(requests.filter((r) => r.method === "thread/start")).toEqual([]);

    const send = host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]');
    await act(async () => send!.click());

    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("turn/start"));
    const started = requests.filter((r) => r.method === "thread/start");
    expect(started).toHaveLength(1);
    expect(started[0].params.model).toBe("test-model");
    const turn = requests.find((r) => r.method === "turn/start")!;
    expect(turn.params.threadId).toBe("thread-1");
    expect(JSON.stringify(turn.params.input)).toContain("what does this window send?");
    expect(requests.indexOf(started[0])).toBeLessThan(requests.indexOf(turn));
  });

  it("hands the chat back to the local checkout when /local is typed and Enter is pressed (#3360)", async () => {
    const checkout = "/wt/project-thread-1";
    const source = "/scratch/project";
    const link = { checkout, cwd: checkout, source, sourceCwd: source, location: "worktree", snapshot: null };
    // The window's stored preferences: this chat works in its worktree.
    let stored: Record<string, unknown> = { welcomed: true, worktreeThreads: { "thread-1": link } };
    /** Everything the window asked its main process for, as it asked. */
    const asked: Sent[] = [];
    window.location.hash = "#work";
    const requests = fakeBridge();
    const bridge = window.electronBridge!;
    const answer = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (out) => {
      const message = out as Sent;
      asked.push(message);
      switch (message.type) {
        case "work/target": return { cwd: null, thread: "thread-1" };
        case "work/send": {
          const request = message.message;
          if (request?.method !== "thread/resume") return answer(out);
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, result: { thread: THREAD } } },
          })));
          return undefined;
        }
        case "prefs/read": return stored;
        case "prefs/write": stored = { ...stored, ...message.values }; return stored;
        // A git repository around whichever folder the chat works in, on `main`.
        case "git/repos": return [message.cwd];
        case "git/status": return { root: message.root, branch: "main", head: null, upstream: null, ahead: 0, behind: 0, files: [] };
        case "worktree/handoff": return { snapshot: null };
        default: return answer(out);
      }
    };
    await act(async () => root.render(<App />));
    const chip = () => host.querySelector(".worktree-header .chip.location");
    await vi.waitFor(() => expect(chip()?.textContent?.trim()).toBe("worktree · main"));

    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => {
      // As typing leaves the box: the words, the caret after them, then the change.
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "/local");
      textarea.setSelectionRange(6, 6);
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(Array.from(host.querySelectorAll(".completions .completion-label"), (label) => label.textContent)).toEqual(["/local"]);
    await act(async () => textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })));

    await vi.waitFor(() => expect(chip()?.textContent?.trim()).toBe("local · main"));
    expect(chip()?.getAttribute("title")).toBe(source);
    expect(asked.filter((message) => message.type === "worktree/handoff")).toEqual([
      { type: "worktree/handoff", direction: "toLocal", worktree: checkout, local: source, root: null, thread: "thread-1" },
    ]);
    // The chat is remembered as a local one, so the next window opens it there.
    const saved = asked.filter((message) => message.type === "prefs/write")
      .map((message) => message.values?.worktreeThreads as Record<string, { location: string }> | undefined)
      .find((threads) => threads?.["thread-1"]?.location === "local");
    expect(saved?.["thread-1"]).toEqual({ ...link, location: "local" });
    expect(textarea.value).toBe("");
    // A command, not a message: nothing is asked of the agent.
    expect(requests.filter((r) => r.method === "turn/start" || r.method === "thread/start")).toEqual([]);
    expect(host.textContent).not.toContain("already works in the local checkout");
  });
});
