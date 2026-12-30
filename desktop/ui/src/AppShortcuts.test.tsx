// @vitest-environment happy-dom
// The window's shortcuts and Work's header (test gaps #3073, #3077, #3614, #3620, #3626): <App /> against a fake
// desktop bridge, opened in Work on one chat. Each test presses the key on the page, or clicks the control, the
// user does, and reads what left the window for the main process, or what the window shows for it.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const FOLDER = "/scratch/project";
const THREAD = {
  id: "thread-1", preview: "Audit", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: "Audit", turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
const OTHER = { ...THREAD, id: "thread-2", name: "Build", preview: "Build" };

/** A request the window passes on to the app-server behind the main process. */
interface Request {
  id: number;
  method: string;
  params?: Record<string, unknown>;
}

/** A message the window sends the main process (bridge.ts `send`). */
interface Sent {
  type: string;
  message?: Request;
  values?: Record<string, unknown>;
  keep?: string[];
}

/** What the app-server answers a method: the result, or a function of the request's params. */
type Answer = object | ((params: Record<string, unknown>) => unknown);

interface Options {
  /** The preferences as the main process stored them. */
  prefs?: Record<string, unknown>;
  /** The app-server's answers, by method. */
  answers?: Record<string, Answer>;
}

/** The main process as the tests see it: what the window sent it, and what it did about the window. */
interface Desktop {
  /** Every message the window sent, in order. */
  sent: Sent[];
  /** The messages of one type, in order. */
  of: (type: string) => Sent[];
  /** Whether the window is full screen: the main process flips it at each `window/fullscreen`. */
  fullScreen: boolean;
  /** Whether the app was told to quit. */
  quit: boolean;
}

/**
 * The main process and, behind `work/send`, the app-server. The preferences are kept as the main process keeps
 * them: each write is answered with all of them. `answers` adds to what the app-server replies.
 */
function desktop({ prefs = {}, answers = {} }: Options = {}): Desktop {
  const sent: Sent[] = [];
  const stored: Record<string, unknown> = { welcomed: true, ...prefs };
  const results: Record<string, Answer> = {
    "thread/list": { data: [THREAD], nextCursor: null },
    "thread/resume": { thread: THREAD },
    "thread/read": { thread: THREAD },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
    ...answers,
  };
  const app: Desktop = {
    sent,
    of: (type) => sent.filter((message) => message.type === type),
    fullScreen: false,
    quit: false,
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      sent.push(message);
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER, thread: THREAD.id };
      if (message.type === "prefs/read") return { ...stored };
      if (message.type === "prefs/write") return Object.assign(stored, message.values);
      if (message.type === "recall/index") return { "older-ask": 1, "archived-ask": 1 };
      if (message.type === "window/fullscreen") return (app.fullScreen = !app.fullScreen);
      if (message.type === "app/quit") return (app.quit = true);
      if (message.type === "window/state") return { self: "window-1", owners: {}, fallback: null };
      if (message.type === "terminal/list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/status") return { timer: "off", window: null };
      if (message.type === "git/repos") return [];
      if (message.type === "work/send") {
        const request = message.message;
        // A notification has no id to answer.
        if (!request || request.id === undefined) return null;
        const answer = results[request.method] ?? {};
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: typeof answer === "function" ? answer(request.params ?? {}) : answer } },
        })));
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return app;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "#work";
  // The window also asks its origin for things a desktop app serves itself; none of them matter here.
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  // The page's own root (index.html): the text size is set on it.
  host = document.body.appendChild(Object.assign(document.createElement("div"), { id: "root" }));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  localStorage.clear();
  vi.unstubAllGlobals();
});

/** The one element of the page a selector finds. */
function element<T extends Element>(selector: string): T {
  return host.querySelector<T>(selector) ?? (() => { throw new Error(`Nothing on the page matches ${selector}`); })();
}

/** A key pressed on the page, as the browser hands it to the window. */
const press = (key: string, modifiers: KeyboardEventInit = {}) =>
  act(async () => { document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifiers })); });

/** The window, opened in Work on its chat: its chats are listed and its preferences read. */
async function start(options: Options = {}): Promise<Desktop> {
  const app = desktop(options);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector(`.thread-row[data-thread-id="${THREAD.id}"]`)).not.toBeNull());
  return app;
}

/** Of each write of the preferences, the value it asked the main process to keep for one setting. */
const askedFor = (app: Desktop, setting: string) =>
  app.of("prefs/write").flatMap((message) => (message.values?.[setting] === undefined ? [] : [message.values[setting]]));

describe("the window's keys", () => {
  it("F11 makes the window full screen, and leaves it at the next press (#3073)", async () => {
    const app = await start();
    await press("F11");
    expect(app.of("window/fullscreen")).toEqual([{ type: "window/fullscreen" }]);
    expect(app.fullScreen).toBe(true);
    await press("F11");
    expect(app.of("window/fullscreen")).toEqual([{ type: "window/fullscreen" }, { type: "window/fullscreen" }]);
    expect(app.fullScreen).toBe(false);
  });

  it("Ctrl+Q tells the app to quit (#3077)", async () => {
    const app = await start();
    await press("q", { ctrlKey: true });
    expect(app.of("app/quit")).toEqual([{ type: "app/quit" }]);
    expect(app.quit).toBe(true);
  });

  it("Ctrl+- makes the page's text smaller, and the main process keeps the new size (#3620)", async () => {
    const app = await start();
    expect(host.style.zoom).toBe("");
    await press("-", { ctrlKey: true });
    expect(host.style.zoom).toBe("0.9");
    expect(app.of("prefs/write")).toContainEqual({ type: "prefs/write", values: { fontScale: 0.9 } });
  });

  it("Ctrl+J brings the bottom panel up, and puts it away at the next press (#3620)", async () => {
    const app = await start();
    expect(host.querySelector(".bottom-panel")).toBeNull();
    await press("j", { ctrlKey: true });
    await vi.waitFor(() => expect(host.querySelector(".bottom-panel")).not.toBeNull());
    await press("j", { ctrlKey: true });
    await vi.waitFor(() => expect(host.querySelector(".bottom-panel")).toBeNull());
    expect(askedFor(app, "bottomPanel")).toEqual([true, false]);
  });

  it("Shift+Escape clears the unread mark of every chat, and the main process forgets them (#3620)", async () => {
    const app = await start({ prefs: { unreadThreads: [OTHER.id] }, answers: { "thread/list": { data: [THREAD, OTHER], nextCursor: null } } });
    const marked = () => host.querySelector(`.thread-row[data-thread-id="${OTHER.id}"]`)?.classList.contains("unread");
    await vi.waitFor(() => expect(marked()).toBe(true));
    await press("Escape", { shiftKey: true });
    await vi.waitFor(() => expect(marked()).toBe(false));
    expect(app.of("prefs/write")).toContainEqual({ type: "prefs/write", values: { unreadThreads: [] } });
  });

  it("Ctrl+Z takes the last action back, and Ctrl+Shift+Z or Ctrl+Y does it again (#3620)", async () => {
    const app = await start();
    // The chat's pin button, wherever the sidebar lists the chat (a pinned chat moves to its own section).
    const pinButton = (label: "Pin" | "Unpin") => host.querySelector<HTMLButtonElement>(`.thread-row[data-thread-id="${THREAD.id}"] button[aria-label="${label}"]`);
    const toasts = () => [...host.querySelectorAll(".toast")].map((toast) => toast.textContent);
    // The last action: the chat was pinned.
    await act(async () => element<HTMLButtonElement>(`.thread-row[data-thread-id="${THREAD.id}"] button[aria-label="Pin"]`).click());
    expect(pinButton("Unpin")).not.toBeNull();
    expect(askedFor(app, "pinnedThreads")).toEqual([[THREAD.id]]);
    // A click gives a button the focus, as a browser's does: in a text field, these keys are the field's own.
    element<HTMLButtonElement>(`.thread-row[data-thread-id="${THREAD.id}"] button[aria-label="Unpin"]`).focus();
    await press("z", { ctrlKey: true });
    await vi.waitFor(() => expect(toasts()).toContain("Undone: pin."));
    expect(pinButton("Unpin")).toBeNull();
    expect(askedFor(app, "pinnedThreads")).toEqual([[THREAD.id], []]);

    await press("z", { ctrlKey: true, shiftKey: true });
    await vi.waitFor(() => expect(pinButton("Unpin")).not.toBeNull());
    expect(toasts()).toContain("Redone: pin.");
    expect(askedFor(app, "pinnedThreads")).toEqual([[THREAD.id], [], [THREAD.id]]);

    await press("z", { ctrlKey: true });
    await vi.waitFor(() => expect(pinButton("Unpin")).toBeNull());
    await press("y", { ctrlKey: true });
    await vi.waitFor(() => expect(pinButton("Unpin")).not.toBeNull());
    expect(askedFor(app, "pinnedThreads")).toEqual([[THREAD.id], [], [THREAD.id], [], [THREAD.id]]);
  });

  it("Ctrl+1 to Ctrl+9 bring the tab at that place to the front (#3626)", async () => {
    const files = ["1", "2", "3", "4", "5", "6", "7", "8", "9"].map((name) => `${FOLDER}/${name}.txt`);
    await start({
      answers: {
        "fs/readDirectory": (params) => ({ entries: params.path === FOLDER ? files.map((path) => ({ fileName: path.slice(FOLDER.length + 1), isDirectory: false, isFile: true })) : [] }),
        "fs/readFile": { dataBase64: "aGVsbG8K" },
      },
    });
    // Nine of the chat's files are opened, each from the file tree that Ctrl+Shift+E brings up.
    await press("E", { ctrlKey: true, shiftKey: true });
    for (const path of files) {
      await vi.waitFor(() => expect(host.querySelector(`.file-tree [data-path="${path}"]`)).not.toBeNull());
      await act(async () => element<HTMLButtonElement>(`.file-tree [data-path="${path}"]`).click());
    }
    const tabs = [...host.querySelectorAll(".tab-strip [role='tab']")].map((tab) => tab.getAttribute("title"));
    const front = () => host.querySelector(".tab-strip [role='tab'][aria-selected='true']")?.getAttribute("title");
    expect(tabs).toEqual(expect.arrayContaining(files));
    expect(front()).toBe(files[8]);
    for (const place of [1, 2, 3, 4, 5, 6, 7, 8, 9]) {
      await press(String(place), { ctrlKey: true });
      expect(front(), `after Ctrl+${place}`).toBe(tabs[place - 1]);
    }
  });
});

describe("Work's header", () => {
  it("Open opens the chat's folder in the editor chosen in Settings, in a terminal or in the file manager (#3614)", async () => {
    const app = await start({ prefs: { editor: "test-editor" } });
    const choices = [
      ["In the editor", { type: "open/editor", dir: FOLDER, editor: "test-editor" }],
      ["In a terminal", { type: "open/terminal", dir: FOLDER }],
      ["In the file manager", { type: "open/folder", dir: FOLDER }],
    ] as const;
    const menu = '[role="menu"][aria-label="Open"]';
    const open = ".worktree-header button[aria-label='Open']";
    await vi.waitFor(() => expect(host.querySelector(open)).not.toBeNull());
    for (const [label, message] of choices) {
      await act(async () => element<HTMLButtonElement>(open).click());
      const item = [...host.querySelectorAll<HTMLButtonElement>(`${menu} [role="menuitem"]`)].find((button) => button.textContent === label);
      expect(item, `the menu offers "${label}"`).toBeDefined();
      await act(async () => item!.click());
      expect(host.querySelector(menu)).toBeNull();
      expect(app.sent).toContainEqual(message);
    }
    // Nothing else was opened.
    expect(app.sent.filter((message) => message.type.startsWith("open/"))).toEqual(choices.map(([, message]) => message));
  });
});

it("bug #5750: startup recall keeps copies beyond the first twenty pages", async () => {
  const older = { ...THREAD, id: "older-ask", cwd: "/scratch/ask/q-012abc", parentThreadId: null, ephemeral: false };
  const app = await start({
    prefs: { recallQuestions: true },
    answers: {
      "thread/list": ({ cursor, parentThreadId }) => {
        if (parentThreadId) return { data: [], nextCursor: null };
        if (cursor === undefined) return { data: [THREAD], nextCursor: null };
        const page = cursor === null ? 0 : Number(cursor);
        return page === 20
          ? { data: [older], nextCursor: null }
          : { data: [], nextCursor: String(page + 1) };
      },
    },
  });
  await vi.waitFor(() => expect(app.of("recall/prune")).toHaveLength(1), { timeout: 4_000 });
  expect(app.of("recall/prune")[0].keep).toEqual(["older-ask"]);
});

it("bug #5760: Stop all interrupts an active child without a locally loaded turn", async () => {
  const child = { ...THREAD, id: "child", parentThreadId: THREAD.id, name: "Working child", status: { type: "active", activeFlags: [] } };
  const finishing = { ...child, id: "finishing", name: "Finishing child" };
  const app = await start({
    answers: {
      "thread/list": { data: [THREAD, child, finishing], nextCursor: null },
      "thread/turns/list": ({ threadId }) => ({
        data: [{ id: "child-turn", status: threadId === child.id ? "inProgress" : "completed", items: [], error: null }],
        nextCursor: null,
      }),
    },
  });
  const button = Array.from(host.querySelectorAll("button")).find((item) => item.textContent === "Stop all");
  expect(button).toBeDefined();
  await act(async () => button!.click());
  const interrupts = app.of("work/send").flatMap(({ message }) => message?.method === "turn/interrupt" ? [message.params] : []);
  expect(interrupts).toEqual([{ threadId: child.id, turnId: "child-turn" }]);
});

it("bug #5762: restores recorded children when a parent chat is reopened", async () => {
  const child = { ...THREAD, id: "saved-child", parentThreadId: THREAD.id, name: "Saved child", agentNickname: "Saved child" };
  const sibling = { ...child, id: "another-child", agentNickname: "Another child" };
  await start({
    answers: {
      "thread/list": ({ parentThreadId, sourceKinds, cursor }) => {
        if (parentThreadId !== THREAD.id || !Array.isArray(sourceKinds) || !sourceKinds.includes("subAgentThreadSpawn")) {
          return { data: [THREAD], nextCursor: null };
        }
        return cursor === "children-2"
          ? { data: [sibling], nextCursor: null }
          : { data: [child], nextCursor: "children-2" };
      },
    },
  });
  const panel = host.querySelector('[aria-label="Subagents"]');
  expect([...panel?.querySelectorAll(".subagent-name") ?? []].map((row) => row.textContent)).toEqual(["Saved child", "Another child"]);
  expect(host.querySelector(".thread-row[data-thread-id='saved-child']")).toBeNull();
});
