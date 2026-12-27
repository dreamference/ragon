// @vitest-environment happy-dom
// Command review (tracker #1026): the first Work task after a start, sent from the composer of the whole
// window while the app-server has not yet answered `config/read`, and never with Settings opened.
// Slash commands typed in the composer (test gaps #3329 #3334 #3341 #3343 #3348): /copy, /resume, /side,
// /pet and /project, each run in the desktop app's window up to what it does.
// The second `describe` is the whole window's shortcuts over its tabs, panels and menus (tracker #3082,
// #3154, #3123, #3099, #3146): a key pressed on the page, and what changes on screen and in the saved
// preferences. The packaged app gets the same keys in desktop/electron/e2e/shortcuts.e2e.ts.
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
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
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

/** The files of the opened folder; a tab is named by its file. */
const FILES = ["one.txt", "two.txt", "three.txt", "four.txt", "five.txt", "six.txt", "seven.txt", "eight.txt", "nine.txt"];

/**
 * The main process and the app-server behind it for the shortcuts, answering at once: the folder holds `FILES`
 * and no repository; `written` holds every preference the window saves, and `asked` every request it makes.
 */
function fakeDesktop() {
  const written: Record<string, unknown>[] = [];
  const asked: string[] = [];
  const answers: Record<string, unknown> = {
    "thread/list": { data: [THREAD], nextCursor: null },
    "thread/resume": { thread: THREAD },
    "thread/read": { thread: THREAD },
    "thread/turns/list": { data: [], nextCursor: null, backwardsCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
  };
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown; values?: unknown }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER };
      if (message.type === "prefs/read") return { welcomed: true };
      if (message.type === "prefs/write") {
        written.push((message.values ?? {}) as Record<string, unknown>);
        return message.values;
      }
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "terminal/list") return [];
      // The folder is in no repository and no editor is installed: what the Review tab asks for as it opens.
      if (message.type === "git/repos" || message.type === "editors/list") return [];
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        asked.push(request.method);
        const result = request.method === "fs/readDirectory"
          ? { entries: FILES.map((fileName) => ({ fileName, isDirectory: false, isFile: true })) }
          : request.method === "fs/readFile" ? { dataBase64: btoa("The first line.\n") } : answers[request.method] ?? {};
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result } },
        })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return { written, asked };
}

/** A key pressed on the page, as the browser reports it: a letter upper case under Shift. */
const press = (key: string, mods: { ctrl?: boolean; alt?: boolean; shift?: boolean } = {}) => act(async () => {
  document.body.dispatchEvent(new KeyboardEvent("keydown", {
    key: mods.shift ? key.toUpperCase() : key, ctrlKey: Boolean(mods.ctrl), altKey: Boolean(mods.alt), shiftKey: Boolean(mods.shift),
    bubbles: true, cancelable: true,
  }));
});

/** The window opened in Work on the folder: ready once it has asked the server for the folder's skills. */
async function openWindow() {
  const server = fakeDesktop();
  await act(async () => root.render(<App />));
  await vi.waitFor(() => {
    expect(host.querySelector(".composer textarea")).not.toBeNull();
    expect(server.asked).toContain("skills/list");
  });
  return server;
}

/** The labels of the tab area's tabs, in the order of the strip. */
const tabs = () => [...host.querySelectorAll('.tab-area .tab-strip [role="tab"]')].map((tab) => tab.querySelector(".tab-label")?.textContent ?? "");
/** The tab bodies on screen: the front tab's alone, by its name. */
const front = () => [...host.querySelectorAll('.tab-area [role="tabpanel"]')]
  .filter((body) => !body.hasAttribute("hidden")).map((body) => body.getAttribute("aria-label"));
/** The bottom panel, when it is open. */
const panel = () => host.querySelector('.bottom-panel[aria-label="Bottom panel"]');

/** Shows the folder's tree (Ctrl+Shift+E) when it is hidden, then opens each named file in a tab of its own, the last in front. */
async function openFiles(...names: string[]) {
  if (!host.querySelector(".file-tree")) await press("e", { ctrl: true, shift: true });
  // The tree lists the folder by name; the tabs open in the order the files are clicked.
  const files = await vi.waitFor(() => {
    const found = new Map<string | null, HTMLButtonElement>();
    for (const button of host.querySelectorAll<HTMLButtonElement>(".file-tree .tree-row.file")) found.set(button.getAttribute("title"), button);
    expect([...found.keys()].sort()).toEqual(FILES.map((name) => `${FOLDER}/${name}`).sort());
    return found;
  });
  await act(async () => { for (const name of names) files.get(`${FOLDER}/${name}`)!.click(); });
  await vi.waitFor(() => expect(tabs()).toEqual(names));
}

describe("the whole window's shortcuts over its tabs, panels and menus", () => {
  // The tab strip and the command menu scroll their selected row into view, which happy-dom cannot: TabArea's own
  // test stands in for the method the same way.
  const scrollIntoView = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  beforeEach(() => { Element.prototype.scrollIntoView = () => {}; });
  afterEach(() => {
    if (scrollIntoView) Object.defineProperty(Element.prototype, "scrollIntoView", scrollIntoView);
    else delete (Element.prototype as unknown as { scrollIntoView?: unknown }).scrollIntoView;
  });

  it("opens the projects menu with Ctrl+Alt+Shift+O, with the chat's project alone in it (#3099)", async () => {
    await openWindow();
    const options = () => [...host.querySelectorAll('[role="dialog"][aria-label="Command menu"] li[role="option"]')]
      .map((option) => [option.querySelector(".kind")?.textContent, option.querySelector(".command-label")?.textContent, option.querySelector(".command-detail")?.textContent]);
    expect(host.querySelector('[role="dialog"][aria-label="Command menu"]')).toBeNull();

    // The command menu (Ctrl+Shift+P) is the same list with every command in it.
    await press("p", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(options().map((option) => option[0])).toContain("Command"));

    await press("o", { ctrl: true, alt: true, shift: true });
    await vi.waitFor(() => expect(options()).toEqual([["Project", "project", FOLDER]]));
  });

  it("opens the bottom panel with Ctrl+J, and closes it with the next Ctrl+J (#3123)", async () => {
    const { written } = await openWindow();
    expect(panel()).toBeNull();
    await press("j", { ctrl: true });
    await vi.waitFor(() => expect(panel()).not.toBeNull());
    await press("j", { ctrl: true });
    await vi.waitFor(() => expect(panel()).toBeNull());
    expect(written.filter((values) => "bottomPanel" in values)).toEqual([{ bottomPanel: true }, { bottomPanel: false }]);
  });

  it("toggles the bottom panel for its own command: chosen in the command menu, then asked for by the app menu (#3123)", async () => {
    const { written } = await openWindow();
    expect(panel()).toBeNull();
    // Ctrl+J has its own copy of the switch in the key listener; the command itself is what the command menu's
    // entry runs, and what the main process asks for from the menu bar's Toggle Bottom Panel.
    await press("p", { ctrl: true, shift: true });
    const entry = await vi.waitFor(() => {
      const found = [...host.querySelectorAll('[role="dialog"][aria-label="Command menu"] li[role="option"]')]
        .find((option) => option.querySelector(".command-label")?.textContent === "Toggle bottom panel");
      expect(found).toBeDefined();
      return found!;
    });
    await act(async () => { entry.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true })); });
    await vi.waitFor(() => expect(panel()).not.toBeNull());
    expect(host.querySelector('[role="dialog"][aria-label="Command menu"]')).toBeNull();

    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "command", payload: "bottomPanel" } })); });
    await vi.waitFor(() => expect(panel()).toBeNull());
    expect(written.filter((values) => "bottomPanel" in values)).toEqual([{ bottomPanel: true }, { bottomPanel: false }]);
  });

  it("moves the window to the next layout with Ctrl+Alt+Shift+B: beside, full, hidden, beside (#3154)", async () => {
    const { written } = await openWindow();
    const layouts = () => written.filter((values) => "layout" in values).map((values) => values.layout);
    const classes = () => host.querySelector(".work.view-work")!.classList;
    const checked = () => [...host.querySelectorAll('[role="radiogroup"][aria-label="Layout"] [role="radio"]')].map((radio) => radio.getAttribute("aria-checked"));
    expect(classes().contains("review-open")).toBe(false);

    // No tab was open: the Review tab opens with the first layout, the tabs in full.
    await press("b", { ctrl: true, alt: true, shift: true });
    await vi.waitFor(() => expect(classes().contains("tabs-full")).toBe(true));
    expect(layouts()).toEqual(["tabs"]);
    expect(tabs()).toEqual(["Review"]);
    expect(checked()).toEqual(["false", "true", "false"]);

    // The chat alone: the tab area is gone, the tabs stay open.
    await press("b", { ctrl: true, alt: true, shift: true });
    await vi.waitFor(() => expect(layouts()).toEqual(["tabs", "chat"]));
    expect(host.querySelector(".tab-area")).toBeNull();
    expect(classes().contains("review-open")).toBe(false);

    // Back beside the chat.
    await press("b", { ctrl: true, alt: true, shift: true });
    await vi.waitFor(() => expect(host.querySelector(".tab-area")).not.toBeNull());
    expect(layouts()).toEqual(["tabs", "chat", "split"]);
    expect(classes().contains("review-open")).toBe(true);
    expect(classes().contains("tabs-full")).toBe(false);
    expect(tabs()).toEqual(["Review"]);
    expect(checked()).toEqual(["true", "false", "false"]);
  });

  it("closes every tab but the front one with Ctrl+Alt+W (#3082)", async () => {
    await openWindow();
    await openFiles("one.txt", "two.txt", "three.txt");
    expect(front()).toEqual(["three.txt"]);
    await press("2", { ctrl: true });
    await vi.waitFor(() => expect(front()).toEqual(["two.txt"]));

    await press("w", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(tabs()).toEqual(["two.txt"]));
    expect(front()).toEqual(["two.txt"]);
    expect(host.querySelectorAll('.tab-area [role="tabpanel"]')).toHaveLength(1);
    // The file tree is no tab: it stays.
    expect(host.querySelector(".file-tree")).not.toBeNull();
  });

  it("closes the bottom panel with the other tabs in Work, and it is the first surface Ctrl+Shift+T brings back (#3082)", async () => {
    const { written } = await openWindow();
    await openFiles("one.txt", "two.txt", "three.txt");
    await press("j", { ctrl: true });
    await vi.waitFor(() => expect(panel()).not.toBeNull());
    await press("1", { ctrl: true });
    await vi.waitFor(() => expect(front()).toEqual(["one.txt"]));

    await press("w", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(tabs()).toEqual(["one.txt"]));
    await vi.waitFor(() => expect(panel()).toBeNull());
    expect(written).toContainEqual({ bottomPanel: false });

    await press("t", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(panel()).not.toBeNull());
    expect(tabs()).toEqual(["one.txt"]);
  });

  it("brings the Nth tab to the front with Ctrl+1 to Ctrl+9 (#3146)", async () => {
    await openWindow();
    await openFiles(...FILES);
    const selected = () => [...host.querySelectorAll('.tab-area .tab-strip [role="tab"]')]
      .flatMap((tab, index) => (tab.getAttribute("aria-selected") === "true" ? [index] : []));
    expect(front()).toEqual(["nine.txt"]);
    for (const n of [1, 5, 9, 2, 8, 3, 7, 4, 6]) {
      await press(String(n), { ctrl: true });
      await vi.waitFor(() => expect(front()).toEqual([FILES[n - 1]]));
      expect(selected()).toEqual([n - 1]);
    }
  });
});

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

// What five slash commands do in the window (App.tsx `runCommand`), each from the composer: typed, run
// with Enter from its `/` menu, then what the window asked for or showed. The main process and the
// app-server behind it, and the machine's clipboard, are stand-ins; everything else is the real code.
describe("Slash commands typed in the composer", () => {
  const OTHER_FOLDER = "/scratch/archive";
  const CHAT = { ...THREAD, createdAt: 2, updatedAt: 2, name: "Parser cleanup", preview: "Why does the parser fail?" };
  /** An earlier chat, in another project: what `/resume` finds and `/project` offers. */
  const EARLIER = { ...THREAD, id: "thread-2", cwd: OTHER_FOLDER, name: "Mend the archive", preview: "Where is the archive read?" };
  const asked = (id: string, text: string) => ({ type: "userMessage", id, content: [{ type: "text", text, text_elements: [] }] });
  const answered = (id: string, text: string) => ({ type: "agentMessage", id, text });
  const LAST_ANSWER = "The path separator: use the crate's own join.";
  /** Two finished turns. The last has two answers, so the last answer is not the chat's first answer, nor its turn's. */
  const TURNS = [
    { id: "turn-1", status: "completed", error: null, items: [asked("q1", "Why does the parser fail?"), answered("a1", "The lexer swallows the semicolon.")] },
    { id: "turn-2", status: "completed", error: null, items: [asked("q2", "And on Windows?"), answered("a2", "Checking how the path is joined."), answered("a3", LAST_ANSWER)] },
  ];

  /**
   * The main process and the app-server behind it, every request answered at once. The window opens on
   * `front`: the chat, or the home of `FOLDER`, where the next chat starts. `requests` holds each request
   * to the server and `sent` each message to the main process.
   */
  function slashBridge(front: "chat" | "home") {
    const requests: Request[] = [];
    const sent: { type: string; values?: Record<string, unknown> }[] = [];
    /** What the main process has stored: what `prefs/read` answers and `prefs/write` adds to. */
    const stored: Record<string, unknown> = { welcomed: true, summarizeThreads: false };
    const answers: Record<string, (request: Request) => unknown> = {
      "thread/list": () => ({ data: [CHAT, EARLIER], nextCursor: null }),
      "thread/resume": (request) => ({ thread: request.params.threadId === CHAT.id ? { ...CHAT, turns: TURNS } : EARLIER }),
      "thread/start": (request) => ({ thread: request.params.ephemeral === true ? { ...THREAD, id: "side-1", ephemeral: true } : { ...THREAD, id: "thread-3", cwd: request.params.cwd } }),
      "turn/start": () => ({ turn: { id: "turn-3", items: [], status: "inProgress", error: null } }),
      "permissionProfile/list": () => ({ data: [] }),
      "model/list": () => ({ data: [] }),
      "config/read": () => ({ config: {} }),
      "configRequirements/read": () => ({ requirements: null }),
      "collaborationMode/list": () => ({ data: [] }),
      "fs/readDirectory": () => ({ entries: [] }),
    };
    window.electronBridge = {
      sendMessageFromView: async (message: { type: string; message?: unknown; values?: Record<string, unknown> }) => {
        if (message.type !== "work/send") sent.push({ type: message.type, values: message.values });
        if (message.type === "account/state") return ACCOUNT_FREE_NODE;
        if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (message.type === "work/target") return front === "chat" ? { cwd: FOLDER, thread: CHAT.id } : { cwd: FOLDER };
        if (message.type === "env/list") return { found: [], problems: [] };
        if (message.type === "prefs/read") return { ...stored };
        if (message.type === "prefs/write") {
          Object.assign(stored, message.values);
          return { ...stored };
        }
        if (message.type === "work/send") {
          const request = message.message as Request | undefined;
          if (!request || request.id === undefined || !request.method) return undefined;
          requests.push(request);
          const result = answers[request.method]?.(request) ?? {};
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, result } },
          })));
          return undefined;
        }
        return null;
      },
    } as unknown as typeof window.electronBridge;
    return { requests, sent };
  }

  /** Opens the window on the chat, its turns shown; gives what the stand-ins recorded and its composer. */
  async function openChat() {
    const recorded = slashBridge("chat");
    await act(async () => root.render(<App />));
    const composer = await vi.waitFor(() => {
      expect(host.querySelectorAll(".item.agent")).toHaveLength(3);
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    return { ...recorded, composer };
  }

  /** Opens the window on the home of `FOLDER`, where the next chat starts; gives the same. */
  async function openHome() {
    const recorded = slashBridge("home");
    await act(async () => root.render(<App />));
    const composer = await vi.waitFor(() => {
      expect(host.querySelector(".work-empty")?.textContent).toContain(FOLDER);
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    return { ...recorded, composer };
  }

  /** Puts `text` in a text field as typing does, the caret after it, so React sees the change. */
  function typed(field: HTMLTextAreaElement | HTMLInputElement, text: string) {
    return act(async () => {
      const prototype = field instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(field, text);
      if (field instanceof HTMLTextAreaElement) field.setSelectionRange(text.length, text.length);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  /** Presses a key in `field`. */
  function pressed(field: HTMLElement, key: string) {
    return act(async () => { field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
  }

  /** Types `/<name>` in the composer and presses Enter: the composer's `/` menu offers the command, and Enter runs it. */
  async function command(composer: HTMLTextAreaElement, name: string) {
    await typed(composer, `/${name}`);
    await pressed(composer, "Enter");
  }

  /** The machine's clipboard, which a page only borrows: `written` takes each copy, and `restore` puts back what was there. */
  function clipboard() {
    const written: string[] = [];
    const had = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => { written.push(text); } } });
    return {
      written,
      restore: () => {
        if (had) Object.defineProperty(navigator, "clipboard", had);
        else Reflect.deleteProperty(navigator, "clipboard");
      },
    };
  }

  it("/copy puts the last answer on the clipboard (#3329)", async () => {
    const { composer, requests } = await openChat();
    const machine = clipboard();
    try {
      await command(composer, "copy");
      await vi.waitFor(() => expect(machine.written).toEqual([LAST_ANSWER]));
    } finally {
      machine.restore();
    }
    // A command is not a message: nothing was said in the chat, and the composer is empty again.
    expect(requests.filter((request) => request.method === "turn/start")).toEqual([]);
    expect(host.querySelectorAll(".item.user")).toHaveLength(2);
    expect(composer.value).toBe("");
  });

  it("/resume opens the search over the chats, and finds the earlier one (#3334)", async () => {
    const { composer } = await openChat();
    const frame = host.querySelector<HTMLElement>(".work.view-work")!;
    expect(frame.classList.contains("drawer-open")).toBe(false);
    expect(host.querySelector(".palette")).toBeNull();
    await command(composer, "resume");
    const search = await vi.waitFor(() => {
      const found = host.querySelector<HTMLInputElement>('.palette input[aria-label="Search chats"]');
      expect(found).not.toBeNull();
      return found!;
    });
    // The list of the chats is drawn open beside the chat, and the search holds both of them.
    expect(frame.classList.contains("drawer-open")).toBe(true);
    const palette = host.querySelector<HTMLElement>(".palette")!;
    expect(palette.textContent).toContain(CHAT.name);
    expect(palette.textContent).toContain(EARLIER.name);
    // A word of its title is enough to find the earlier chat.
    await typed(search, "mend");
    expect([...palette.querySelectorAll(".palette-title")].map((title) => title.textContent)).toEqual([EARLIER.name]);
  });

  it("/side starts a side chat beside this one, and adds nothing to it (#3341)", async () => {
    const { composer, requests } = await openChat();
    await command(composer, "side");
    const pane = await vi.waitFor(() => {
      const found = host.querySelector<HTMLElement>("aside.side-chat");
      expect(found).not.toBeNull();
      return found!;
    });
    // Asked of the server: a chat of its own, never kept, in this one's folder, which may read and never waits for an approval.
    expect(requests.filter((request) => request.method === "thread/start").map((request) => request.params)).toEqual([
      { cwd: FOLDER, model: "test-model", ephemeral: true, sandbox: "read-only", approvalPolicy: "never" },
    ]);
    expect(pane.querySelector(".side-chat-of")?.textContent).toBe(CHAT.name);
    expect(pane.querySelector(".side-chat-note")?.textContent).toContain("carries this chat's recap, its 5 latest messages");
    // This chat is as it was, and still the one in front: nothing was said in it.
    expect(requests.filter((request) => request.method === "turn/start")).toEqual([]);
    expect(host.querySelectorAll(".item.user")).toHaveLength(2);
    expect(host.querySelectorAll(".item.agent")).toHaveLength(3);
  });

  it("/pet shows the pet, and a second /pet hides it again (#3343)", async () => {
    const { composer, sent } = await openChat();
    /** What the window has asked the main process to store for the pet, in order. */
    const pet = () => sent.filter((message) => message.type === "prefs/write" && message.values?.petShown !== undefined).map((message) => message.values?.petShown);
    expect(pet()).toEqual([]);
    await command(composer, "pet");
    await vi.waitFor(() => expect(pet()).toEqual([true]));
    await command(composer, "pet");
    await vi.waitFor(() => expect(pet()).toEqual([true, false]));
  });

  it("/project offers the projects, and the next chat starts in the one chosen (#3348)", async () => {
    const { composer, requests } = await openHome();
    await command(composer, "project");
    const picker = await vi.waitFor(() => {
      const found = host.querySelector<HTMLElement>(".command-menu");
      expect(found).not.toBeNull();
      return found!;
    });
    // The projects and nothing else, each by its folder.
    const offered = [...picker.querySelectorAll("li[role=option]")].map((option) => ({
      kind: option.querySelector(".kind")?.className,
      label: option.querySelector(".command-label")?.textContent,
      detail: option.querySelector(".command-detail")?.textContent,
    }));
    expect(offered.sort((a, b) => (a.label ?? "").localeCompare(b.label ?? ""))).toEqual([
      { kind: "kind project", label: "archive", detail: OTHER_FOLDER },
      { kind: "kind project", label: "project", detail: FOLDER },
    ]);
    // Choose the other project: the picker closes, and the home names it as where the next chat starts.
    const search = picker.querySelector<HTMLInputElement>("input")!;
    await typed(search, "archive");
    expect([...picker.querySelectorAll(".command-label")].map((label) => label.textContent)).toEqual(["archive"]);
    await pressed(search, "Enter");
    expect(host.querySelector(".command-menu")).toBeNull();
    expect(host.querySelector(".work-empty")?.textContent).toContain(OTHER_FOLDER);
    expect(host.querySelector(".work-empty")?.textContent).not.toContain(FOLDER);
    // The next chat starts there.
    await typed(host.querySelector<HTMLTextAreaElement>(".composer textarea")!, "Where is the archive read?");
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(requests.filter((request) => request.method === "turn/start")).toHaveLength(1));
    expect(requests.filter((request) => request.method === "thread/start").map((request) => request.params.cwd)).toEqual([OTHER_FOLDER]);
  });
});
