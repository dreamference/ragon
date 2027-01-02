// @vitest-environment happy-dom
// The whole window (tracker #262): <App /> against a fake desktop bridge, one message typed into the
// composer and sent, and the app-server requests that must leave the window for it.
// Its shortcuts too (#3067 #3160 #3049 #3055 #3109): a key pressed the way a keyboard delivers it, from
// the focused element up to the window, and what the user gets for it.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import type { LinkTarget } from "./bridge";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
/** A message the window sends its own main process (bridge.ts `send`). */
type Sent = { type: string; message?: Request; cwd?: string; root?: string; values?: Record<string, unknown> };

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
/** The one turn of a chat on screen: an answer with a code block at the start and another at the end. */
const REPLY = {
  id: "turn-1", status: "completed", error: null, diff: null,
  items: [{ id: "item-1", type: "agentMessage", text: "Before.\n\n```sh\necho first\n```\n\nBetween.\n\n```sh\necho last\n```\n\nAfter." }],
};

/** What `model/list` says of the served model: the efforts it takes, and the one it uses until the user chooses. */
const MODEL = {
  id: "test-model", model: "test-model", displayName: "Test model", description: "",
  supportedReasoningEfforts: [{ reasoningEffort: "low" }, { reasoningEffort: "medium" }, { reasoningEffort: "high" }], defaultReasoningEffort: "medium",
};

/** The main process and, behind `work/send`, the app-server: it answers every request it reads. */
function fakeBridge({ stallFirstInitialize = false, answers: more = {}, launchTarget }: {
  stallFirstInitialize?: boolean; answers?: Record<string, unknown>; launchTarget?: LinkTarget;
} = {}) {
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
    ...more,
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return launchTarget ?? { cwd: null };
      if (message.type === "prefs/read" && launchTarget) return { welcomed: true };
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
/** Puts the real clipboard back after a test that gave the window one of its own; null when none did. */
let restoreClipboard: (() => void) | null = null;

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
  // A test may have opened the window on Work, or a shortcut moved its address: back to where the page starts.
  window.location.hash = "";
  delete window.electronBridge;
  delete window.ragonWindowType;
  restoreClipboard?.();
  restoreClipboard = null;
  vi.unstubAllGlobals();
});

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

type KeyMods = Pick<KeyboardEventInit, "altKey" | "ctrlKey" | "shiftKey" | "metaKey">;

/** Presses a key: it starts at the focused element, as a pressed key does, and bubbles up to the window's handler. */
async function press(key: string, mods: Partial<KeyMods> = {}): Promise<void> {
  await act(async () => {
    // With nothing focused the page itself is where the key lands.
    const focused = document.activeElement;
    (focused?.isConnected ? focused : document.body).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...mods }));
  });
}

/** A clipboard the test can read back: what the window wrote is in the mock's calls. The real one is put back in afterEach. */
function fakeClipboard() {
  const before = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const writeText = vi.fn(async (_text: string) => undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true, writable: true });
  restoreClipboard = () => {
    if (before) Object.defineProperty(navigator, "clipboard", before);
    else Reflect.deleteProperty(navigator, "clipboard");
  };
  return writeText;
}

describe("App", () => {
  async function openAskObserver(status: "idle" | "notLoaded") {
    const question = { ...THREAD, cwd: "/scratch/ask/q-a1", preview: "Question from history", status: { type: status }, turns: [REPLY] };
    const streamed = {
      ...REPLY, id: "follow-up",
      items: [{ id: "follow-up-answer", type: "agentMessage", text: "The second answer reached this window." }],
    };
    const requests = fakeBridge({
      answers: {
        "thread/list": { data: [question], nextCursor: null },
        "thread/read": { thread: question },
        "thread/resume": { thread: question },
      },
    });
    window.ragonWindowType = "web";
    const say = (method: string, params: object) => window.dispatchEvent(new MessageEvent("message", {
      data: { channel: "work://message", payload: { method, params } },
    }));
    await act(async () => root.render(<App />));
    const history = await vi.waitFor(() => {
      const row = host.querySelector<HTMLButtonElement>('[data-thread-id="thread-1"] button.thread');
      expect(row?.textContent).toBe(question.preview);
      return row!;
    });
    await act(async () => history.click());
    const opened = () => requests.filter((request) => request.method === "thread/resume" && request.params.threadId === question.id);
    const followUp = async () => {
      // The app-server scopes turn events to subscribed connections.
      if (opened().length === 1) {
        await act(async () => say("turn/started", { threadId: question.id, turn: { ...streamed, status: "inProgress", items: [] } }));
        expect(host.querySelector(".turn-inProgress")).not.toBeNull();
        await act(async () => say("turn/completed", { threadId: question.id, turn: streamed }));
      }
      expect(host.textContent).toContain(streamed.items[0].text);
      expect(requests.some((request) => request.method === "turn/start")).toBe(false);
    };
    return { question, requests, opened, say, followUp };
  }

  it("receives a follow-up when another browser already loaded the idle Ask question", async () => {
    const observer = await openAskObserver("idle");
    await observer.followUp();
    expect(observer.opened()).toHaveLength(1);
  });

  it("joins an Ask question read from history when another browser starts a turn", async () => {
    const observer = await openAskObserver("notLoaded");
    expect(observer.requests.some((request) => request.method === "thread/read" && request.params.threadId === observer.question.id)).toBe(true);
    expect(observer.opened()).toHaveLength(0);
    // Status broadcasts reach the renderer even before it subscribes to the thread's turn events.
    await act(async () => {
      observer.say("thread/status/changed", { threadId: observer.question.id, status: { type: "active", activeFlags: [] } });
    });
    await observer.followUp();
    expect(observer.opened()).toHaveLength(1);
  });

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

  it.each(["exit", "restart"])("offers Send, not Stop, for the open chat whose turn ended with its server (%s, bug #6799)", async (how) => {
    window.location.hash = "#work";
    const thread = { ...THREAD, cwd: "/scratch/project", preview: "a long task" };
    const requests = fakeBridge({
      launchTarget: { cwd: null, thread: thread.id },
      answers: {
        "thread/list": { data: [thread], nextCursor: null },
        "thread/resume": { thread },
        // The next server reads the turn from its history, where it never ended.
        "thread/read": { thread: { ...thread, turns: [{ id: "turn-1", items: [], status: "interrupted", error: null }] } },
      },
    });
    const tell = (channel: string, payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } }));
    const stop = () => host.querySelector('.composer button[aria-label="Stop"]');
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/resume"));
    await act(async () => tell("work://message", { method: "turn/started", params: { threadId: thread.id, turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
    expect(host.querySelector(".turn-inProgress")).not.toBeNull();
    expect(stop()).not.toBeNull();

    await act(async () => tell(`work://${how}`, null));
    if (how === "exit") {
      const retry = [...host.querySelectorAll<HTMLButtonElement>(".unreachable button")].find((button) => button.textContent === "Try again");
      await act(async () => retry!.click());
    }
    await vi.waitFor(() => expect(requests.filter((request) => request.method === "initialize")).toHaveLength(2));
    await vi.waitFor(() => expect(host.querySelector(".turn-interrupted")).not.toBeNull(), { timeout: 3_000 });
    expect(stop()).toBeNull();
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

  it("sends the Quick Entry question when it opens the first Ask window (bug #4509)", async () => {
    const prompt = "What is new?";
    const requests = fakeBridge({ launchTarget: { cwd: null, thread: null, page: "ask", prompt, send: true } });
    await act(async () => root.render(<App />));

    await vi.waitFor(() => {
      const leaving = requests.filter(({ method }) => method === "thread/start" || method === "turn/start");
      expect(leaving.map(({ method }) => method)).toEqual(["thread/start", "turn/start"]);
      expect(leaving[1].params).toMatchObject({
        threadId: THREAD.id,
        input: [{ type: "text", text: prompt }],
      });
    });
  });

  it.each([false, true])("recalls only saved Ask prompts after leaving the question (#4812, incognito %s)", async (incognito) => {
    const question = { ...THREAD, cwd: "/scratch/ask/q-4812", ephemeral: incognito };
    const requests = fakeBridge({ answers: { "thread/start": { thread: question } } });
    const main = window.electronBridge!;
    const answer = main.sendMessageFromView;
    const forgotten: unknown[] = [];
    main.sendMessageFromView = async (sent) => {
      const message = sent as { type: string; thread?: string };
      if (message.type === "ask/forget") forgotten.push(message.thread);
      return answer(sent);
    };
    await act(async () => root.render(<App />));
    const box = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await vi.waitFor(() => expect(box()).not.toBeNull());
    if (incognito) await act(async () => host.querySelector<HTMLButtonElement>(".quick-ask")!.click());
    await act(async () => type(box(), "a question to recall"));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(requests.find((r) => r.method === "turn/start")?.params.input).toEqual(words("a question to recall")));
    expect(Boolean(requests.find((r) => r.method === "thread/start")?.params.ephemeral)).toBe(incognito);

    await act(async () => host.querySelector<HTMLButtonElement>(".new-question")!.click());
    if (incognito) await vi.waitFor(() => expect(forgotten).toEqual([THREAD.id]));
    expect(box().value).toBe("");
    await act(async () => box().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })));
    expect(box().value).toBe(incognito ? "" : "a question to recall");
  });

  it("reuses a saved Ask attachment when a rejected sibling is removed and the message is retried (#4819)", async () => {
    const question = { ...THREAD, cwd: "/scratch/ask/q-4819", ephemeral: false };
    const requests = fakeBridge({ answers: { "thread/start": { thread: question } } });
    const main = window.electronBridge!;
    const answer = main.sendMessageFromView;
    const saved: string[] = [];
    main.sendMessageFromView = async (sent) => {
      const message = sent as { type: string; thread: string; name: string };
      if (message.type !== "ask/upload") return answer(sent);
      expect(message.thread).toBe(THREAD.id);
      if (message.name === "large.png") throw new Error("The limit is 20 MB.");
      const path = `${question.cwd}/${saved.length ? "report-1.txt" : "report.txt"}`;
      saved.push(path);
      return { path };
    };
    await act(async () => root.render(<App />));
    const box = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    const send = () => act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(box()).not.toBeNull());
    const input = host.querySelector<HTMLInputElement>('input[type="file"][multiple]')!;
    Object.defineProperty(input, "files", { configurable: true, value: [
      new File(["report"], "report.txt", { type: "text/plain" }),
      new File(["fixture"], "large.png", { type: "image/png" }),
    ] });
    await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
    await act(async () => type(box(), "summarize the report"));
    await send();
    await vi.waitFor(() => expect(host.textContent).toContain("The limit is 20 MB."));
    expect(requests.some((r) => r.method === "turn/start")).toBe(false);

    await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Remove large.png"]')!.click());
    await send();
    await vi.waitFor(() => expect(requests.some((r) => r.method === "turn/start")).toBe(true));
    expect(saved).toEqual([`${question.cwd}/report.txt`]);
    expect(JSON.stringify(requests.find((r) => r.method === "turn/start")!.params.input)).toContain("report.txt");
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
        case "git/enclosing": return { root: message.cwd, inside: "" };
        case "git/status": return { root: message.root, branch: "main", head: null, upstream: null, ahead: 0, behind: 0, files: [] };
        case "worktree/handoff": {
          const moved = { ...link, location: "local", handedOff: true };
          stored.worktreeThreads = { "thread-1": moved };
          return { link: moved };
        }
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
    expect(stored.worktreeThreads).toEqual({ "thread-1": { ...link, location: "local", handedOff: true } });
    expect(textarea.value).toBe("");
    // A command, not a message: nothing is asked of the agent.
    expect(requests.filter((r) => r.method === "turn/start" || r.method === "thread/start")).toEqual([]);
    expect(host.textContent).not.toContain("already works in the local checkout");
  });

  // The effort the turn starts with is the one chosen in the composer (tracker #3473).
  it("starts the turn at the effort chosen in the composer's model menu", async () => {
    const requests = fakeBridge({ answers: { "model/list": { data: [MODEL] } } });
    await act(async () => root.render(<App />));
    // Until the user chooses, the chip shows the model's own effort.
    await vi.waitFor(() => expect(host.querySelector(".model-chip .model-effort")?.textContent).toBe("Medium"));

    // The chip opens the menu; the effort is chosen under "Reasoning effort".
    await act(async () => { host.querySelector<HTMLButtonElement>(".model-chip")!.click(); });
    const high = await vi.waitFor(() => {
      const found = Array.from(host.querySelectorAll<HTMLButtonElement>(".model-menu button")).find((button) => button.textContent === "High");
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => { high.click(); });
    expect(host.querySelector(".model-menu")).toBeNull();
    expect(host.querySelector(".model-chip .model-effort")?.textContent).toBe("High");

    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => type(textarea, "what does this window send?"));
    await act(async () => { host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click(); });

    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("turn/start"));
    const turn = requests.find((r) => r.method === "turn/start")!;
    expect(turn.params.threadId).toBe("thread-1");
    expect(turn.params.effort).toBe("high");
    expect(JSON.stringify(turn.params.input)).toContain("what does this window send?");
  });
});

/**
 * The chat's composer in the whole window, on an open chat in a project. The stand-in keeps the
 * queue the app-server would keep and announces each change to it, as the server does.
 */
const SHEETS = { id: "sheets@team", name: "sheets", installed: true, enabled: true, keywords: [] };

async function openChat({ prefs = {}, turns = [] as unknown[], plugins = [SHEETS], models = [] as unknown[], chats = [] as (typeof THREAD)[], settings = {} as Record<string, unknown> } = {}) {
  const queue: { id: string; input: unknown; clientUserMessageId: string }[] = [];
  /** The chat each queued message waits in, by its id. */
  const waitsIn = new Map<string, unknown>();
  /** What the server says to `thread/settings/update`, and when; a test puts its own answer here. */
  const permissions = { answer: async (): Promise<object> => ({ result: {} }) };
  const stored: Record<string, unknown> = { welcomed: true, ...prefs };
  let queued = 0;
  window.location.hash = "#work";
  const requests = fakeBridge({ answers: { "model/list": { data: models }, ...(chats.length ? { "thread/list": { data: chats, nextCursor: null } } : {}) } });
  const bridge = window.electronBridge!;
  const answer = bridge.sendMessageFromView;
  const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  bridge.sendMessageFromView = async (out) => {
    const message = out as Sent;
    if (message.type === "work/target") return { cwd: null, thread: "thread-1" };
    if (message.type === "prefs/read") return stored;
    if (message.type === "prefs/write") return Object.assign(stored, message.values);
    const request = message.type === "work/send" ? message.message : undefined;
    if (!request?.method) return answer(out);
    const { method, params } = request;
    const reply = (result: unknown, changed = false) => {
      requests.push(request);
      queueMicrotask(() => {
        say({ id: request.id, result });
        if (changed) say({ method: "thread/queue/changed", params: { threadId: params.threadId } });
      });
      return undefined;
    };
    switch (method) {
      case "thread/resume":
      case "thread/read": {
        const thread = { ...(chats.find((chat) => chat.id === params.threadId) ?? THREAD), turns };
        return reply({ thread, ...(method === "thread/resume" ? settings : {}) });
      }
      case "thread/settings/update":
        requests.push(request);
        void permissions.answer().then((said) => say({ id: request.id, ...said }));
        return undefined;
      case "plugin/list": return reply({ marketplaces: [{ name: "team", path: "/plugins/team", plugins }] });
      case "thread/fork": return reply({ thread: { ...THREAD, id: "thread-2" } });
      case "skills/list": return reply({ data: [{ cwd: THREAD.cwd, errors: [], skills: [
        { name: "changelog", description: "Write the changelog", path: "/skills/changelog/SKILL.md", scope: "user", enabled: true },
        { name: "deploy", description: "Ship it", path: "/skills/ship-it/SKILL.md", scope: "user", enabled: true },
      ] }] });
      case "thread/queue/list": return reply({ data: queue.filter((item) => waitsIn.get(item.id) === params.threadId) });
      case "thread/queue/add":
        queued += 1;
        waitsIn.set(`queued-${queued}`, params.threadId);
        queue.push({ id: `queued-${queued}`, input: params.input, clientUserMessageId: String(params.clientUserMessageId) });
        return reply({}, true);
      case "thread/queue/delete":
        queue.splice(queue.findIndex((item) => item.id === params.queuedSubmissionId), 1);
        return reply({}, true);
      default: return answer(out);
    }
  };
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/resume"));
  const box = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>('.composer textarea[aria-label="Message"]');
    expect(found).not.toBeNull();
    return found!;
  });
  const write = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, text);
    box.setSelectionRange(text.length, text.length);
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  /** Presses a key in the composer; says whether the window took it (else the browser types it). */
  const press = async (key: string, held: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...held });
    await act(async () => { box.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const click = (selector: string, within: ParentNode = host) => act(async () => within.querySelector<HTMLElement>(selector)!.click());
  const run = () => act(async () => say({ method: "turn/started", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
  const sent = (method: string) => requests.filter((request) => request.method === method).map((request) => request.params);
  const rows = () => Array.from(host.querySelectorAll(".queue .queued-text"), (row) => row.textContent);
  /** The permission the composer names, and a pick of another one from its menu. */
  const shown = () => host.querySelector(".permission-chip")?.getAttribute("aria-label")?.replace("Change permissions: ", "");
  const pick = async (label: string) => {
    await click(".permission-chip");
    const choice = Array.from(host.querySelectorAll<HTMLButtonElement>('.permission-menu [role="menuitemradio"]')).find((item) => item.querySelector(".picker-name")?.textContent === label);
    expect(choice?.disabled).toBe(false);
    await act(async () => choice!.click());
  };
  return { requests, queue, box, write, press, click, run, sent, rows, say, permissions, shown, pick };
}

const words = (text: string) => [{ type: "text", text, text_elements: [] }];

/** Chooses files in the window's own file input, as the system's picker hands them back. */
async function choose(names: string[]): Promise<void> {
  window.electronBridge!.pathForFile = (file: File) => `/pictures/${file.name}`;
  const input = host.querySelector<HTMLInputElement>('input[type="file"][multiple]')!;
  Object.defineProperty(input, "files", { configurable: true, value: names.map((name) => new File(["x"], name, { type: "image/png" })) });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
}

async function addMenuItem(label: string): Promise<void> {
  await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Add"]')!.click());
  const item = Array.from(host.querySelectorAll<HTMLButtonElement>('.add-menu [role="menuitem"]')).find((button) => button.textContent === label);
  expect(item?.textContent).toBe(label);
  await act(async () => item!.click());
}

describe("The composer in the window", () => {
  it("sends a picture with an attachment warning when the served model reads text only", async () => {
    const chat = await openChat({ models: [{ ...MODEL, inputModalities: ["text"] }] });
    await vi.waitFor(() => expect(chat.requests.some((request) => request.method === "model/list")).toBe(true));
    await choose(["photo.png"]);
    expect(host.querySelector(".attachment-name")?.textContent).toBe("photo.png");
    expect(host.querySelector(".attachment-warning")?.textContent).toBe("Text-only model: not seen");
    await chat.write("resize this");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([
      ...words("resize this"), { type: "localImage", path: "/pictures/photo.png" },
    ]);
  });

  it("unsupported_image_drop_offers_working_alternatives (#6500)", async () => {
    const chat = await openChat();
    window.ragonWindowType = "web";
    await chat.write("Keep this draft");
    const file = new File(["image"], "photo.png", { type: "image/png" });
    const picker = host.querySelector<HTMLInputElement>('input[type="file"][multiple]')!;
    Object.defineProperty(picker, "files", { configurable: true, value: [file] });
    await act(async () => picker.dispatchEvent(new Event("change", { bubbles: true })));
    await chat.press("Enter");
    const guidance = "open this chat in Desktop Work or attach the image in browser Ask";
    const toast = () => host.querySelector<HTMLElement>(".toast.notice");
    await vi.waitFor(() => expect(toast()?.textContent).toContain(guidance));
    await chat.click('button[aria-label="Remove photo.png"]');
    await act(async () => toast()!.click());

    for (const shiftKey of [false, true]) {
      const drop = Object.assign(new Event("drop", { bubbles: true, cancelable: true }), {
        dataTransfer: { files: [file] }, shiftKey,
      });
      await act(async () => chat.box.dispatchEvent(drop));
      expect(drop.defaultPrevented).toBe(true);
      expect(toast()?.textContent).toContain(guidance);
      await act(async () => toast()!.click());
    }

    expect(chat.box.value).toBe("Keep this draft");
    expect(chat.sent("turn/start")).toEqual([]);
  });

  it("does not send an attachment whose chip was removed (#3425)", async () => {
    const chat = await openChat();
    await choose(["first.png", "second.png", "third.png"]);
    const chips = () => Array.from(host.querySelectorAll(".attachment-name"), (name) => name.textContent);
    expect(chips()).toEqual(["first.png", "second.png", "third.png"]);
    await chat.click('button[aria-label="Remove second.png"]');
    expect(chips()).toEqual(["first.png", "third.png"]);
    await chat.write("look");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([
      ...words("look"), { type: "localImage", path: "/pictures/first.png" }, { type: "localImage", path: "/pictures/third.png" },
    ]);
  });

  it("queues a follow-up with the other button under a running turn (#3445)", async () => {
    const chat = await openChat();
    await chat.run();
    await chat.write("then run the tests");
    await chat.click(".composer button.other-follow-up");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["then run the tests"]));
    expect(chat.queue.map((item) => item.input)).toEqual([words("then run the tests")]);
    expect(chat.sent("turn/steer")).toEqual([]);
    expect(chat.sent("turn/start")).toEqual([]);
    expect(chat.box.value).toBe("");
  });

  it("queues what Enter sends under a running turn when follow-ups are set to queue (#3445)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    await chat.write("later, please");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["later, please"]));
    expect(chat.sent("turn/steer")).toEqual([]);
    await chat.write("but this one now");
    await chat.click(".composer button.other-follow-up");
    await vi.waitFor(() => expect(chat.sent("turn/steer")).toEqual([{ threadId: "thread-1", input: words("but this one now"), expectedTurnId: "turn-1" }]));
    expect(chat.rows()).toEqual(["later, please"]);
  });

  it("gives a waiting message the permissions picked before it runs (#1048)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    const settings = () => chat.sent("thread/settings/update").map((params) => params.permissions);
    await chat.run();
    // The choice is the chat's: the server is told at once, whether or not a message waits.
    await chat.pick("Read only");
    await vi.waitFor(() => expect(chat.shown()).toBe("Read only"));
    await chat.pick("Ask for approval");
    await vi.waitFor(() => expect(chat.shown()).toBe("Ask for approval"));
    expect(settings()).toEqual([":read-only", ":workspace"]);
    await chat.write("then clean up");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["then clean up"]));
    // The permissions are set before the message can start.
    const order = chat.requests.map((request) => request.method);
    expect(order.lastIndexOf("thread/settings/update")).toBeLessThan(order.indexOf("thread/queue/add"));
    expect(settings().at(-1)).toBe(":workspace");
    // Made stricter while the message waits.
    await chat.pick("Read only");
    await vi.waitFor(() => expect(settings().at(-1)).toBe(":read-only"));
    expect(chat.sent("thread/settings/update").at(-1)).toEqual({ threadId: "thread-1", permissions: ":read-only" });
  });

  it("keeps the permissions of each chat to that chat, with a message waiting in one (#1048)", async () => {
    const chats = ["thread-1", "thread-2"].map((id) => ({ ...THREAD, id, preview: id, cwd: "/work/app" }));
    const chat = await openChat({ prefs: { followUp: "queue" }, chats });
    const go = async (id: string) => {
      await vi.waitFor(() => expect(host.querySelector(`.thread-row[data-thread-id="${id}"] .thread`)).not.toBeNull());
      await chat.click(`.thread-row[data-thread-id="${id}"] .thread`);
      await vi.waitFor(() => expect(host.querySelector(".thread-row.selected")?.getAttribute("data-thread-id")).toBe(id));
    };
    await chat.run();
    await chat.write("then clean up");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["then clean up"]));
    expect(chat.shown()).toBe("Ask for approval");

    await go("thread-2");
    await chat.pick("Read only");
    await vi.waitFor(() => expect(chat.shown()).toBe("Read only"));

    // The waiting message runs under Workspace, and its chat says so.
    await go("thread-1");
    expect(chat.rows()).toEqual(["then clean up"]);
    expect(chat.shown()).toBe("Ask for approval");
    const of = (id: string) => chat.sent("thread/settings/update").filter((params) => params.threadId === id).map((params) => params.permissions);
    expect(of("thread-1")).toEqual([":workspace"]);
    expect(of("thread-2")).toEqual([":read-only"]);
    await go("thread-2");
    expect(chat.shown()).toBe("Read only");
  });

  it("leaves the permissions as they were when the server refuses others, and says so (#1048)", async () => {
    const chat = await openChat();
    chat.permissions.answer = async () => ({ error: { code: -32600, message: "not allowed by this server" } });
    await chat.pick("Read only");
    await vi.waitFor(() => expect(host.textContent).toContain("The permissions of this chat were not changed: not allowed by this server"));
    expect(chat.shown()).toBe("Ask for approval");
    await chat.write("go on");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].permissions).toBe(":workspace");
  });

  it("shows the earlier permissions until the server has taken others, and sends nothing before (#1048)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    let take = () => {};
    const taken = new Promise<object>((resolve) => { take = () => resolve({ result: {} }); });
    chat.permissions.answer = () => taken;
    await chat.run();
    await chat.pick("Read only");
    await vi.waitFor(() => expect(host.textContent).toContain("The server has not taken the permissions yet"), { timeout: 5000 });
    expect(chat.shown()).toBe("Ask for approval");
    await chat.write("then clean up");
    await chat.press("Enter");
    expect(chat.sent("thread/queue/add")).toEqual([]);
    await act(async () => take());
    await vi.waitFor(() => expect(chat.rows()).toEqual(["then clean up"]));
    expect(chat.shown()).toBe("Read only");
    expect(chat.sent("thread/settings/update").map((params) => params.permissions)).not.toContain(":workspace");
    expect(host.textContent).not.toContain("The server has not taken the permissions yet");
  });

  it("does not send a message under other permissions than those it waited for (#1048)", async () => {
    const chat = await openChat();
    let refuse = () => {};
    const refused = new Promise<object>((resolve) => { refuse = () => resolve({ error: { code: -32600, message: "not allowed by this server" } }); });
    chat.permissions.answer = () => refused;
    await chat.pick("Read only");
    await chat.write("only look");
    await chat.press("Enter");
    await act(async () => refuse());
    await vi.waitFor(() => expect(host.textContent).toContain("The permissions of this chat were not changed: not allowed by this server"));
    await vi.waitFor(() => expect(chat.box.value).toBe("only look"));
    expect(chat.sent("turn/start")).toEqual([]);
  });

  it("shows the permissions the server names for the chat, also when another program changes them (#1048)", async () => {
    const named = (id: string, approvalsReviewer = "user") => ({ approvalPolicy: "on-request", approvalsReviewer, activePermissionProfile: { id, extends: null } });
    const chat = await openChat({ settings: named(":read-only") });
    await vi.waitFor(() => expect(chat.shown()).toBe("Read only"));
    const elsewhere = (threadSettings: object) => act(async () => chat.say({ method: "thread/settings/updated", params: { threadId: "thread-1", threadSettings } }));
    await elsewhere(named(":danger-full-access"));
    expect(chat.shown()).toBe("Full access");
    // A reviewer without the workspace profile is not Approve for me, which would give more than the chat has.
    await elsewhere(named(":read-only", "auto_review"));
    expect(chat.shown()).toBe("Read only");
    await chat.write("look");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].permissions).toBe(":read-only");
  });

  it("removes the queued message whose Remove button was clicked, and never sends it (#3427)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    for (const text of ["keep the first", "drop the second", "keep the third"]) {
      await chat.write(text);
      await chat.press("Enter");
    }
    await vi.waitFor(() => expect(chat.rows()).toEqual(["keep the first", "drop the second", "keep the third"]));
    await chat.click('button[aria-label="Remove from the queue"]', host.querySelectorAll(".queue .queued")[1]);
    await vi.waitFor(() => expect(chat.rows()).toEqual(["keep the first", "keep the third"]));
    // The server starts what its queue holds when the turn ends; the removed message is not in it.
    expect(chat.queue.map((item) => item.input)).toEqual([words("keep the first"), words("keep the third")]);
    expect(chat.sent("thread/queue/delete")).toEqual([{ threadId: "thread-1", queuedSubmissionId: "queued-2" }]);
    expect([...chat.sent("turn/steer"), ...chat.sent("turn/start")]).toEqual([]);
  });

  it("steers a queued message into the running turn with Steer now (#3450)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    for (const text of ["wait for later", "use the other branch"]) {
      await chat.write(text);
      await chat.press("Enter");
    }
    await vi.waitFor(() => expect(chat.rows()).toEqual(["wait for later", "use the other branch"]));
    await chat.click(".link-button", host.querySelectorAll(".queue .queued")[1]);
    await vi.waitFor(() => expect(chat.rows()).toEqual(["wait for later"]));
    expect(chat.sent("turn/steer")).toEqual([{ threadId: "thread-1", input: words("use the other branch"), expectedTurnId: "turn-1" }]);
    expect(chat.queue.map((item) => item.input)).toEqual([words("wait for later")]);
  });

  it("takes the last message back on Esc Esc: a version from before it, with its words to edit (#3455)", async () => {
    const turn = (id: string, text: string) => ({ id, status: "completed", error: null, items: [{ type: "userMessage", id: `${id}-said`, clientId: null, content: words(text) }] });
    const chat = await openChat({ turns: [turn("turn-a", "set up the project"), turn("turn-b", "delete the old tests")] });
    await chat.press("Escape");
    expect(chat.sent("thread/fork")).toEqual([]);
    await chat.press("Escape");
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>('.composer textarea[aria-label="Message"]')!.value).toBe("delete the old tests"));
    expect(chat.sent("thread/fork")).toEqual([{ threadId: "thread-1", beforeTurnId: "turn-b", model: "test-model" }]);
  });

  it("lists skills at $ and sends the chosen one with the message (#3465)", async () => {
    const chat = await openChat();
    await vi.waitFor(() => expect(chat.sent("skills/list")).toHaveLength(1));
    await chat.write("$");
    const offered = () => Array.from(host.querySelectorAll('[aria-label="Skills"] .completion-label'), (label) => label.textContent);
    await vi.waitFor(() => expect(offered()).toEqual(["$changelog", "$deploy"]));
    await chat.press("ArrowDown");
    await chat.press("Enter");
    expect(chat.box.value).toBe("$deploy ");
    expect(chat.sent("turn/start")).toEqual([]);
    await chat.write("$deploy to staging");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([...words("$deploy to staging"), { type: "skill", name: "deploy", path: "/skills/ship-it/SKILL.md" }]);
  });

  it.each([
    { enterBehaviour: "enter", draft: "one line", newLine: { shiftKey: true }, sends: {} },
    { enterBehaviour: "ctrlEnter", draft: "one line", newLine: {}, sends: { ctrlKey: true } },
    { enterBehaviour: "multiline", draft: "two\nlines", newLine: {}, sends: { ctrlKey: true } },
    { enterBehaviour: "multiline", draft: "one line", newLine: { shiftKey: true }, sends: {} },
  ])("sends or starts a new line on Enter as set to $enterBehaviour, with $draft (#3442)", async ({ enterBehaviour, draft, newLine, sends }) => {
    const chat = await openChat({ prefs: { enterBehaviour } });
    await chat.write(draft);
    // Left to the browser, which puts the new line into the box.
    expect(await chat.press("Enter", newLine)).toBe(false);
    expect(chat.sent("turn/start")).toEqual([]);
    expect(chat.box.value).toBe(draft);
    expect(await chat.press("Enter", sends)).toBe(true);
    await vi.waitFor(() => expect(chat.sent("turn/start").map((params) => params.input)).toEqual([words(draft)]));
    expect(chat.box.value).toBe("");
  });

  it("opens the file picker from Files and folders in the add menu (#3523)", async () => {
    await openChat();
    const opened = vi.fn();
    host.querySelector('input[type="file"][multiple]')!.addEventListener("click", opened);
    await addMenuItem("Files and folders");
    expect(opened).toHaveBeenCalledTimes(1);
    expect(host.querySelector(".add-menu")).toBeNull();
  });

  it("opens a new project from Work in a project in the add menu (#3526)", async () => {
    await openChat();
    expect(host.querySelector(".project-dialog")).toBeNull();
    await addMenuItem("Work in a project");
    await vi.waitFor(() => expect(host.querySelector(".project-dialog h2")?.textContent).toBe("New project"));
    expect(host.querySelector(".add-menu")).toBeNull();
  });

  it("lists an installed plugin in the add menu (#3529)", async () => {
    await openChat();
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Add"]')!.click());
    expect(host.querySelector(".add-menu h3")?.textContent).toBe("Plugins");
  });
  it("lists only the installed plugins that are on, and mentions the chosen one in the turn (#3816)", async () => {
    const chat = await openChat({ plugins: [SHEETS, { ...SHEETS, id: "slides@team", name: "slides", installed: false }, { ...SHEETS, id: "mail@team", name: "mail", enabled: false }] });
    await chat.click('.composer button[aria-label="Add"]');
    expect(Array.from(host.querySelectorAll(".add-menu h3 ~ button"), (entry) => entry.textContent)).toEqual(["sheets"]);
    await chat.click(".add-menu h3 ~ button");
    expect(chat.box.value).toBe("@sheets ");
    await chat.write("@sheets total the column");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([...words("@sheets total the column"), { type: "mention", name: "sheets", path: "plugin://sheets@team" }]);
  });

  it("shows no Plugins heading when no plugin is installed (#3816)", async () => {
    const chat = await openChat({ plugins: [{ ...SHEETS, installed: false }] });
    await chat.click('.composer button[aria-label="Add"]');
    expect(host.querySelector(".add-menu")).not.toBeNull();
    expect(host.querySelector(".add-menu h3")).toBeNull();
  });
});

/**
 * Settings and the worktree header, from what a person presses to what leaves the window (test gaps #3189, #3196,
 * #3204, #3212, #3407): the whole window on a Work chat in a project folder, against the same stand-ins. The stand-in
 * for the main process keeps the preferences as the app's are kept, found two editors, and records what it is asked to
 * open and which editor it started; asked for the chat's repository (`git`), it answers with one file changed.
 */
describe("Settings and the worktree header", () => {
  const FOLDER = "/scratch/project";
  const CHAT = {
    id: "thread-1", preview: "", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
    status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
  };
  const EDITORS = [{ id: "code", name: "VS Code", command: "/usr/bin/code" }, { id: "zed", name: "Zed", command: "/usr/bin/zedit" }];
  type Sent = { type: string; message?: unknown; values?: Record<string, unknown>; dir?: string; editor?: string | null; root?: string; scope?: string };
  /** The chat's change, as the main process reads it with git. */
  const DIFF = "diff --git a/retry.ts b/retry.ts\n--- a/retry.ts\n+++ b/retry.ts\n@@ -1,3 +1,4 @@\n export const retry = () => {\n+  wait(100);\n   return attempt();\n };\n";
  const SHA = "1a2b3c4";
  /** What the model answers a draft with. */
  const WRITTEN = "feat: retry with backoff\n\nWhy: the retries gave up at once.";

  function fakeDesktop(prefs: Record<string, unknown> = {}, git = false) {
    const requests: Request[] = [];
    const opened: Sent[] = [];
    const started: string[] = [];
    const stored: Record<string, unknown> = { welcomed: true, ...prefs };
    const answers: Record<string, unknown> = {
      "thread/start": { thread: CHAT },
      "thread/resume": { thread: CHAT },
      "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
      "thread/list": { data: [], nextCursor: null },
      "permissionProfile/list": { data: [] },
      "model/list": { data: [] },
      "config/read": { config: {} },
      "configRequirements/read": { requirements: null },
      "collaborationMode/list": { data: [] },
      "fs/readDirectory": { entries: [] },
      "pr/list": [],
    };
    const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
    window.location.hash = "#work";
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: async (message: Sent) => {
        if (message.type === "account/state") return ACCOUNT_FREE_NODE;
        if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (message.type === "work/target") return { cwd: FOLDER, thread: CHAT.id };
        if (message.type === "prefs/read") return { ...stored };
        if (message.type === "prefs/write") return Object.assign(stored, message.values);
        if (message.type === "editors/list") return EDITORS;
        if (message.type === "env/list") return { found: [], problems: [] };
        if (git && message.type === "git/repos") return [FOLDER];
        if (git && message.type === "git/enclosing") return { root: FOLDER, inside: "" };
        if (git && message.type === "git/status") {
          return { root: message.root, branch: "feature/retry", head: SHA, upstream: null, ahead: 1, behind: 0, files: [{ path: "retry.ts", staged: ".", unstaged: "M", from: null }] };
        }
        if (git && message.type === "git/log") return [{ sha: SHA, subject: "Retry with backoff", author: "Fixture", time: 1 }];
        if (git && message.type === "git/diff") return { scope: message.scope, diff: message.scope === "staged" ? "" : DIFF, against: message.scope === "branch" ? "main" : "HEAD" };
        if (message.type === "open/editor") {
          // As the main process does (main.ts, "open/editor"): the editor named by its id, else the first one found.
          started.push((EDITORS.find((entry) => entry.id === message.editor) ?? EDITORS[0]).command);
        }
        if (["open/editor", "open/terminal", "open/folder"].includes(message.type)) opened.push(message);
        if (message.type === "work/send") {
          const request = message.message as Request;
          if (request.id === undefined || !request.method) return undefined;
          requests.push(request);
          // A draft is asked in a throwaway chat; the model's answer comes with the turn's end.
          const draft = request.method === "thread/start" && (request.params as { ephemeral?: boolean }).ephemeral === true;
          queueMicrotask(() => {
            say({ id: request.id, result: draft ? { thread: { id: "draft" } } : answers[request.method] ?? {} });
            if (request.method === "turn/start" && request.params.threadId === "draft") {
              say({ method: "turn/completed", params: { threadId: "draft", turn: { id: "turn-draft", items: [{ type: "agentMessage", text: WRITTEN }], status: "completed", error: null } } });
            }
          });
          return undefined;
        }
        return null;
      },
    } as unknown as typeof window.electronBridge;
    return { requests, of: (method: string) => requests.filter((request) => request.method === method), opened, started, stored };
  }

  /** Opens the window on the chat, and waits until its composer takes a message. */
  async function openWindow(prefs: Record<string, unknown> = {}, git = false) {
    const desktop = fakeDesktop(prefs, git);
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.disabled).toBe(false));
    return desktop;
  }

  /** Types into the composer and presses Send. */
  async function submit(text: string) {
    await act(async () => type(host.querySelector<HTMLTextAreaElement>(".composer textarea")!, text));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
  }

  /** Chooses an option of a select the way a person does, so React sees the change. */
  async function choose(select: HTMLSelectElement, value: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }

  /** Writes in a text area the way typing does, then leaves it, which is what saves it. */
  async function leave(field: HTMLTextAreaElement, text: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.focus();
      field.blur();
    });
  }

  /** Presses, inside the first element that matches `scope`, the button whose text is `name`, once it is there. */
  async function press(scope: string, name: string) {
    const button = await vi.waitFor(() => {
      const found = [...(host.querySelector(scope)?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((entry) => entry.textContent === name);
      expect(found).toBeDefined();
      return found!;
    });
    expect(button.disabled).toBe(false);
    await act(async () => button.click());
  }

  /** Settings, opened from the avatar menu; `page` is the name of the page in its navigation. */
  async function openSettings(page: "General" | "Git") {
    await act(async () => host.querySelector<HTMLButtonElement>(".avatar-button")!.click());
    // The menu's first entry is Settings.
    await act(async () => host.querySelector<HTMLButtonElement>('.avatar-anchor [role="menuitem"]')!.click());
    await vi.waitFor(() => expect(host.querySelector("main.settings-page")).not.toBeNull());
    const entry = [...host.querySelectorAll<HTMLButtonElement>(".settings-nav button")].find((button) => button.textContent === page)!;
    await act(async () => entry.click());
    expect(host.querySelector("main.settings-page h3")?.textContent).toBe(page);
  }

  /** Back to the app from Settings. */
  async function backToApp() {
    await act(async () => host.querySelector<HTMLButtonElement>(".settings-home")!.click());
    await vi.waitFor(() => expect(host.querySelector(".settings-view")).toBeNull());
  }

  const openToggle = () => host.querySelector<HTMLButtonElement>('.worktree-header button[aria-label="Open"]')!;
  const openMenu = () => host.querySelector('[role="menu"][aria-label="Open"]');
  const openEntries = () => [...host.querySelectorAll<HTMLButtonElement>('[role="menu"][aria-label="Open"] [role="menuitem"]')];

  it("Open in the worktree header opens the chat's folder where each entry says, and the menu goes with the choice", async () => {
    const desktop = await openWindow();
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    expect(desktop.opened).toEqual([]);
    expect(openMenu()).toBeNull();
    await act(async () => openToggle().click());
    const names = ["In the editor", "In a terminal", "In the file manager"];
    expect(openEntries().map((entry) => entry.textContent)).toEqual(names);
    for (const [index] of names.entries()) {
      await act(async () => openEntries()[index].click());
      expect(openMenu()).toBeNull();
      if (index < names.length - 1) await act(async () => openToggle().click());
    }
    expect(desktop.opened).toEqual([
      { type: "open/editor", dir: FOLDER, editor: null },
      { type: "open/terminal", dir: FOLDER },
      { type: "open/folder", dir: FOLDER },
    ]);
    // The system's choice: the main process opens the first editor it found.
    expect(desktop.started).toEqual(["/usr/bin/code"]);
  });

  it("the editor chosen under Files open in is the one the chat's folder opens in", async () => {
    const desktop = await openWindow();
    await openSettings("General");
    const fileOpen = () => host.querySelector<HTMLSelectElement>('select[aria-label="Default file open destination"]')!;
    await vi.waitFor(() => expect([...fileOpen().options].map((option) => option.value)).toEqual(["", "code", "zed"]));
    expect(fileOpen().value).toBe("");
    await choose(fileOpen(), "zed");
    expect(fileOpen().value).toBe("zed");
    expect(desktop.stored.editor).toBe("zed");
    // Choosing starts nothing; opening does.
    expect(desktop.opened).toEqual([]);
    expect(desktop.started).toEqual([]);
    await backToApp();
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    await act(async () => openToggle().click());
    await act(async () => openEntries()[0].click());
    expect(desktop.opened).toEqual([{ type: "open/editor", dir: FOLDER, editor: "zed" }]);
    expect(desktop.started).toEqual(["/usr/bin/zedit"]);
  });

  it("a review is delivered where Settings › Git says it is, with review/start", async () => {
    const desktop = await openWindow();
    // The chat is in front (its worktree header is), so /review has a chat to review.
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    // Ragon's own choice to begin with: in the chat.
    await submit("/review");
    await vi.waitFor(() => expect(desktop.of("review/start")).toHaveLength(1));
    expect(desktop.of("review/start")[0].params).toEqual({ threadId: "thread-1", target: { type: "uncommittedChanges" }, delivery: "inline" });
    await openSettings("Git");
    const delivery = () => host.querySelector<HTMLSelectElement>('select[aria-label="Review delivery"]')!;
    expect([...delivery().options].map((option) => option.textContent)).toEqual(["Inline, in the chat", "Detached, in a review chat of their own"]);
    expect(delivery().value).toBe("inline");
    await choose(delivery(), "detached");
    expect(delivery().value).toBe("detached");
    expect(desktop.stored.reviewDelivery).toBe("detached");
    await backToApp();
    await submit("/review");
    await vi.waitFor(() => expect(desktop.of("review/start")).toHaveLength(2));
    expect(desktop.of("review/start")[1].params).toEqual({ threadId: "thread-1", target: { type: "uncommittedChanges" }, delivery: "detached" });
  });

  it("a commit message and a pull request description are each written from the instruction saved under Settings › Git (test gap #3204)", async () => {
    const desktop = await openWindow({ pullRequests: true }, true);
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    await openSettings("Git");
    const instructions = (name: string) => host.querySelector<HTMLTextAreaElement>(`textarea[aria-label="${name}"]`)!;
    await leave(instructions("Commit instructions"), "Start every message with a Why: line.");
    await leave(instructions("Pull request instructions"), "Name the ticket and say how it was tested.");
    expect([desktop.stored.commitPrompt, desktop.stored.pullRequestPrompt]).toEqual(["Start every message with a Why: line.", "Name the ticket and say how it was tested."]);
    await backToApp();
    // The review pane writes the commit message.
    await act(async () => host.querySelector<HTMLButtonElement>('header.bar button[aria-label="Review"]')!.click());
    await press(".commit-box", "Write a message");
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Commit message"]')?.value).toBe(WRITTEN));
    // The pull-request tab writes the description; its title starts as the branch's last commit's subject.
    await act(async () => host.querySelector<HTMLButtonElement>('header.bar button[aria-label="Pull requests"]')!.click());
    await press(".prs-tab", "Create pull request");
    const form = () => host.querySelector('section[aria-label="Create a pull request"]')!;
    await vi.waitFor(() => expect(form().querySelector<HTMLInputElement>('input[aria-label="Title"]')?.value).toBe("Retry with backoff"));
    await press("section.pr-create", "Write the description");
    await vi.waitFor(() => expect(form().querySelector<HTMLTextAreaElement>('textarea[aria-label="Description"]')?.value).toBe(WRITTEN));
    // Each was asked from its own saved instruction.
    const prompts = desktop.requests
      .filter((request) => request.method === "turn/start" && request.params.threadId === "draft")
      .map((request) => (request.params.input as { text: string }[])[0].text);
    expect(prompts).toEqual([
      `Start every message with a Why: line.\n\n${DIFF}`,
      `Name the ticket and say how it was tested.\n\nThe pull request's title: Retry with backoff\n\n${DIFF}`,
    ]);
  });

  it("the pull-request tab is offered only while Settings › Git shows it", async () => {
    const desktop = await openWindow({ pullRequests: true });
    const tab = () => host.querySelector('header.bar button[aria-label="Pull requests"]');
    await vi.waitFor(() => expect(tab()).not.toBeNull());
    await openSettings("Git");
    const shown = () => host.querySelector<HTMLInputElement>('input[aria-label="A pull-request tab"]')!;
    expect(shown().checked).toBe(true);
    await act(async () => shown().click());
    expect(shown().checked).toBe(false);
    expect(desktop.stored.pullRequests).toBe(false);
    await backToApp();
    await vi.waitFor(() => expect(tab()).toBeNull());
    // Shown again, it is offered again.
    await openSettings("Git");
    await act(async () => shown().click());
    expect(desktop.stored.pullRequests).toBe(true);
    await backToApp();
    await vi.waitFor(() => expect(tab()).not.toBeNull());
  });
});

// Settings' switches, through the whole window (trackers #3249, #3173 and #3416): from a switch in
// Settings to what the window then asks of the agent's server, opens beside the chat, or asks `gh` for.

/** A message the window sent its main process; a `work/send` carries an app-server request in `message`. */
type Message = { type: string; values?: Record<string, unknown>; message?: Request };

const FOLDER = "/scratch/project";
const COMMIT = { sha: "1a2b3c4", subject: "Add the widget", author: "Ada Lovelace", time: 1 };
/** What the app-server answers, where the stand-in below does not name the thread or the turn itself. */
const SERVER: Record<string, unknown> = {
  "thread/list": { data: [], nextCursor: null },
  "permissionProfile/list": { data: [] },
  "model/list": { data: [] },
  "config/read": { config: {} },
  "configRequirements/read": { requirements: null },
  "collaborationMode/list": { data: [] },
  "fs/readDirectory": { entries: [] },
  "fs/readFile": { dataBase64: btoa("# Notes\n") },
};

/**
 * The main process, and behind `work/send` the app-server: it keeps the preferences the way prefs.json
 * does, opens the window on `folder` for Work, and starts a thread and a turn for each request that asks
 * for one. It returns what left the window.
 */
function mainProcess(folder: string) {
  const requests: Request[] = [];
  const messages: Message[] = [];
  let prefs: Record<string, unknown> = { welcomed: true };
  let threads = 0;
  let turns = 0;
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      if (message.type !== "work/send") messages.push(message);
      switch (message.type) {
        case "account/state": return ACCOUNT_FREE_NODE;
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: folder, thread: null };
        case "prefs/read": return { ...prefs };
        case "prefs/write": prefs = { ...prefs, ...message.values }; return { ...prefs };
        case "git/repos": return [folder];
        case "git/enclosing": return { root: folder, inside: "" };
        case "git/branches": return { current: "main", branches: ["main"] };
        case "git/status": return { root: folder, branch: "main", head: COMMIT.sha, upstream: null, ahead: 0, behind: 0, files: [] };
        case "git/log": return [COMMIT];
        case "pr/list": return [];
        case "pr/create": return "https://github.com/ada/example/pull/7";
        case "editors/list": return [];
        case "env/list": return { found: [], problems: [] };
        case "work/send": {
          const request = message.message;
          if (request?.id === undefined || !request.method) return undefined;
          requests.push(request);
          const started = request.method === "thread/start" ? { thread: { ...THREAD, id: `thread-${++threads}`, cwd: String(request.params.cwd ?? THREAD.cwd) } } : {};
          const turn = request.method === "turn/start" ? { turn: { id: `turn-${++turns}`, items: [], status: "inProgress", error: null } } : {};
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, result: Object.keys(started).length ? started : Object.keys(turn).length ? turn : SERVER[request.method] ?? {} } },
          })));
          return undefined;
        }
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
  return {
    requests,
    /** The app-server's requests of one method, oldest first. */
    of: (method: string) => requests.filter((request) => request.method === method),
    /** The messages of one type the window sent its main process, oldest first. */
    to: (type: string) => messages.filter((message) => message.type === type),
  };
}

describe("Settings, through the whole window", () => {
  // The tab strip asks its front tab to scroll into view when it mounts, which happy-dom's elements cannot.
  const scrolling = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  const confirm = window.confirm;
  beforeEach(() => { Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() }); });
  afterEach(() => {
    if (scrolling) Object.defineProperty(Element.prototype, "scrollIntoView", scrolling);
    else delete (Element.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    window.confirm = confirm;
  });

  const q = <T extends Element>(selector: string): T => {
    const found = host.querySelector<T>(selector);
    expect(found, selector).not.toBeNull();
    return found!;
  };
  /** A press on the window: `key`, with Ctrl held. */
  const press = (key: string) => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, cancelable: true })); });
  const click = (element: Element) => act(async () => { (element as HTMLElement).click(); });
  /** What the agent's server tells the window. */
  const say = (...payloads: unknown[]) => act(async () => {
    for (const payload of payloads) window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  });
  const settings = () => q<HTMLElement>("section.settings-view");
  /** Opens Settings (Ctrl+,), goes to its page `page`, flips the switch `label`, and comes back to the chat. */
  const flip = async (page: "General" | "Git", label: string) => {
    await press(",");
    await click([...settings().querySelectorAll<HTMLButtonElement>("nav.settings-nav button")].find((button) => button.textContent === page)!);
    await click(settings().querySelector<HTMLInputElement>(`input.switch[aria-label="${label}"]`)!);
    await click(settings().querySelector<HTMLButtonElement>("button.settings-home")!);
  };
  /** Types `text` into the composer of the chat in front and sends it. */
  const send = async (text: string) => {
    await act(async () => type(q<HTMLTextAreaElement>(".composer textarea"), text));
    await click(q('.composer button[aria-label="Send"]'));
  };
  /** The Work window, opened on its folder. It returns what left it. */
  const opened = async () => {
    const app = mainProcess(FOLDER);
    window.history.replaceState(null, "", "#work");
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(".work-empty p")?.textContent).toBe(FOLDER));
    return app;
  };
  /** The values written for one preference, oldest first. */
  const kept = (app: ReturnType<typeof mainProcess>, key: string) =>
    app.to("prefs/write").flatMap((message) => (message.values && key in message.values ? [message.values[key]] : []));

  it("offers a new Work chat the terminal tabs only while Settings lets the agent read them (tracker #3249)", async () => {
    const app = await opened();
    const offered = () => app.of("thread/start").map((request) => request.params.windowTools);

    // The switch off: the next chat starts with the scheduling tool alone.
    await flip("General", "Let the agent read terminal tabs");
    await send("the first task");
    await vi.waitFor(() => expect(offered()).toEqual([["automation_update"]]));
    expect(app.of("thread/start")[0].params.cwd).toBe(FOLDER);

    // The switch on again: the chat after it (Ctrl+N, a new one in the same folder) is offered both.
    await say({ method: "turn/completed", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "completed", error: null } } });
    await press("n");
    await flip("General", "Let the agent read terminal tabs");
    await send("the second task");
    await vi.waitFor(() => expect(offered()).toEqual([
      ["automation_update"],
      ["ragon_terminal_output", "ragon_preview_console", "automation_update"],
    ]));
    expect(app.of("thread/start")[1].params.cwd).toBe(FOLDER);
    // What was kept for the next start of the app, each time.
    expect(kept(app, "agentReadsWindow")).toEqual([false, true]);
  });

  it("opens a document the agent made beside the chat only while Settings says to (tracker #3173)", async () => {
    const app = await opened();
    const fileTabs = () => [...host.querySelectorAll('[role="tab"][data-path]')].map((tab) => tab.getAttribute("data-path"));
    /** The agent of `thread` ends `turn` having made the document `path`. */
    const made = (thread: string, turn: string, path: string) => say(
      { method: "item/completed", params: { threadId: thread, turnId: turn, item: { type: "fileChange", id: `${turn}-files`, status: "completed", changes: [{ path, kind: { type: "add" }, diff: "+notes\n" }] } } },
      { method: "turn/completed", params: { threadId: thread, turn: { id: turn, items: [], status: "completed", error: null } } },
    );

    // The switch off: the turn's new document stays where it was made.
    await flip("General", "Open documents beside the chat");
    await send("write the notes");
    await vi.waitFor(() => expect(app.of("turn/start")).toHaveLength(1));
    await made("thread-1", "turn-1", `${FOLDER}/NOTES.md`);
    expect(fileTabs()).toEqual([]);
    expect(host.querySelector("aside.tab-area")).toBeNull();

    // The switch on: the next turn's new document opens in a tab of its own, in front.
    await flip("General", "Open documents beside the chat");
    await send("and a summary");
    await vi.waitFor(() => expect(app.of("turn/start")).toHaveLength(2));
    await made("thread-1", "turn-2", `${FOLDER}/SUMMARY.md`);
    await vi.waitFor(() => expect(fileTabs()).toEqual([`${FOLDER}/SUMMARY.md`]));
    expect(q(`[role="tab"][data-path="${FOLDER}/SUMMARY.md"]`).getAttribute("aria-selected")).toBe("true");
    expect(q("aside.tab-area").getAttribute("aria-label")).toBe("SUMMARY.md");
    expect(kept(app, "openArtifacts")).toEqual([false, true]);
  });

  it("has Create pull request ask gh for a draft only while Settings › Git says so (tracker #3416)", async () => {
    const app = await opened();
    const ask = vi.fn((_question?: string) => true);
    window.confirm = ask;
    /** Opens the pull-request tab and creates a pull request from the branch's last commit; the form as it opened. */
    const create = async () => {
      await click(q('button[aria-label="Pull requests"]'));
      await click([...q(".prs-tab .review-scopes").querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Create pull request")!);
      const title = q<HTMLInputElement>(".pr-create input[aria-label='Title']");
      await vi.waitFor(() => expect(title.value).toBe(COMMIT.subject));
      const draft = q<HTMLInputElement>(".pr-create input[type=checkbox]").checked;
      await click(q(".pr-create button.primary"));
      return { draft };
    };

    // The draft switch off, as it is to begin with: an ordinary pull request, asked for as one.
    await flip("Git", "A pull-request tab");
    expect(await create()).toEqual({ draft: false });
    expect(app.to("pr/create")).toEqual([{ type: "pr/create", root: FOLDER, draft: { title: COMMIT.subject, body: "", base: null, draft: false }, thread: null }]);
    expect(ask.mock.calls.map(([question]) => question)).toEqual([`Create a pull request on GitHub as you: "${COMMIT.subject}" from this branch?`]);

    // The switch on: the form opens as a draft, and gh is asked for a draft.
    await flip("Git", "Create draft pull requests");
    expect(await create()).toEqual({ draft: true });
    expect(app.to("pr/create")[1]).toEqual({ type: "pr/create", root: FOLDER, draft: { title: COMMIT.subject, body: "", base: null, draft: true }, thread: null });
    expect(ask.mock.calls[1]).toEqual([`Create a pull request on GitHub as you: "${COMMIT.subject}" from this branch, as a draft?`]);
  });
});

// Slash commands (tracker #3288 #3300 #3325 #3338 #3356): each typed into the composer as a user types it,
// Enter on its row of the `/` menu, and what the window then shows or asks for.
const SLASH_FOLDER = "/scratch/project";
/** A chat of Work, in a project folder. */
const CHAT = { ...THREAD, cwd: SLASH_FOLDER };
/** A subagent `CHAT` started, as the server lists it. */
const SUBAGENT = { ...CHAT, id: "thread-2", parentThreadId: CHAT.id, agentNickname: "Scout", agentRole: "explorer", createdAt: 2 };
/** The worktree the main process makes for `CHAT`. */
const WORKTREE = { root: "/scratch/worktrees/thread-1", cwd: "/scratch/worktrees/thread-1", sourceRoot: SLASH_FOLDER, sourceCwd: SLASH_FOLDER, headSha: "0f1e2d3c4b5a6978", branch: "main" };

/** A message the window sends its main process (`bridge.ts`), by `type`. */
type MainMessage = { type: string; [field: string]: unknown };

/**
 * A Work window with `CHAT` open in it. `answers` are the app-server's answers, by method; `main`
 * answers what the window asks its main process, and returns undefined for a message that is not
 * its own. `requests` holds every request the server got, `asked` every other message. With `thread`
 * null, no chat is open.
 */
async function openWorkChat(answers: Record<string, unknown> = {}, main?: (message: MainMessage) => unknown, thread: string | null = CHAT.id, Window = App) {
  const requests = fakeBridge();
  window.location.hash = "#work";
  const forward = window.electronBridge!.sendMessageFromView;
  const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  const served: Record<string, unknown> = { "thread/list": { data: [CHAT], nextCursor: null }, "thread/resume": { thread: CHAT }, ...answers };
  const asked: MainMessage[] = [];
  window.electronBridge!.sendMessageFromView = async (sent) => {
    const message = sent as MainMessage & { message?: Request };
    if (message.type === "work/target") return { cwd: null, thread };
    if (message.type === "work/send") {
      const request = message.message;
      if (request && request.method in served) {
        requests.push(request);
        queueMicrotask(() => say({ id: request.id, result: served[request.method] }));
        return undefined;
      }
    } else {
      asked.push(message);
      const answer = main?.(message);
      if (answer !== undefined) return answer;
    }
    return forward(sent);
  };
  await act(async () => root.render(<Window />));
  await vi.waitFor(() => {
    expect(host.querySelector(".composer textarea")).not.toBeNull();
    if (thread) expect(host.querySelector(".worktree-header")).not.toBeNull();
  });
  return { requests, asked };
}

/** Sets a textarea the way typing does, the caret at the end (where the `/` menu reads from), so React sees the change. */
function typeAtEnd(textarea: HTMLTextAreaElement, text: string): void {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
  textarea.setSelectionRange(text.length, text.length);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

/** The composer's box for typing, as it is on screen now (the window may have drawn it again since). */
function box(): HTMLTextAreaElement {
  return host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
}

/** Types `/name` as a user does, then presses Enter on the row the `/` menu offers for it. */
async function runSlash(name: string): Promise<void> {
  await act(async () => { typeAtEnd(box(), `/${name}`); });
  await vi.waitFor(() => expect(host.querySelector('.completions[aria-label="Commands"] .completion-label')?.textContent).toBe(`/${name}`));
  await act(async () => { box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
}

/** What a slash command printed (the panel above the turns), once it is on screen. */
function infoPanel(title: string): Promise<HTMLElement> {
  return vi.waitFor(() => {
    const found = host.querySelector<HTMLElement>(`.info-panel[aria-label="${title}"]`);
    expect(found).not.toBeNull();
    return found!;
  });
}

/** The header's chip that says where the chat works, once the header knows its folder. */
async function locationChip(): Promise<HTMLElement> {
  await vi.waitFor(() => expect(host.querySelector(".chip.location")).not.toBeNull());
  return host.querySelector<HTMLElement>(".chip.location")!;
}

/** The main process's worktrees and git: every folder is a repository of its own, on `main`. */
const slashMainProcess = (message: MainMessage): unknown => {
  if (message.type === "git/repos") return [message.cwd];
  if (message.type === "git/enclosing") return { root: message.cwd, inside: "" };
  if (message.type === "git/status") return { root: message.root, branch: "main", head: null, upstream: null, ahead: 0, behind: 0, files: [] };
  if (message.type === "worktree/create") return WORKTREE;
  if (message.type === "worktree/handoff") return { link: { checkout: WORKTREE.root, cwd: WORKTREE.cwd, source: SLASH_FOLDER, sourceCwd: message.local, location: message.direction === "toLocal" ? "local" : "worktree", snapshot: null, handedOff: true } };
  if (message.type === "prefs/write") return message.values;
  return undefined;
};

describe("Hand off checkout guard (#6264)", () => {
  let DesktopApp: typeof App;
  beforeAll(async () => {
    // App reads its host at import time. Start an Electron window for its checkout banner.
    window.ragonWindowType = "electron";
    try {
      vi.resetModules();
      ({ App: DesktopApp } = await import("./App"));
    } finally {
      delete window.ragonWindowType;
    }
  });
  afterEach(() => { window.location.hash = ""; });

  const message = "Stop the other chat in this checkout before handing off.";
  const other = { ...CHAT, id: "thread-other", name: "Other chat" };
  const link = { checkout: WORKTREE.root, cwd: WORKTREE.cwd, source: SLASH_FOLDER, sourceCwd: SLASH_FOLDER, location: "worktree", snapshot: null };
  const transfers = (asked: MainMessage[]) => asked.filter(({ type }) => type === "worktree/create" || type === "worktree/handoff");
  const button = (where: string, label: string) => Array.from(host.querySelectorAll<HTMLButtonElement>(where))
    .find((entry) => entry.textContent === label)!;
  const start = (id: string) => act(async () => {
    window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: {
      method: "turn/started", params: { threadId: id, turn: { id: "turn-other", items: [], status: "inProgress", error: null } },
    } } }));
  });

  async function arrange(
    location: "local" | "worktree",
    second = other,
    main = slashMainProcess,
    chat = CHAT,
    selectedLink: typeof link | null = location === "worktree" ? link : null,
    otherLink: typeof link | null = null,
  ) {
    const { asked } = await openWorkChat(
      { "thread/list": { data: [chat, second], nextCursor: null }, "thread/resume": { thread: chat } },
      (request) => {
        if (request.type === "prefs/read") {
          return { welcomed: true, worktreeThreads: {
            ...(selectedLink ? { [chat.id]: selectedLink } : {}),
            ...(otherLink ? { [second.id]: otherLink } : {}),
          } };
        }
        if (request.type === "env/list") return { found: [], problems: [] };
        if (request.type.startsWith("cloud/")) return { enabled: false, environments: [], tasks: [] };
        return main(request);
      },
      chat.id,
      DesktopApp,
    );
    await vi.waitFor(() => expect(host.querySelector(".chip.location")?.textContent?.trim()).toBe(`${location} · main`));
    return asked;
  }

  const folderA = `${SLASH_FOLDER}/a`;
  const folderB = `${SLASH_FOLDER}/b`;
  const separateWorktree = "/scratch/worktrees/other";
  const nestedWorktree = `${SLASH_FOLDER}/worktrees/other`;
  const checkoutRoots = (request: MainMessage) => {
    if (request.type === "git/enclosing") {
      const cwd = String(request.cwd);
      const root = [nestedWorktree, separateWorktree, WORKTREE.root, SLASH_FOLDER]
        .find((entry) => cwd === entry || cwd.startsWith(`${entry}/`)) ?? cwd;
      return { root, inside: cwd.slice(root.length + 1) };
    }
    return slashMainProcess(request);
  };

  it.each([
    { kind: "sibling source subfolders", location: "local", cwd: folderA, otherCwd: folderB, selectedLink: null },
    { kind: "source subfolder and root", location: "local", cwd: folderA, otherCwd: SLASH_FOLDER, selectedLink: null },
    { kind: "source root and subfolder", location: "local", cwd: SLASH_FOLDER, otherCwd: folderB, selectedLink: null },
    { kind: "clean local destination root", location: "worktree", cwd: folderA, otherCwd: SLASH_FOLDER, selectedLink: { ...link, sourceCwd: folderA } },
    { kind: "clean local destination subfolder", location: "worktree", cwd: folderA, otherCwd: folderB, selectedLink: { ...link, sourceCwd: folderA } },
    { kind: "existing worktree destination", location: "local", cwd: folderA, otherCwd: `${WORKTREE.root}/b`, selectedLink: { ...link, sourceCwd: folderA, location: "local" } },
  ] as const)("refuses hand off with $kind", async ({ location, cwd, otherCwd, selectedLink }) => {
    const asked = await arrange(location, { ...other, cwd: otherCwd }, checkoutRoots, { ...CHAT, cwd }, selectedLink);
    await start(other.id);
    await runSlash(location === "local" ? "worktree" : "local");
    expect(transfers(asked)).toEqual([]);
    expect(host.querySelector(".toasts")?.textContent).toContain(message);
  });

  it.each([
    { kind: "a different worktree of the same repository", cwd: separateWorktree, linked: true },
    { kind: "a different worktree inside the repository folder", cwd: nestedWorktree, linked: false },
    { kind: "a repository with a shared path prefix", cwd: `${SLASH_FOLDER}-2`, linked: false },
  ])("allows the transfer with $kind", async ({ cwd, linked }) => {
    const otherLink = linked ? { ...link, checkout: cwd, cwd: `${cwd}/b` } : null;
    const asked = await arrange("local", { ...other, cwd: linked ? SLASH_FOLDER : `${cwd}/b` }, checkoutRoots, CHAT, null, otherLink);
    await start(other.id);
    await runSlash("worktree");
    expect(transfers(asked).map(({ type }) => type)).toEqual(["worktree/handoff"]);
    expect(host.querySelector(".chip.location")?.textContent?.trim()).toBe("worktree · main");
  });

  it("disables the banner button and leaves Open it available", async () => {
    const asked = await arrange("local");
    await start(other.id);
    const handoff = button(".checkout-clash button", "Hand off to a worktree");
    expect(host.querySelector(".checkout-clash")?.textContent).toContain(other.name);
    await act(async () => { handoff.click(); });
    expect(transfers(asked)).toEqual([]);
    expect(handoff.disabled).toBe(true);
    expect(handoff.title).toBe(message);
    expect(button(".checkout-clash button", "Open it").disabled).toBe(false);
  });

  it.each([
    ["local", "header"], ["worktree", "header"], ["local", "slash"], ["worktree", "slash"],
  ] as const)("refuses from %s via %s while another chat is working there", async (location, entry) => {
    const asked = await arrange(location, { ...other, cwd: location === "local" ? SLASH_FOLDER : WORKTREE.cwd });
    await start(other.id);
    if (entry === "header") {
      await act(async () => { button(".worktree-header button", "Hand off").click(); });
      await act(async () => {
        button('.worktree-header [role="menuitem"]', location === "local" ? "To a new worktree" : "To the local checkout").click();
      });
    } else {
      await runSlash(location === "local" ? "worktree" : "local");
    }
    expect(transfers(asked)).toEqual([]);
    expect(host.querySelector(".toasts")?.textContent).toContain(message);
  });

  it("checks again when another chat starts while the worktree is being created", async () => {
    let finish!: (created: typeof WORKTREE) => void;
    const creating = new Promise<typeof WORKTREE>((resolve) => { finish = resolve; });
    const asked = await arrange("local", other, (request) =>
      request.type === "worktree/reservation" && request.operation === "move" ? creating : slashMainProcess(request));
    await runSlash("worktree");
    expect(transfers(asked).map(({ type }) => type)).toEqual([]);
    await start(other.id);
    await act(async () => { finish(WORKTREE); });
    expect(transfers(asked).map(({ type }) => type)).toEqual([]);
    expect(host.querySelector(".toasts")?.textContent).toContain(message);
  });

  it.each([
    { kind: "its subagent", second: { ...SUBAGENT, name: "Scout" }, working: true },
    { kind: "an idle chat", second: other, working: false },
    { kind: "a chat in another folder", second: { ...other, cwd: "/scratch/other-project" }, working: true },
  ])("allows the transfer with $kind", async ({ second, working }) => {
    const asked = await arrange("local", second);
    if (working) await start(second.id);
    await runSlash("worktree");
    expect(transfers(asked).map(({ type }) => type)).toEqual(["worktree/handoff"]);
    expect(host.querySelector(".chip.location")?.textContent?.trim()).toBe("worktree · main");
  });
});

describe("slash commands typed into the composer", () => {
  // Each test opens Work (`#work`): the hash is put back, as the bridge is above.
  afterEach(() => { window.location.hash = ""; });

  it("/permissions shows what the agent may do without asking, and a choice there is the one in use (#3288)", async () => {
    await openWorkChat();
    await runSlash("permissions");
    const panel = await infoPanel("Permissions");
    expect(Array.from(panel.querySelectorAll(".info-list button"), (button) => button.textContent)).toEqual(["Ask for approval (in use)", "Full access", "Read only"]);
    await act(async () => { panel.querySelectorAll<HTMLButtonElement>(".info-list button")[1].click(); });
    await vi.waitFor(() => expect(host.querySelector(".info-panel")).toBeNull());
    expect(host.querySelector(".permission-chip")?.getAttribute("aria-label")).toBe("Change permissions: Full access");
  });

  it("/mention puts @ into the composer, which finds a file of this folder and inserts it (#3300)", async () => {
    const { requests } = await openWorkChat({
      fuzzyFileSearch: { files: [{ root: SLASH_FOLDER, path: "src/app.ts", file_name: "app.ts", match_type: "file", score: 1, indices: null }] },
    });
    await runSlash("mention");
    await vi.waitFor(() => expect(box().value).toBe("@"));
    // What the @ is for: the next letters search this chat's folder, and Enter inserts the file.
    await act(async () => { typeAtEnd(box(), "@app"); });
    await vi.waitFor(() => expect(requests.find((request) => request.method === "fuzzyFileSearch")?.params).toEqual({ query: "app", roots: [SLASH_FOLDER], cancellationToken: "composer" }));
    await vi.waitFor(() => expect(host.querySelector('.completions[aria-label="Files"] .completion-label')?.textContent).toBe("app.ts"));
    await act(async () => { box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
    expect(box().value).toBe("@src/app.ts ");
  });

  it("/diff shows how this folder differs from its remote branch (#3325)", async () => {
    const { requests } = await openWorkChat({ gitDiffToRemote: { sha: "0123456789abcdef", diff: "--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1 +1 @@\n-old line\n+new line" } });
    await runSlash("diff");
    const panel = await infoPanel("Against 0123456789");
    expect(requests.find((request) => request.method === "gitDiffToRemote")?.params).toEqual({ cwd: SLASH_FOLDER });
    expect(panel.querySelector("pre.diff .del")?.textContent).toBe("-old line\n");
    expect(panel.querySelector("pre.diff .add")?.textContent).toBe("+new line\n");
  });

  it("/diff says so when the folder is no different from its remote branch (#3325)", async () => {
    const { requests } = await openWorkChat({ gitDiffToRemote: { diff: "" } });
    await runSlash("diff");
    const panel = await infoPanel("Against the remote");
    expect(panel.textContent).toContain("No differences.");
    expect(requests.find((request) => request.method === "gitDiffToRemote")?.params).toEqual({ cwd: SLASH_FOLDER });
  });

  it("/agents shows this chat's subagents again, to open them (#3338)", async () => {
    const { requests } = await openWorkChat({ "thread/list": { data: [CHAT, SUBAGENT], nextCursor: null }, "thread/read": { thread: SUBAGENT } });
    const findPanel = () => host.querySelector<HTMLElement>('.subagents[aria-label="Subagents"]');
    /** The panel, once it is on screen. */
    const shown = async () => {
      await vi.waitFor(() => expect(findPanel()).not.toBeNull());
      return findPanel()!;
    };
    let panel = await shown();
    expect(panel.textContent).toContain("Scout");
    await act(async () => { panel.querySelector<HTMLButtonElement>('[aria-label="Hide the subagents"]')!.click(); });
    await vi.waitFor(() => expect(findPanel()).toBeNull());

    await runSlash("agents");
    panel = await shown();
    expect(panel.textContent).toContain("Scout");
    expect(host.querySelector(".info-panel")).toBeNull();
    const open = Array.from(panel.querySelectorAll<HTMLButtonElement>("button")).find((button) => button.textContent === "Open");
    await act(async () => { open!.click(); });
    await vi.waitFor(() => expect(requests.find((request) => request.method === "thread/read" && request.params.threadId === "thread-2")?.params).toEqual({ threadId: "thread-2", includeTurns: true }));
  });

  it("the subagent card follows the chat's last turn inside the scrolling stream, not the message box (#2217 V074)", async () => {
    await openWorkChat({ "thread/list": { data: [CHAT, SUBAGENT], nextCursor: null } });
    await vi.waitFor(() => expect(host.querySelector('.subagents[aria-label="Subagents"]')).not.toBeNull());
    const card = host.querySelector<HTMLElement>('.subagents[aria-label="Subagents"]')!;
    expect(card.closest(".turns")).not.toBeNull();
  });

  it("/agents stops a working subagent from the panel it reopens (#3338)", async () => {
    const { requests } = await openWorkChat({ "thread/list": { data: [CHAT, SUBAGENT], nextCursor: null } });
    const findPanel = () => host.querySelector<HTMLElement>('.subagents[aria-label="Subagents"]');
    await vi.waitFor(() => expect(findPanel()).not.toBeNull());
    await act(async () => { findPanel()!.querySelector<HTMLButtonElement>('[aria-label="Hide the subagents"]')!.click(); });
    await runSlash("agents");
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: {
        method: "turn/started", params: { threadId: SUBAGENT.id, turn: { id: "turn-scout", items: [], status: "inProgress", error: null } },
      } } }));
    });
    const stop = await vi.waitFor(() => {
      const found = Array.from(findPanel()!.querySelectorAll<HTMLButtonElement>("button")).find((entry) => entry.textContent === "Stop");
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => { stop.click(); });
    await vi.waitFor(() => expect(requests.filter((request) => request.method === "turn/interrupt").map((request) => request.params))
      .toEqual([{ threadId: SUBAGENT.id, turnId: "turn-scout" }]));
  });

  it("opens the waiting chat from the strip and brings that chat's approval card into view (#3476)", async () => {
    const OTHER = { ...CHAT, id: "thread-9", name: "The other chat", preview: "The other chat" };
    const scrolled: string[] = [];
    const scroll = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
      if (this.classList.contains("approval")) scrolled.push(this.textContent ?? "");
    };
    try {
      await openWorkChat({ "thread/list": { data: [CHAT, OTHER], nextCursor: null }, "thread/read": { thread: OTHER }, "thread/resume": { thread: CHAT } });
      const ask = (id: number, threadId: string, command: string) => ({
        id, method: "item/commandExecution/requestApproval",
        params: { threadId, turnId: `turn-${id}`, itemId: `item-${id}`, command, cwd: SLASH_FOLDER },
      });
      await act(async () => {
        for (const payload of [ask(901, CHAT.id, "echo mine"), ask(902, OTHER.id, "echo theirs")]) {
          window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
        }
      });
      const jump = await vi.waitFor(() => {
        const found = host.querySelector<HTMLButtonElement>('.approval-strip-thread[title="Open The other chat and jump to its approval card"]');
        expect(found).not.toBeNull();
        return found!;
      });
      expect(host.querySelector(".approval")?.textContent).toContain("echo mine");
      await act(async () => { jump.click(); });
      await vi.waitFor(() => expect(host.querySelector(".approval")?.textContent).toContain("echo theirs"));
      await vi.waitFor(() => expect(scrolled.at(-1)).toContain("echo theirs"));
    } finally {
      HTMLElement.prototype.scrollIntoView = scroll;
    }
  });

  it("/agents says when the chat has started no subagents (#3338)", async () => {
    await openWorkChat();
    await runSlash("agents");
    expect((await infoPanel("Subagents")).textContent).toContain("This chat has started no subagents.");
  });

  it("/worktree hands this chat off to a worktree of its own (#3356)", async () => {
    const { asked } = await openWorkChat({}, slashMainProcess);
    const worktreeCalls = () => asked.filter((message) => message.type.startsWith("worktree/"));
    expect((await locationChip()).textContent).toBe("local · main");

    await runSlash("worktree");
    await vi.waitFor(() => expect(host.querySelector(".chip.location")?.textContent ?? "").toContain("worktree · main"));
    expect((await locationChip()).getAttribute("title")).toBe(WORKTREE.root);
    expect(worktreeCalls()).toEqual([
      { type: "worktree/handoff", direction: "toWorktree", worktree: null, local: SLASH_FOLDER, root: null, thread: CHAT.id },
    ]);
    expect(host.textContent).toContain(WORKTREE.root);

    // Again, nothing moves: the chat already works in its worktree.
    await runSlash("worktree");
    await vi.waitFor(() => expect(host.querySelector(".toasts")?.textContent ?? "").toContain("This chat already works in its worktree."));
    expect(worktreeCalls()).toHaveLength(1);
  });

  it("/worktree, with no chat open, says so and asks the main process for nothing (#3356)", async () => {
    const { asked } = await openWorkChat({}, slashMainProcess, null);
    await runSlash("worktree");
    await vi.waitFor(() => expect(host.querySelector(".toasts")?.textContent ?? "").toContain("Open a chat to hand it off to a worktree."));
    expect(asked.filter((message) => message.type.startsWith("worktree/"))).toEqual([]);
  });
});

describe("Shortcuts of the whole window", () => {
  it("Copy last code block ignores later command output (bug #6554)", async () => {
    const writeText = fakeClipboard();
    const command = {
      type: "commandExecution", id: "later", source: "userShell", command: "ls", cwd: "/project", processId: null, status: "completed",
      commandActions: [], exitCode: 0, durationMs: 1, aggregatedOutput: "output of a later command",
    };
    const turns = [REPLY, { ...REPLY, id: "turn-2", items: [command] }];
    const thread = { ...THREAD, turns };
    fakeBridge({ answers: { "thread/list": { data: [thread], nextCursor: null }, "thread/read": { thread }, "thread/resume": { thread } } });
    const bridge = window.electronBridge!;
    const answer = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (sent) => {
      const message = sent as { type: string };
      if (message.type === "work/target") return { cwd: null, thread: THREAD.id };
      return answer(sent);
    };
    window.location.hash = "#work";
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(document.querySelectorAll(".thread-pane .turns pre")).toHaveLength(3));

    await press(";", { ctrlKey: true, shiftKey: true });

    await vi.waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(String(writeText.mock.calls[0][0]).replace(/\s+$/, "")).toBe("echo last");
  });

  it("puts the cursor back in the message box for Alt+L (#3067)", async () => {
    fakeBridge();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found?.disabled).toBe(false);
    });
    // The user has gone elsewhere in the window: another of its controls holds the focus.
    const elsewhere = host.querySelector<HTMLButtonElement>(".add-button");
    expect(elsewhere).not.toBeNull();
    await act(async () => elsewhere!.focus());
    expect(document.activeElement).toBe(elsewhere);

    await press("l", { altKey: true });

    // The message box on screen has the focus back.
    await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelector(".composer textarea")));
  });

  it("switches to Ask for Alt+Shift+1 (#3160)", async () => {
    window.location.hash = "#work";
    fakeBridge();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(".work.view-work")).not.toBeNull());
    expect(host.querySelector(".work.view-ask")).toBeNull();

    await press("1", { altKey: true, shiftKey: true });

    await vi.waitFor(() => expect(host.querySelector(".work.view-ask")).not.toBeNull());
    expect(host.querySelector(".work.view-work")).toBeNull();
  });

  it("starts a new chat in no project for Ctrl+Alt+O (#3049)", async () => {
    const HOME = "/home/user";
    // What the window asked its main process: the home folder is its to answer.
    const asked: string[] = [];
    const requests = fakeBridge();
    const bridge = window.electronBridge!;
    const answer = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (sent) => {
      const kind = (sent as { type: string }).type;
      asked.push(kind);
      return kind === "app/home" ? HOME : answer(sent);
    };
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(".work.view-ask")).not.toBeNull());

    await press("o", { ctrlKey: true, altKey: true });

    // Work's page for a chat not started yet, in the home folder: no project's.
    await vi.waitFor(() => expect(host.querySelector(".work.view-work .work-empty p")?.textContent).toBe(HOME));
    expect(asked).toContain("app/home");
    expect(host.querySelector(".work.view-ask")).toBeNull();
    expect(host.querySelector(".thread-pane .turns .turn")).toBeNull();
    // Sent from that page, the first message starts a chat in the home folder, for no project.
    const textarea = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => type(textarea, "where does this chat work?"));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("turn/start"));
    const started = requests.find((request) => request.method === "thread/start")!.params;
    expect(started).toMatchObject({ cwd: HOME });
    expect(started).not.toHaveProperty("projectId");
  });

  it("opens quick chat, an empty question in Ask, for Ctrl+Alt+N (#3055)", async () => {
    window.location.hash = "#work";
    fakeBridge();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(".work.view-work")).not.toBeNull());
    // The list of chats is open over the page, as it is on a narrow window.
    await act(async () => host.querySelector<HTMLButtonElement>(".menu-toggle")!.click());
    await vi.waitFor(() => expect(host.querySelector(".work.drawer-open")).not.toBeNull());

    await press("n", { ctrlKey: true, altKey: true });

    // Ask's page for a question not asked yet, with nothing typed and the list closed.
    await vi.waitFor(() => expect(host.querySelector(".work.view-ask .ask-empty")).not.toBeNull());
    expect(host.querySelector(".work.view-work")).toBeNull();
    expect(host.querySelector(".work.drawer-open")).toBeNull();
    expect(host.querySelector(".thread-pane .turns .turn")).toBeNull();
    expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value).toBe("");
  });

  it("copies the last code block of the reply for Ctrl+Shift+; (#3109)", async () => {
    const writeText = fakeClipboard();
    fakeBridge();
    const bridge = window.electronBridge!;
    const answer = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (sent) => {
      const message = sent as { type: string; message?: Request };
      if (message.type === "work/target") return { cwd: null, thread: THREAD.id };
      const request = message.message;
      if (message.type !== "work/send" || request?.method !== "thread/resume") return answer(sent);
      // The chat as the server knows it: the answer with its two code blocks.
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
        data: { channel: "work://message", payload: { id: request.id, result: { thread: { ...THREAD, turns: [REPLY] } } } },
      })));
      return undefined;
    };
    window.location.hash = "#work";
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(document.querySelectorAll(".thread-pane .turns pre")).toHaveLength(2));
    expect(writeText).not.toHaveBeenCalled();

    await press(";", { ctrlKey: true, shiftKey: true });

    await vi.waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const written = String(writeText.mock.calls[0][0]);
    // The block's last newline, which the shortcut strips, can reach the clipboard as a space here (happy-dom's innerText).
    expect(written.replace(/\s+$/, "")).toBe("echo last");
  });
});
