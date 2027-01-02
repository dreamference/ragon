// @vitest-environment happy-dom
// Shortcuts for chats in the whole window (test gaps #3621, #3622, #3623, #3624, #3625): the keys a user
// presses, as the window's own listener reads them (App.tsx `keys.current`), and what each one does,
// taken from the requests that leave the window, from the clipboard and from what the window shows.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";
import { LANGUAGE_KEY } from "./i18n";
import { macKeys, setMacKeys } from "./keymap";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
/** What the window asks its main process; `work/send` carries a request to the app-server behind it. */
type Message = { type: string; message?: Request; values?: Record<string, unknown>; id?: unknown };

/** Folders the main process and the app-server name. */
const HOME = "/home/me";
const FOLDER = "/work/project";
/** The file the app-server keeps a chat in (`thread.path`). */
const PATH = "/home/me/.ragon/sessions/2026/12/chat-1.jsonl";

/** A question in Ask: `n` is its place among the recent ones, the first the one used last. */
const question = (n: number, extra: Record<string, unknown> = {}) => ({
  id: `t${n}`, preview: `Chat ${n}`, cwd: `/scratch/ask/q-${n}`, createdAt: 1, updatedAt: 100 - n, name: `Chat ${n}`, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode", ...extra,
});
const CHATS = [1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => question(n, n === 1 ? { path: PATH } : {}));
/** The sidebar with Chat 9 pinned: the pinned chat, then the rest, the newest first. */
const SIDEBAR = ["t9", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8"];
/** The six chats used most recently: the sidebar's pinned chat is nowhere special here. */
const RECENT = ["t1", "t2", "t3", "t4", "t5", "t6"];

/** The main process and, behind `work/send`, the app-server, which answers every request at once. */
function fakeBridge(pinned: string[], more: Record<string, unknown> = {}, prefs: Record<string, unknown> = {}) {
  const requests: Request[] = [];
  const asked: Message[] = [];
  /** What `thread/read` answers for each chat; a test adds what a chat holds. */
  const threads: Record<string, ReturnType<typeof question>> = {};
  for (const chat of CHATS) threads[chat.id] = chat;
  const answers: Record<string, unknown> = {
    "thread/list": { data: CHATS, nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
    ...more,
  };
  const say = (id: number, result: unknown) =>
    window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id, result } } }));
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      if (message.type === "work/send") {
        const request = message.message as Request | undefined;
        if (!request || request.id === undefined || !request.method) return undefined;
        requests.push(request);
        const read = request.method === "thread/read" || request.method === "thread/resume";
        const answer = answers[request.method];
        const result = read ? { thread: threads[String(request.params.threadId)] }
          : typeof answer === "function" ? (answer as (request: Request) => unknown)(request) : answer;
        void Promise.resolve(result).then((value) => say(request.id, value ?? {}));
        return undefined;
      }
      asked.push(message);
      switch (message.type) {
        case "account/state": return ACCOUNT_FREE_NODE;
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: FOLDER, thread: null };
        // No summaries: three seconds after start the window reads an old chat for one, which on a
        // busy machine falls in the middle of a test as a chat "opened" (tracker #4247).
        case "prefs/read": return { welcomed: true, pinnedThreads: pinned, summarizeThreads: false, ...prefs };
        case "prefs/write": return message.values;
        case "app/home": return HOME;
        case "env/list": return { found: [], problems: [] };
        case "night/list": return { tasks: [], reports: [] };
        case "night/status": return { timer: "off", window: null };
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
  const of = (method: string) => requests.filter((request) => request.method === method);
  return {
    of,
    threads,
    /** The ids of the chats the window asked to read: what going to a chat sends. */
    opened: () => of("thread/read").map((request) => request.params.threadId),
    /** What the window saved for one preference, each time it saved it, in order. */
    saved: (key: string) => asked.filter((message) => message.type === "prefs/write" && message.values && key in message.values).map((message) => message.values?.[key]),
    /** What the window asked its main process of one kind. */
    asked: (type: string) => asked.filter((message) => message.type === type),
    sent: () => asked,
  };
}

let host: HTMLDivElement;
let root: Root;
/** What the window copied, in order. */
const copied: string[] = [];
let clipboard: PropertyDescriptor | undefined;

beforeEach(() => {
  localStorage.clear();
  // The window also asks its origin for things a desktop app serves itself; none of them matter here.
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  // The once-only read of the host happened under `vi.hoisted` above; `bridge.host()` is asked again while
  // the app runs (a temporary chat is the app's only), and afterEach takes the type away, so every test
  // puts it back before rendering.
  window.ragonWindowType = "electron";
  // Copying goes to the page's clipboard, to no one else: here it is a list of what was copied.
  clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  copied.length = 0;
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => { copied.push(text); } } });
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  // A standalone chat moves the window to Work's address (`#work`); Ask's own is put back.
  if (window.location.hash) window.location.hash = "";
  delete window.electronBridge;
  delete window.ragonWindowType;
  if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
  else delete (navigator as { clipboard?: unknown }).clipboard;
  vi.unstubAllGlobals();
});

/** Opens the window in Ask, or in Work, and waits until it is up. */
async function start({ pinned = ["t9"], work = false, answers = {}, prefs = {} }: { pinned?: string[]; work?: boolean; answers?: Record<string, unknown>; prefs?: Record<string, unknown> } = {}) {
  window.location.hash = work ? "#work" : "";
  const server = fakeBridge(pinned, answers, prefs);
  await act(async () => root.render(<App />));
  // The window is up when Work has its composer, or when Ask's sidebar lists every chat.
  if (work) await vi.waitFor(() => expect(host.querySelector(".work.view-work .composer textarea")).not.toBeNull(), { timeout: 5000 });
  else await vi.waitFor(() => expect(host.querySelectorAll(".work.view-ask .sidebar .thread-row")).toHaveLength(CHATS.length), { timeout: 5000 });
  return server;
}

const row = (id: string) => host.querySelector<HTMLElement>(`.thread-row[data-thread-id="${id}"]`);
const shown = () => host.querySelector(".thread-row.selected")?.getAttribute("data-thread-id") ?? null;
/** Opens a chat the way a click on its row does. */
async function open(id: string) {
  await act(async () => row(id)!.querySelector<HTMLButtonElement>("button.thread")!.click());
  await vi.waitFor(() => expect(shown()).toBe(id));
}

/**
 * The key a user presses: it goes to the field the page has focused, as in a browser, when there is one,
 * and from there up to the window's own listener (`App.tsx` `keys.current`). A browser names Shift+; as
 * ":" and Shift+[ as "{" (`keymap.ts` reads both spellings).
 */
async function press(key: string, modifiers: { ctrl?: boolean; alt?: boolean; shift?: boolean } = {}): Promise<void> {
  const focused = document.activeElement;
  const target = focused && document.body.contains(focused) ? focused : document.body;
  const event = new window.KeyboardEvent("keydown", {
    key, ctrlKey: Boolean(modifiers.ctrl), altKey: Boolean(modifiers.alt), shiftKey: Boolean(modifiers.shift), bubbles: true, cancelable: true,
  });
  await act(async () => { target.dispatchEvent(event); });
}

/** Sets an input the way typing does, so React sees the change. */
function type(input: HTMLInputElement, text: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("go to chat 1-9 (#3625)", () => {
  it("reads no chat by itself, however long the window has been up (#4247)", async () => {
    const server = await start();
    await act(async () => { await new Promise((done) => setTimeout(done, 3_500)); });
    expect(server.opened()).toEqual([]);
  }, 20_000);

  it("opens with Alt+1 to Alt+9 the chat at that place in the sidebar, the pinned chat first", async () => {
    const server = await start();
    for (const [place, id] of SIDEBAR.entries()) {
      await press(String(place + 1), { alt: true });
      await vi.waitFor(() => expect(server.opened()).toEqual(SIDEBAR.slice(0, place + 1)));
      expect(shown()).toBe(id);
    }
  }, 20_000);
});

/** Option and a digit on a Mac's ABC layout, in `target`: the event names the symbol it types and the digit's key. */
async function pressOption(digit: number, target: Element): Promise<KeyboardEvent> {
  const event = new window.KeyboardEvent("keydown", {
    key: "¡™£¢∞§¶•ª"[digit - 1], code: `Digit${digit}`, altKey: true, bubbles: true, cancelable: true,
  });
  await act(async () => { target.dispatchEvent(event); });
  return event;
}

describe("go to chat 1-9 with a Mac's ABC layout (#5774)", () => {
  let before = false;
  beforeEach(() => { before = macKeys(); setMacKeys(true); });
  afterEach(() => setMacKeys(before));

  it("#5774 leaves the symbol Option+digit types to the field it is typed in", async () => {
    const server = await start();
    const composer = host.querySelector<HTMLTextAreaElement>(".composer-card textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(composer, "It costs ");
      composer.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // A search or rename field, and the text area a terminal reads its keys from.
    const field = host.appendChild(document.createElement("input"));
    const terminal = host.appendChild(document.createElement("textarea"));
    for (const target of [composer, field, terminal]) {
      target.focus();
      for (let digit = 1; digit <= 9; digit++) {
        expect((await pressOption(digit, target)).defaultPrevented, `${target.tagName} Option+${digit}`).toBe(false);
      }
    }
    expect(server.opened()).toEqual([]);
    expect(shown()).toBeNull();
    expect(composer.value).toBe("It costs ");
  }, 20_000);

  it("#5774 goes to the chat with Option+digit outside a field and from the empty composer", async () => {
    const server = await start();
    expect((await pressOption(3, document.body)).defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(server.opened()).toEqual(SIDEBAR.slice(2, 3)));
    expect(shown()).toBe(SIDEBAR[2]);
    const composer = host.querySelector<HTMLTextAreaElement>(".composer-card textarea")!;
    expect(composer.value).toBe("");
    expect((await pressOption(4, composer)).defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(shown()).toBe(SIDEBAR[3]));
  }, 20_000);

  /** Starts with the user's own keys and a composer that holds text, which has the focus. */
  async function startTyping(keyOverrides: Record<string, string[]>) {
    const server = await start({ prefs: { keyOverrides } });
    const composer = host.querySelector<HTMLTextAreaElement>(".composer-card textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(composer, "It costs ");
      composer.dispatchEvent(new Event("input", { bubbles: true }));
    });
    composer.focus();
    return { server, composer };
  }
  const picker = () => host.querySelector(".model-menu");

  it("#5774 leaves the symbol to the field when the user gave Option+3 to the model picker", async () => {
    const { server, composer } = await startTyping({ goToChat3: [], modelPicker: ["Alt+3"] });
    expect((await pressOption(3, composer)).defaultPrevented).toBe(false);
    expect(picker()).toBeNull();
    expect(composer.value).toBe("It costs ");
    expect(server.opened()).toEqual([]);
    // The user's keys are in effect: a layout that reports the digit itself opens the picker.
    composer.blur();
    await press("3", { alt: true });
    expect(picker()).not.toBeNull();
    expect(server.opened()).toEqual([]);
  }, 20_000);

  async function pressOptionM(target: Element) {
    const event = new window.KeyboardEvent("keydown", {
      key: "µ", code: "KeyM", altKey: true, bubbles: true, cancelable: true,
    });
    await act(async () => { target.dispatchEvent(event); });
    return event;
  }

  it("#7272 opens recent models with Option+M outside a field", async () => {
    await start();
    expect((await pressOptionM(document.body)).defaultPrevented).toBe(true);
    expect(picker()).not.toBeNull();
  }, 20_000);

  it.each([
    ["Option+L", "¬", "KeyL", false],
    ["Option+Shift+1", "⁄", "Digit1", true],
    ["Option+Shift+2", "€", "Digit2", true],
  ])("#7272 takes %s outside a field", async (_name, key, code, shiftKey) => {
    await start();
    const event = new window.KeyboardEvent("keydown", { key, code, shiftKey, altKey: true, bubbles: true, cancelable: true });
    await act(async () => { document.body.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  }, 20_000);

  it("#7272 leaves Option+M to the composer even when empty", async () => {
    await start();
    const composer = host.querySelector<HTMLTextAreaElement>(".composer-card textarea")!;
    composer.focus();
    expect((await pressOptionM(composer)).defaultPrevented).toBe(false);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(composer, "Type a symbol ");
      composer.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect((await pressOptionM(composer)).defaultPrevented).toBe(false);
    expect(picker()).toBeNull();
  }, 20_000);

  it("#5774 opens the model picker from a field with a binding that names the symbol", async () => {
    const { server, composer } = await startTyping({ modelPicker: ["Alt+£"] });
    expect((await pressOption(3, composer)).defaultPrevented).toBe(true);
    expect(picker()).not.toBeNull();
    expect(server.opened()).toEqual([]);
  }, 20_000);
});

describe("go to recent chat 1-6 (#3624)", () => {
  it("opens with Ctrl+Alt+1 to Ctrl+Alt+6 the n-th chat used last, wherever the sidebar has it", async () => {
    const server = await start();
    // Alt+2 goes to the second chat in the sidebar, Chat 1; Ctrl+Alt+2 to the second used last, Chat 2.
    for (const [place, id] of RECENT.entries()) {
      await press(String(place + 1), { ctrl: true, alt: true });
      await vi.waitFor(() => expect(server.opened()).toEqual(RECENT.slice(0, place + 1)));
      expect(shown()).toBe(id);
    }
  }, 20_000);
});

describe("go to the previous and the next chat (#3623)", () => {
  it("goes one chat up the sidebar with Ctrl+Shift+[, Ctrl+Shift+Tab and Ctrl+PageUp, around the top", async () => {
    const server = await start();
    await open("t1");
    await press("{", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t1", "t9"]));
    await press("Tab", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t1", "t9", "t8"]));
    await press("PageUp", { ctrl: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t1", "t9", "t8", "t7"]));
    expect(shown()).toBe("t7");
  }, 20_000);

  it("goes one chat down the sidebar with Ctrl+Shift+], Ctrl+Tab and Ctrl+PageDown, around the bottom", async () => {
    const server = await start();
    await open("t8");
    await press("}", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t8", "t9"]));
    await press("Tab", { ctrl: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t8", "t9", "t1"]));
    await press("PageDown", { ctrl: true });
    await vi.waitFor(() => expect(server.opened()).toEqual(["t8", "t9", "t1", "t2"]));
    expect(shown()).toBe("t2");
  }, 20_000);
});

describe("chat actions (#3621)", () => {
  it("starts a temporary chat with Ctrl+Shift+N: a new question in Ask that is not kept", async () => {
    await start({ work: true });
    await press("n", { ctrl: true, shift: true });
    expect(host.querySelector(".work.view-ask")).not.toBeNull();
    expect(host.querySelector("main.thread-pane.home.incognito")).not.toBeNull();
    expect(host.querySelector("main.thread-pane .incognito-banner")?.textContent).toContain("This question is not saved");
    expect(host.querySelector("main.thread-pane header.bar .title")?.textContent).toBe("New incognito question");
  }, 20_000);

  it("opens the quick chat with Ctrl+Alt+N: a new question in Ask, kept like any other", async () => {
    await start({ work: true });
    await press("n", { ctrl: true, alt: true });
    expect(host.querySelector(".work.view-ask")).not.toBeNull();
    expect(host.querySelector("main.thread-pane.home")).not.toBeNull();
    expect(host.querySelector("main.thread-pane.incognito")).toBeNull();
    expect(host.querySelector(".incognito-banner")).toBeNull();
  }, 20_000);

  it("starts a standalone chat with Ctrl+Alt+O: a new chat in Work, in the home folder", async () => {
    const server = await start();
    await press("o", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(host.querySelector(".work.view-work .work-empty p")?.textContent).toBe(HOME));
    expect(server.asked("app/home")).toHaveLength(1);
  }, 20_000);

  /** Says `text` in the composer and presses Enter, as a user does. */
  async function say(text: string) {
    const box = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, text);
      box.setSelectionRange(text.length, text.length);
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => { box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
  }
  const answersFor = (thread: ReturnType<typeof question>) => ({
    "thread/start": { thread },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
  });

  it("#6168 explains how to enable document creation in a read-only Windows Ask question", async () => {
    const thread = question(20);
    const server = await start({ answers: {
      ...answersFor(thread),
      initialize: { platformOs: "windows" },
      "thread/start": { thread, sandbox: { type: "readOnly", networkAccess: false } },
    } });
    await say("Make an inventory document");
    await vi.waitFor(() => expect(server.of("turn/start")).toHaveLength(1));
    expect(host.querySelector(".toast.notice")?.textContent)
      .toContain("Run ragon sandbox setup --elevated in PowerShell");
  });

  it("starts the thread of a Ctrl+Shift+N question as one that is not kept (#3621)", async () => {
    const server = await start({ work: true, answers: answersFor(question(20, { ephemeral: true })) });
    await press("n", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(host.querySelector("main.thread-pane.home.incognito")).not.toBeNull());
    await say("do not keep this");
    await vi.waitFor(() => expect(server.of("thread/start")).toHaveLength(1));
    expect(server.of("thread/start")[0].params).toMatchObject({ ephemeral: true });
    await vi.waitFor(() => expect(server.asked("ask/incognito")).toHaveLength(1));
  }, 20_000);

  it.each([
    // What the main process sends the window in front for File > New Temporary Chat (menuTemplate in electron/src/shell.ts).
    ["the menu's New Temporary Chat", true, async () => { await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "command", payload: "temporaryChat" } })); }); }],
    ["the button beside New question", false, async () => { await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Ask without keeping the chat"]')!.click()); }],
  ] as const)("keeps nothing of a question started with %s (#3138)", async (_name, work, begin) => {
    const kept = { ...question(20, { ephemeral: true }), id: "secret-1" };
    const server = await start({ work, answers: answersFor(kept) });
    if (!work) await open("t1");
    await begin();
    await vi.waitFor(() => expect(host.querySelector("main.thread-pane.home.incognito .incognito-banner")).not.toBeNull());
    await say("do not keep this");
    await vi.waitFor(() => expect(server.of("turn/start")).toHaveLength(1));
    expect(server.of("thread/start").map((request) => request.params.ephemeral)).toEqual([true]);
    expect(server.asked("ask/incognito")).toEqual([{ type: "ask/incognito", thread: "secret-1" }]);
    expect(server.of("turn/start")[0].params).toMatchObject({ threadId: "secret-1", input: [{ type: "text", text: "do not keep this" }] });
  }, 20_000);

  it("reuses Work project membership while an answer streams (bug #5781)", async () => {
    const projects = Array.from({ length: 24 }, (_, position) => ({
      id: `project-${position}`, name: `Group ${position}`, position, metadata: {}, roots: [{ path: FOLDER }],
    }));
    let reads = 0;
    const quiet = question(21, { cwd: FOLDER });
    Object.defineProperty(quiet, "projectId", {
      enumerable: true,
      get: () => { reads += 1; return "project-0"; },
    });
    const running = question(20, { cwd: FOLDER, projectId: "project-1", turns: [{
      id: "turn", status: "inProgress", items: [{ type: "agentMessage", id: "reply", text: "Streaming" }],
    }] });
    const server = await start({ work: true, answers: {
      "project/list": { data: projects },
      "thread/list": { data: [running, quiet], nextCursor: null },
    } });
    server.threads.t20 = running;
    await vi.waitFor(() => expect(host.querySelectorAll(".sidebar .server-project")).toHaveLength(projects.length));
    const projectRows = (name: string) => host.querySelector(`button[aria-label="Project ${name}"]`)?.closest(".server-project");
    expect(projectRows("Group 0")?.querySelector('[data-thread-id="t21"]')).toBeTruthy();
    await open("t20");
    await vi.waitFor(() => expect(host.querySelector(".item.agent")?.textContent).toContain("Streaming"));
    const notify = async (method: string, params: Record<string, unknown>) => {
      await act(async () => window.dispatchEvent(new MessageEvent("message", {
        data: { channel: "work://message", payload: { method, params } },
      })));
    };
    reads = 0;
    await notify("item/agentMessage/delta", { threadId: "t20", turnId: "turn", itemId: "reply", delta: " reply" });
    expect(host.querySelector(".item.agent")?.textContent).toContain("Streaming reply");
    // The folder-only filter may inspect this row once; named projects must reuse their membership.
    expect(reads).toBeLessThanOrEqual(2);
    await notify("thread/project/updated", { threadId: "t21", projectId: "project-1" });
    expect(projectRows("Group 0")?.querySelector('[data-thread-id="t21"]')).toBeNull();
    expect(projectRows("Group 1")?.querySelector('[data-thread-id="t21"]')).toBeTruthy();
  }, 20_000);

  it("starts Ctrl+Alt+O's chat in the home folder and no project, from a project's new chat (bug #3845)", async () => {
    const project = { id: "project-1", name: "Retry", position: 0, metadata: {}, sources: [{ type: "localDirectory", path: FOLDER }], roots: [{ path: FOLDER }] };
    const server = await start({ work: true, answers: { "project/list": { data: [project] }, ...answersFor(question(20, { cwd: HOME })) } });
    const inProject = await vi.waitFor(() => {
      const found = host.querySelector<HTMLButtonElement>('button[aria-label="Project Retry"]');
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => { inProject.click(); });
    await act(async () => { host.querySelector<HTMLButtonElement>('.menu[aria-label="Project Retry"] button')!.click(); });
    await press("o", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(host.querySelector(".work.view-work .work-empty p")?.textContent).toBe(HOME));
    await say("where does this go?");
    await vi.waitFor(() => expect(server.of("thread/start")).toHaveLength(1));
    expect(server.of("thread/start")[0].params).toMatchObject({ cwd: HOME });
    expect(server.of("thread/start")[0].params).not.toHaveProperty("projectId");
  }, 20_000);

  it("Always allow in the preview tab saves the site's rule before it loads the page again (#3520)", async () => {
    vi.stubGlobal("ResizeObserver", class { observe = vi.fn(); unobserve = vi.fn(); disconnect = vi.fn(); });
    const server = await start({ work: true });
    await press("b", { ctrl: true, shift: true });
    const address = await vi.waitFor(() => {
      const found = host.querySelector<HTMLInputElement>('input[aria-label="Address"]');
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(address, "https://example.com/docs");
      address.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => { address.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    const tab = await vi.waitFor(() => {
      expect(server.asked("preview/open")).toHaveLength(1);
      return String(server.asked("preview/open")[0].id);
    });
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", { data: { channel: "preview://event", payload: { id: tab, kind: "ask", site: "example.com", reason: "The site is on the internet." } } }));
    });
    const always = Array.from(host.querySelectorAll<HTMLButtonElement>(".preview-ask button")).find((entry) => entry.textContent === "Always allow");
    await act(async () => { always!.click(); });
    await vi.waitFor(() => expect(server.saved("previewSites")).toEqual([{ "example.com": "allow" }]));
    await vi.waitFor(() => expect(server.asked("preview/reload")).toHaveLength(1));
    const order = server.sent();
    const savedAt = order.findIndex((message) => message.type === "prefs/write" && !!message.values && "previewSites" in message.values);
    expect(savedAt).toBeLessThan(order.findIndex((message) => message.type === "preview/reload"));
  }, 20_000);

  it("archives the chat in front with Ctrl+Shift+A, and only that chat", async () => {
    const server = await start({ pinned: [] });
    await open("t1");
    await press("a", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(server.of("thread/archive").map((request) => request.params)).toEqual([{ threadId: "t1" }]));
    await vi.waitFor(() => expect(row("t1")).toBeNull());
    expect(host.querySelectorAll(".sidebar .thread-row")).toHaveLength(CHATS.length - 1);
    expect(host.querySelector(".thread-row.selected")).toBeNull();
  }, 20_000);

  it("marks the chat in front unread with Ctrl+Shift+U, and leaves it", async () => {
    const server = await start({ pinned: [] });
    await open("t1");
    await press("u", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(server.saved("unreadThreads")).toEqual([["t1"]]));
    expect(row("t1")?.className).toContain("unread");
    expect(row("t1")?.querySelector(".unread-dot")).not.toBeNull();
    expect(host.querySelector(".thread-row.selected")).toBeNull();
  }, 20_000);

  it("pins the chat in front with Ctrl+Alt+P, and unpins it with the same key", async () => {
    const server = await start({ pinned: [] });
    await open("t1");
    await press("p", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(server.saved("pinnedThreads")).toEqual([["t1"]]));
    expect(row("t1")?.querySelector('button[aria-label="Unpin"]')).not.toBeNull();
    await press("p", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(server.saved("pinnedThreads")).toEqual([["t1"], []]));
    expect(row("t1")?.querySelector('button[aria-label="Pin"]')).not.toBeNull();
  }, 20_000);
});

describe("copy (#3622)", () => {
  it("copies the folder of the chat in front with Ctrl+Shift+C", async () => {
    await start();
    await open("t1");
    await press("c", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(copied).toEqual(["/scratch/ask/q-1"]));
  }, 20_000);

  it("copies a link to the chat in front with Ctrl+Alt+L, and says so", async () => {
    await start();
    await open("t1");
    await press("l", { ctrl: true, alt: true });
    await vi.waitFor(() => expect(copied).toEqual(["ragon://threads/t1"]));
    await vi.waitFor(() => expect([...host.querySelectorAll(".toasts .toast")].map((toast) => toast.textContent)).toContain("Copied a link to the chat."));
  }, 20_000);

  it("copies the path of the file the chat in front is kept in with Ctrl+Alt+Shift+C", async () => {
    await start();
    await open("t1");
    await press("c", { ctrl: true, alt: true, shift: true });
    await vi.waitFor(() => expect(copied).toEqual([PATH]));
  }, 20_000);

  it("#6152 shows the unreadable attachment warning in Ask", async () => {
    await start();
    await open("t1");
    const message = 'Could not read attached image "broken.png". The answer will not use it.';
    await act(async () => window.dispatchEvent(new MessageEvent("message", {
      data: { channel: "work://message", payload: { method: "warning", params: { threadId: "t1", message } } },
    })));
    expect(host.querySelector(".toast.notice")?.textContent).toBe(message);
  });

  it("#6453 explains why an Ask answer cannot open a file outside the question folder", async () => {
    const server = await start();
    const text = "See `/outside/report.pdf`.";
    server.threads.t1 = question(1, { turns: [{
      id: "turn-1", status: "completed", error: null, items: [{ type: "agentMessage", id: "a1", text }],
    }] });
    await open("t1");
    const chip = host.querySelector<HTMLElement>('[data-file="/outside/report.pdf"]');
    expect(chip).not.toBeNull();
    await act(async () => chip!.click());
    expect(host.querySelector(".toast.notice")?.textContent)
      .toBe("Ask can only open files in this question’s folder.");
  });

  it("copies the last code block of the chat in front with Ctrl+Shift+;", async () => {
    const server = await start({ pinned: [] });
    const text = "First:\n\n```sh\nnpm ci\n```\n\nThen:\n\n```sh\nnpm test\n```";
    server.threads.t1 = question(1, { path: PATH, turns: [{ id: "turn-1", status: "completed", error: null, items: [{ type: "agentMessage", id: "a1", text }] }] });
    await open("t1");
    await vi.waitFor(() => expect(host.querySelectorAll(".thread-pane .turns pre")).toHaveLength(2));
    await press(":", { ctrl: true, shift: true });
    await vi.waitFor(() => expect(copied).toHaveLength(1));
    // The last block, as plain text: its one line, ended by the break the page gives it at most (the
    // first block, `npm ci`, is not what was taken).
    expect(copied[0]).toMatch(/^npm test\n?$/);
  }, 20_000);
});

describe("find and search chats (#3623)", () => {

  it("chat search uses the selected Desktop language (bug #5872)", async () => {
    localStorage.setItem(LANGUAGE_KEY, "de");
    await start({ pinned: [], answers: {
      "config/read": { config: { features: { desktop_languages: true } } },
      "thread/list": { data: [question(1, { name: "日本語のメモ" }), ...CHATS.slice(1)], nextCursor: null },
    } });
    const opener = await vi.waitFor(() => {
      const button = host.querySelector<HTMLButtonElement>('.sidebar-header button[aria-label="Suchen"]');
      expect(button).not.toBeNull();
      return button!;
    });
    await act(async () => opener.click());
    const palette = host.querySelector(".palette")!;
    const input = palette.querySelector("input")!;
    await act(async () => type(input, "メモ"));
    expect(palette.querySelector(".palette-title")?.textContent).toBe("日本語のメモ");
    await act(async () => type(input, "no-matching-chat"));
    expect(input.placeholder).toBe("Unterhaltungen durchsuchen");
    expect(input.getAttribute("aria-label")).toBe("Unterhaltungen durchsuchen");
    expect(palette.querySelector(".empty")?.textContent).toBe("Keine Treffer.");
  }, 20_000);

  it("opens the search over the chats from the sidebar's search button, each chat with its Alt+number", async () => {
    await start();
    const search = host.querySelector<HTMLButtonElement>('.sidebar-header button[aria-label="Search"]');
    expect(search).not.toBeNull();
    await act(async () => search!.click());
    expect(host.querySelector('input[aria-label="Search chats"]')).not.toBeNull();
    const first = host.querySelector('.palette-list [role="option"]');
    expect(first?.textContent).toContain("Chat 9");
    expect(first?.querySelector("kbd")?.textContent).toBe("Alt+1");
  }, 20_000);

  /** Opens the search and types `text`; answers with the chats it lists. */
  async function search(text: string): Promise<() => HTMLElement[]> {
    await act(async () => host.querySelector<HTMLButtonElement>('.sidebar-header button[aria-label="Search"]')!.click());
    await act(async () => type(host.querySelector<HTMLInputElement>('input[aria-label="Search chats"]')!, text));
    const list = host.querySelector('.palette-list')!;
    return () => {
      const found: HTMLElement[] = [];
      for (let next = list.querySelector("h3")?.textContent === "Chats" ? list.querySelector("h3")!.nextElementSibling : null; next?.matches('[role="option"]'); next = next.nextElementSibling) found.push(next as HTMLElement);
      return found;
    };
  }

  it("bug #6176: shows that older chats are loading before showing an empty search", async () => {
    const older = question(10, { name: "Oldest glasshouse chat" });
    let finishPage!: (page: { data: typeof CHATS; nextCursor: null }) => void;
    const pendingPage = new Promise<{ data: typeof CHATS; nextCursor: null }>((resolve) => { finishPage = resolve; });
    const server = await start({ answers: {
      "thread/list": (request: Request) => request.params.cursor === "older"
        ? pendingPage : { data: CHATS, nextCursor: "older" },
    } });
    await vi.waitFor(() => expect(server.of("thread/list").some((request) => request.params.cursor === "older")).toBe(true));
    const listed = await search("glasshouse");
    expect(listed()).toHaveLength(0);
    expect(host.querySelector(".palette [role=status]")?.textContent).toMatch(/loading/i);
    expect(host.querySelector(".palette .empty")?.textContent).not.toBe("Nothing matches.");

    await act(async () => finishPage({ data: [older], nextCursor: null }));
    await vi.waitFor(() => expect(listed().map((option) => option.querySelector(".palette-title")?.textContent)).toEqual([older.name]));
    expect(host.querySelector(".palette [role=status]")).toBeNull();
    await act(async () => type(host.querySelector<HTMLInputElement>('.palette input')!, "no-such-chat"));
    expect(host.querySelector(".palette .empty")?.textContent).toBe("Nothing matches.");
  }, 20_000);

  it("lists the chats with the words in their title, whatever the case, and opens the one clicked (#3118)", async () => {
    const chats = [question(1, { name: "Bake bread" }), question(2, { name: "Fix the BREADcrumbs" }), question(3, { name: "Paint a wall" })];
    const server = await start({ pinned: [], answers: { "thread/list": { data: [...chats, ...CHATS.slice(3)], nextCursor: null } } });
    const listed = await search("bread");
    expect(listed().map((option) => option.querySelector(".palette-title")?.textContent)).toEqual(["Bake bread", "Fix the BREADcrumbs"]);
    await act(async () => listed()[1].click());
    await vi.waitFor(() => expect(shown()).toBe("t2"));
    expect(server.opened()).toEqual(["t2"]);
    expect(host.querySelector('input[aria-label="Search chats"]')).toBeNull();
  }, 20_000);

  it("lists the question the words were said in, and not a Work chat (#3118, bug #4075)", async () => {
    const work = question(30, { cwd: FOLDER, name: "In Work" });
    const server = await start({ answers: { "thread/search": { data: [{ thread: CHATS[4], snippet: "a ripe pineapple" }, { thread: work, snippet: "pineapple" }], nextCursor: null } } });
    const listed = await search("pineapple");
    await vi.waitFor(() => expect(server.of("thread/search").map((request) => request.params.searchTerm)).toEqual(["pineapple"]), { timeout: 2000 });
    await vi.waitFor(() => expect(listed().map((option) => option.querySelector(".palette-title")?.textContent?.slice(0, 6))).toEqual(["Chat 5"]), { timeout: 2000 });
    await act(async () => listed()[0].click());
    await vi.waitFor(() => expect(shown()).toBe("t5"));
  }, 20_000);

  it("finds an Ask chat past a full page of Work matches (#6544)", async () => {
    const work = Array.from({ length: 50 }, (_, index) => ({
      thread: question(30 + index, { cwd: FOLDER }), snippet: "pineapple",
    }));
    const server = await start({ answers: {
      "thread/search": (request: Request) => request.params.cursor === "older"
        ? { data: [{ thread: CHATS[4], snippet: "a ripe pineapple" }], nextCursor: null }
        : { data: work, nextCursor: "older" },
    } });
    const listed = await search("pineapple");

    await vi.waitFor(() => expect(listed().map((option) => option.querySelector(".palette-title")?.textContent?.slice(0, 6))).toEqual(["Chat 5"]), { timeout: 2000 });
    expect(server.of("thread/search").map(({ params }) => params.cursor)).toEqual([undefined, "older"]);
  }, 20_000);

  it("does not list what is found late for words that are not in the box any more (#4075)", async () => {
    const waiting: Record<string, () => void> = {};
    const server = await start({ pinned: [], answers: { "thread/search": { data: [], nextCursor: null } } });
    const main = window.electronBridge!;
    const send = main.sendMessageFromView.bind(main);
    main.sendMessageFromView = async (raw: unknown) => {
      const request = (raw as { message?: { id?: number; method?: string; params?: { searchTerm?: string } } }).message;
      if (request?.method !== "thread/search") return send(raw);
      const chat = request.params!.searchTerm === "pineapple" ? CHATS[4] : CHATS[5];
      waiting[request.params!.searchTerm!] = () => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result: { data: [{ thread: chat, snippet: "said there" }], nextCursor: null } } } }));
      return null;
    };
    const listed = await search("pineapple");
    const titles = () => listed().map((option) => option.querySelector(".palette-title")?.textContent?.slice(0, 6));
    await vi.waitFor(() => expect(Object.keys(waiting)).toEqual(["pineapple"]), { timeout: 2000 });
    await act(async () => type(host.querySelector<HTMLInputElement>('input[aria-label="Search chats"]')!, "quince"));
    await vi.waitFor(() => expect(Object.keys(waiting)).toEqual(["pineapple", "quince"]), { timeout: 2000 });
    await act(async () => waiting.quince());
    await vi.waitFor(() => expect(titles()).toEqual(["Chat 6"]));
    await act(async () => waiting.pineapple());
    expect(titles()).toEqual(["Chat 6"]);
    expect(server.opened()).toEqual([]);
  }, 20_000);

  it("opens the same search from the command menu's Search chats entry (the shortcut has no key)", async () => {
    await start();
    expect(host.querySelector('input[aria-label="Search chats"]')).toBeNull();
    await press("p", { ctrl: true, shift: true });
    const command = host.querySelector<HTMLInputElement>('input[aria-label="Command"]');
    expect(command).not.toBeNull();
    await act(async () => type(command!, "search chats"));
    const entry = host.querySelector('li[role="option"][aria-selected="true"]');
    expect(entry?.querySelector(".command-label")?.textContent).toBe("Search chats");
    await act(async () => entry!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true })));
    expect(host.querySelector('input[aria-label="Command"]')).toBeNull();
    expect(host.querySelector('input[aria-label="Search chats"]')).not.toBeNull();
  }, 20_000);

  it("finds in the chat with Ctrl+F, then walks the matches with Ctrl+G and back with Shift+F3", async () => {
    const server = await start({ pinned: [] });
    const items = [{ type: "agentMessage", id: "a1", text: "One pineapple, two pineapples: the last pineapple wins." }];
    server.threads.t1 = question(1, { path: PATH, turns: [{ id: "turn-1", status: "completed", error: null, items }] });
    await open("t1");
    await vi.waitFor(() => expect(host.querySelector(".thread-pane .turns")?.textContent).toContain("the last pineapple wins"));
    expect(host.querySelector(".find-bar")).toBeNull();

    await press("f", { ctrl: true });
    const find = host.querySelector<HTMLInputElement>('.find-bar input[aria-label="Find in this chat"]');
    expect(find).not.toBeNull();
    const count = () => host.querySelector(".find-bar .find-count")?.textContent;
    await act(async () => type(find!, "pineapple"));
    await vi.waitFor(() => expect(count()).toBe("1 of 3"));

    await press("g", { ctrl: true });
    expect(count()).toBe("2 of 3");
    await press("g", { ctrl: true });
    expect(count()).toBe("3 of 3");
    await press("g", { ctrl: true });
    expect(count()).toBe("1 of 3");
    await press("F3", { shift: true });
    expect(count()).toBe("3 of 3");
  }, 20_000);
});
