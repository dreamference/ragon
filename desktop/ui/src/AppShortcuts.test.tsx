// @vitest-environment happy-dom
// The window's shortcuts and Work's header (test gaps #3073, #3077, #3614, #3620, #3626): <App /> against a fake
// desktop bridge, opened in Work on one chat. Each test presses the key on the page, or clicks the control, the
// user does, and reads what left the window for the main process, or what the window shows for it.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readFileSync } from "node:fs";
import { minimum, ratio, tokens } from "./admin/palette/contrast";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
// Nothing on this page has a size, and a terminal starts at its pane's first fitted one (#5904).
vi.mock("./TerminalView", () => ({ TerminalView: () => null }));
import { App } from "./App";
import { desktopMessages } from "./i18n/desktopMessages";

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
  cwd?: string;
  environment?: object;
  execError?: string;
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
function desktop({ prefs = {}, answers = {}, cwd = FOLDER, environment, execError }: Options = {}): Desktop {
  const thread = { ...THREAD, cwd };
  const sent: Sent[] = [];
  const stored: Record<string, unknown> = { welcomed: true, ...prefs };
  const results: Record<string, Answer> = {
    "thread/list": { data: [thread], nextCursor: null },
    "thread/resume": { thread },
    "thread/read": { thread },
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
      if (message.type === "work/target") return { cwd, thread: thread.id };
      if (message.type === "prefs/read") return { ...stored };
      if (message.type === "prefs/write") return Object.assign(stored, message.values);
      if (message.type === "recall/index") return { "older-ask": 1, "archived-ask": 1 };
      if (message.type === "window/fullscreen") return (app.fullScreen = !app.fullScreen);
      if (message.type === "app/quit") return (app.quit = true);
      if (message.type === "window/state") return { self: "window-1", owners: {}, fallback: null };
      if (message.type === "terminal/list") return [];
      if (message.type === "env/list") return { found: environment ? [environment] : [], problems: [] };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/status") return { timer: "off", window: null };
      if (message.type === "git/repos") return [];
      if (message.type === "editors/list") return [];
      if (message.type === "work/send") {
        const request = message.message;
        // A notification has no id to answer.
        if (!request || request.id === undefined) return null;
        const answer = results[request.method] ?? {};
        queueMicrotask(() => {
          const response = request.method === "command/exec" && execError
            ? { error: { code: -32600, message: execError } }
            : { result: typeof answer === "function" ? answer(request.params ?? {}) : answer };
          window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, ...response } },
          }));
        });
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

it("restores an archived chat from the second page (bug #5751)", async () => {
  const oldest = { ...OTHER, name: "Oldest archived chat" };
  const app = await start({ answers: {
    "thread/list": ({ archived, cursor }) => !archived
      ? { data: [THREAD], nextCursor: null }
      : cursor === "older"
        ? { data: [oldest], nextCursor: null }
        : { data: [{ ...THREAD, id: "archived-first", name: "First archived chat" }], nextCursor: "older" },
    "thread/unarchive": { thread: oldest },
  } });
  await press(",", { ctrlKey: true });
  const archived = [...host.querySelectorAll<HTMLButtonElement>(".settings-nav button")]
    .find((button) => button.textContent === "Archived chats");
  expect(archived).toBeDefined();
  await act(async () => archived!.click());
  const rows = [...host.querySelectorAll("table.archived tr")];
  expect(rows.some((row) => row.textContent?.includes("First archived chat"))).toBe(true);
  const oldRow = rows.find((row) => row.textContent?.includes(oldest.name));
  expect(oldRow).toBeDefined();
  await act(async () => oldRow!.querySelector("button")!.click());
  expect(app.of("work/send").map(({ message }) => message)).toContainEqual(
    expect.objectContaining({ method: "thread/unarchive", params: { threadId: oldest.id } }),
  );
  expect(oldRow!.isConnected).toBe(false);
});

it("uses the new language when opening a project after a live switch (bug #5771)", async () => {
  localStorage.setItem("ragon.language", "en");
  await start({ answers: { "config/read": { config: { features: { desktop_languages: true } } } } });
  await press(",", { ctrlKey: true });
  const appearance = [...host.querySelectorAll<HTMLButtonElement>(".settings-nav button")]
    .find((button) => button.textContent === "Appearance");
  expect(appearance).toBeDefined();
  await act(async () => appearance!.click());
  const language = [...host.querySelectorAll<HTMLSelectElement>(".settings-view select")]
    .find((select) => [...select.options].some((option) => option.value === "de"));
  expect(language?.value).toBe("en");
  await act(async () => {
    language!.value = "de";
    language!.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await vi.waitFor(() => expect(host.querySelector(".work")?.getAttribute("lang")).toBe("de"));
  await act(async () => element<HTMLButtonElement>(".settings-home").click());
  const newProject = element<HTMLButtonElement>(`button[aria-label="${desktopMessages.de.addProject}"]`);
  await act(async () => newProject.click());
  expect(element(".project-dialog h2").textContent).toBe("Neues Projekt");
});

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

describe("the environment action's key", () => {
  it("shows the panel it runs in, in a plain folder whose details are hidden (#5904)", async () => {
    const app = desktop({ prefs: { folderViews: { [FOLDER]: "files" }, bottomPanel: false } });
    const bridge = window.electronBridge as unknown as { sendMessageFromView: (message: Sent) => Promise<unknown> };
    const send = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (message) => {
      const answer = await send(message);
      return message.type === "env/list"
        ? { found: [{ file: "environment.toml", folder: ".", name: "Project", setup: "", actions: [{ name: "Check", icon: "run", script: "make check" }] }], problems: [] }
        : answer;
    };
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(app.of("env/list")).not.toEqual([]));
    await vi.waitFor(() => expect(host.querySelector(".desk-details-toggle")).not.toBeNull());
    expect(host.querySelector(".bottom-panel")).toBeNull();
    await press("D", { metaKey: true, shiftKey: true });
    expect([...host.querySelectorAll(".bottom-panel [role='tab'][aria-selected='true']")].map((tab) => tab.textContent)).toEqual(["Check"]);
  });
});

describe("Windows sandbox refusal (#6339)", () => {
  const cwd = "C:/work/project";
  const refusal = "streaming command/exec is not supported with windows sandbox";
  const guidance = "Ragon can’t open a terminal while the Windows sandbox is on, but it can still run commands in chat, and you can use Windows Terminal in this folder.";

  function requests(app: Desktop) {
    return app.of("work/send").flatMap(({ message }) => message?.method === "command/exec" ? [message.params] : []);
  }

  async function expectRefusal(app: Desktop, selector: string, message: string, exitCode: number | null, count = 1) {
    await vi.waitFor(() => expect(app.of("terminal/publish")).toHaveLength(count * 2), { timeout: 2500 });
    expect(element(selector).textContent).toBe(message);
    expect(app.of("terminal/publish").at(-1)).toMatchObject({ session: { exitCode } });
  }

  it("explains why a workspace terminal tab cannot open", async () => {
    const app = await start({ cwd, execError: refusal, prefs: { terminalPlace: "tabs" } });
    await press("`", { ctrlKey: true });
    await expectRefusal(app, '.tab-body[aria-label="Terminal"] .notice', guidance, null);
    expect(requests(app)).toEqual([expect.objectContaining({ cwd, tty: true })]);
  });

  it("shows the same guidance in the new tab after closing and reopening", async () => {
    const app = await start({ cwd, execError: refusal });
    await press("`", { ctrlKey: true });
    await vi.waitFor(() => expect(app.of("terminal/publish")).toHaveLength(2), { timeout: 2500 });
    await act(async () => element<HTMLButtonElement>('.bottom-panel button[aria-label="Close Terminal"]').click());
    await press("`", { ctrlKey: true });
    await expectRefusal(app, ".bottom-panel .notice", guidance, null, 2);
    expect(requests(app)[0]?.processId).not.toBe(requests(app)[1]?.processId);
    expect(app.of("work/send").some(({ message }) => message?.method === "command/exec/terminate")).toBe(false);
  });

  it("explains the refusal for an environment action in the chosen language", async () => {
    localStorage.setItem("ragon.language", "de");
    const app = await start({
      cwd,
      execError: refusal,
      answers: { "config/read": { config: { features: { desktop_languages: true } } } },
      environment: { file: "environment.toml", folder: ".", name: "Project", setup: "", actions: [{ name: "Check", icon: "run", script: "Write-Output check" }] },
    });
    await vi.waitFor(() => expect(app.of("env/list")).not.toEqual([]));
    await press("D", { metaKey: true, shiftKey: true });
    expect(element(".bottom-panel [role='tab'][aria-selected='true']").textContent).toBe("Check");
    await expectRefusal(app, ".bottom-panel .notice", "Bei aktiviertem Windows-Sandboxmodus kann Ragon kein Terminal öffnen, aber Ragon kann weiterhin Befehle im Chat ausführen und Sie können Windows Terminal in diesem Ordner verwenden.", null);
    expect(requests(app)[0]).toMatchObject({ cwd, tty: true, command: expect.arrayContaining(["Write-Output check"]) });
  });

  it("keeps another refusal even if its text contains the sandbox refusal", async () => {
    const message = `The server rejected the command: ${refusal}`;
    const app = await start({ cwd, execError: message });
    await press("`", { ctrlKey: true });
    await expectRefusal(app, ".bottom-panel .notice", message, -1);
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


it("bug #5804: a custom canvas and text keep Export readable", async () => {
  const html = document.documentElement;
  const previous = html.style.cssText;
  const style = document.head.appendChild(document.createElement("style"));
  style.textContent = readFileSync("../../ragon-rs/web/static/design.css", "utf8");
  try {
    await start({ prefs: { theme: "light", appearance: { canvas: "#151515", text: "#f5f5f5" } } });
    await act(async () => element<HTMLButtonElement>(".chat-menu > button").click());
    const exportAction = [...host.querySelectorAll<HTMLButtonElement>(".chat-menu [role=menuitem]")]
      .find((button) => button.textContent?.includes("Export…"))!;
    await act(async () => exportAction.click());
    const dialog = element(".export-dialog");
    const palette = getComputedStyle(dialog);
    expect(html.style.getPropertyValue("--text")).toBe("#f5f5f5");
    expect(palette.backgroundColor).toBe("#ffffff");
    expect(ratio(palette.color, palette.backgroundColor)).toBeGreaterThanOrEqual(minimum);
  } finally {
    style.remove();
    html.style.cssText = previous;
  }
});

it("bug #5804: the Desk new-file mark uses the contrast-safe accent", () => {
  expect(readFileSync("src/styles/p21-pages.css", "utf8")).toMatch(/\.desk-mark\.mark-new\s*\{\s*color:\s*var\(--accent-text\)/);
  const design = readFileSync("../../ragon-rs/web/static/design.css", "utf8");
  for (const theme of ["light", "dark"] as const) {
    const palette = tokens(design, theme);
    expect(ratio(palette["--accent-text"], palette["--panel"])).toBeGreaterThanOrEqual(minimum);
  }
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
