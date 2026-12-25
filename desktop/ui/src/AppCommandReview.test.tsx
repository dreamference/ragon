// @vitest-environment happy-dom
// Command review (tracker #1026): the first Work task after a start, sent from the composer of the whole
// window while the app-server has not yet answered `config/read`, and never with Settings opened.
// Slash commands typed in the composer (test gaps #3329 #3334 #3341 #3343 #3348): /copy, /resume, /side,
// /pet and /project, each run in the desktop app's window up to what it does.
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
