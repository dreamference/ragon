// @vitest-environment happy-dom
// The whole window: <App /> against a fake desktop bridge.
// Chat commands and shortcuts (trackers #3137, #3255, #3261, #3268, #3272) are driven the way a user drives
// them, to what the user sees or the app-server is asked.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { desktopLabel } from "./i18n/desktop";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

const FOLDER = "/scratch/project";
/**
 * What the window remembers between starts for the shortcut tests. The summaries of idle chats are
 * off: they are made through the model, which would start a thread of its own seconds into a test.
 */
const STORED = { welcomed: true, summarizeThreads: false };
/** A chat in Work, as `thread/list` names it: no name yet, so the sidebar shows its preview. */
const chat = (id: string, updatedAt: number, more: Record<string, unknown> = {}) => ({
  id, preview: `about ${id}`, cwd: FOLDER, createdAt: 1, updatedAt, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode", ...more,
});
/** The chat with one finished turn: its question and the answer, as `thread/read` gives it. */
const asked = (thread: ReturnType<typeof chat>, question: string, extra: { type: "localImage"; path: string }[] = []) => ({
  ...thread,
  turns: [{
    id: `${thread.id}-turn`, status: "completed", error: null, durationMs: 1,
    items: [
      { type: "userMessage", id: "q", content: [{ type: "text", text: question, text_elements: [] }, ...extra] },
      { type: "agentMessage", id: "a", text: `Answered in ${thread.id}.` },
    ],
  }],
});

/**
 * The main process and, behind `work/send`, the app-server: it answers every request it reads.
 * `target` and `list` say which folder and which chats the window starts with, `stored` what it
 * remembers, and `answers` replace the stand-in's own: a function is asked once per request.
 */
function fakeBridge({ stallFirstInitialize = false, target = { cwd: null }, list = [], stored = null, answers: extra = {} }: {
  stallFirstInitialize?: boolean;
  target?: { cwd: string | null; thread?: string };
  list?: ReturnType<typeof chat>[];
  stored?: Record<string, unknown> | null;
  answers?: Record<string, unknown>;
} = {}) {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: list, nextCursor: null },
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
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return target;
      if (message.type === "prefs/read") return stored;
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (stallFirstInitialize && request.method === "initialize" && requests.length === 1) return undefined;
        const answer = answers[request.method];
        const result = typeof answer === "function" ? (answer as (asking: Request) => unknown)(request) : answer;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: result ?? {} } },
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
  // A test that opened Work leaves the window on Ask, as the next one expects.
  window.location.hash = "";
});

const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
const sendButton = () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!;
/** The chat in front: the sidebar row that is selected; null when the window is on a new chat. */
const selectedChat = () => host.querySelector(".thread-row.selected")?.getAttribute("data-thread-id") ?? null;
/** What the sidebar calls a chat. */
const chatLabel = (id: string) => host.querySelector(`.thread-row[data-thread-id="${id}"] .thread-label`)?.textContent;
/** The field a chat's row becomes while it is renamed. */
const nameField = () => host.querySelector<HTMLInputElement>('.sidebar input[aria-label="Chat name"]');
/** What the chat in front shows of its questions. */
const questions = () => [...host.querySelectorAll(".thread-pane .turns .item.user")].map((item) => item.textContent);
const methods = (requests: Request[]) => requests.map((request) => request.method);
/** The parameters of every request of one method that left the window. */
const sent = (requests: Request[], method: string) => requests.filter((request) => request.method === method).map((request) => request.params);

/** Types into the composer as a keyboard does: the text, with the caret after its last character. */
async function typeInComposer(text: string): Promise<void> {
  const textarea = composer();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
    textarea.setSelectionRange(text.length, text.length);
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

/** Presses a key as a keyboard does: from the element it lands on, up to the window's own handlers. */
async function press(key: string, target: Element = document.body, modifiers: KeyboardEventInit = {}): Promise<void> {
  await act(async () => { target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifiers })); });
}

/** Opens the window and waits until the app-server has listed its chats. */
async function openWindow(requests: Request[]): Promise<void> {
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(methods(requests)).toContain("thread/list"));
}

describe("chat commands typed into the composer", () => {
  it("starts a new chat for /new: the chat in front is left for an empty one, whose first message starts a thread (#3255)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: { "thread/start": { thread: chat("thread-2", 2) }, "thread/resume": { thread: asked(chat("thread-1", 1), "the first task") } },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));
    await vi.waitFor(() => expect(selectedChat()).toBe("thread-1"));

    await typeInComposer("/new");
    await press("Enter", composer());

    // An empty chat is in front: no chat is selected, the old question is gone and nothing was sent to it.
    await vi.waitFor(() => expect(host.querySelector(".thread-pane .work-empty")).not.toBeNull());
    expect(selectedChat()).toBeNull();
    expect(questions()).toEqual([]);
    await vi.waitFor(() => expect(composer().value).toBe(""));
    expect(sent(requests, "turn/start")).toEqual([]);

    // What is typed now is the first message of another chat.
    await typeInComposer("a question for another chat");
    await act(async () => sendButton().click());
    await vi.waitFor(() => expect(sent(requests, "turn/start")).toHaveLength(1));
    expect(sent(requests, "thread/start").map((params) => params.cwd)).toEqual([FOLDER]);
    expect(sent(requests, "turn/start").map((params) => params.threadId)).toEqual(["thread-2"]);
  });

  it("says a failed copy for /copy when the clipboard refuses (bug #6577)", async () => {
    window.location.hash = "#work";
    const thread = asked(chat("thread-1", 1), "the first task");
    thread.turns[0].items.push({ type: "agentMessage", id: "a1", text: "the answer" } as never);
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: { "thread/resume": { thread } },
    });
    const writeText = vi.fn(async () => { throw new Error("refused"); });
    vi.stubGlobal("navigator", Object.create(window.navigator, { clipboard: { value: { writeText } } }));
    const execCommand = vi.fn(() => false);
    Object.defineProperty(document, "execCommand", { configurable: true, value: execCommand });
    try {
      await openWindow(requests);
      await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));
      await typeInComposer("/copy");
      await press("Enter", composer());
      await vi.waitFor(() => expect(execCommand).toHaveBeenCalledWith("copy"));
      expect(writeText).toHaveBeenCalledWith("the answer");
      await vi.waitFor(() => expect(host.textContent).toContain(desktopLabel("copyFailed", "en")));
    } finally {
      delete (document as { execCommand?: unknown }).execCommand;
    }
  });

  it("asks the app-server to compact the chat in front for /compact, and sends it as no message (#3261)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: { "thread/resume": { thread: asked(chat("thread-1", 1), "the first task") } },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));

    await typeInComposer("/compact");
    await press("Enter", composer());

    await vi.waitFor(() => expect(sent(requests, "thread/compact/start")).toEqual([{ threadId: "thread-1" }]));
    await vi.waitFor(() => expect(composer().value).toBe(""));
    expect(sent(requests, "turn/start")).toEqual([]);
    expect(selectedChat()).toBe("thread-1");
  });

  it("bug #6437: offers Queue instead of Steer during manual compaction", async () => {
    window.location.hash = "#work";
    const threadId = "thread-1";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: threadId }, list: [chat(threadId, 1)],
      stored: { ...STORED, followUp: "steer" },
      answers: { "thread/resume": { thread: asked(chat(threadId, 1), "the first task") } },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));
    await typeInComposer("/compact");
    await press("Enter", composer());
    await vi.waitFor(() => expect(sent(requests, "thread/compact/start")).toEqual([{ threadId }]));

    const turn = { id: "compact-turn", status: "inProgress", items: [], error: null };
    await act(async () => window.dispatchEvent(new MessageEvent("message", {
      data: { channel: "work://message", payload: { method: "turn/started", params: { threadId, turn } } },
    })));
    expect(host.querySelector(".composer .stop")).not.toBeNull();
    await typeInComposer("after the summary");
    expect(host.querySelector(".composer .steer")?.textContent).toBe("Queue");
    expect(host.querySelector(".composer .other-follow-up")).toBeNull();
    await press("Enter", composer());
    await vi.waitFor(() => expect(sent(requests, "thread/queue/add")).toHaveLength(1));
    expect(sent(requests, "turn/steer")).toEqual([]);
  });

  it("asks the app-server to compact nothing for /compact when no chat is in front (#3261)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({ target: { cwd: FOLDER }, stored: STORED });
    await openWindow(requests);
    await vi.waitFor(() => expect(host.querySelector(".thread-pane .work-empty")).not.toBeNull());

    await typeInComposer("/compact");
    await press("Enter", composer());

    // The command ran: it left the composer, and asked nothing.
    await vi.waitFor(() => expect(composer().value).toBe(""));
    expect(sent(requests, "thread/compact/start")).toEqual([]);
    expect(sent(requests, "turn/start")).toEqual([]);
  });

  it("gives the chat in front the name typed after /rename (#3272)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: { "thread/resume": { thread: asked(chat("thread-1", 1), "the first task") } },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));
    await vi.waitFor(() => expect(chatLabel("thread-1")).toBe("about thread-1"));

    await typeInComposer("/rename Retry fix");
    await press("Enter", composer());

    await vi.waitFor(() => expect(sent(requests, "thread/name/set")).toEqual([{ threadId: "thread-1", name: "Retry fix" }]));
    await vi.waitFor(() => expect(chatLabel("thread-1")).toBe("Retry fix"));
    await vi.waitFor(() => expect(composer().value).toBe(""));
    expect(nameField()).toBeNull();
    expect(selectedChat()).toBe("thread-1");
    expect(sent(requests, "turn/start")).toEqual([]);
  });

  it("opens the name of the chat in front for /rename on its own, and names it with what is typed there (#3272)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: { "thread/resume": { thread: asked(chat("thread-1", 1), "the first task") } },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));

    await typeInComposer("/rename");
    await press("Enter", composer());

    // The chat's row becomes its name field, holding what the chat is called so far.
    const field = await vi.waitFor(() => {
      const found = nameField();
      expect(found?.value).toBe("about thread-1");
      return found!;
    });
    await vi.waitFor(() => expect(composer().value).toBe(""));
    expect(sent(requests, "thread/name/set")).toEqual([]);

    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "Retry fix");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Enter", field);

    await vi.waitFor(() => expect(sent(requests, "thread/name/set")).toEqual([{ threadId: "thread-1", name: "Retry fix" }]));
    await vi.waitFor(() => expect(chatLabel("thread-1")).toBe("Retry fix"));
    await vi.waitFor(() => expect(nameField()).toBeNull());
  });

  it("takes the last message back for /edit: a new chat is in front with it in the composer (#3268)", async () => {
    window.location.hash = "#work";
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: "thread-1" }, list: [chat("thread-1", 1)], stored: STORED,
      answers: {
        "thread/resume": { thread: asked(chat("thread-1", 1), "the first task") },
        "thread/fork": { thread: chat("thread-2", 2) },
      },
    });
    await openWindow(requests);
    await vi.waitFor(() => expect(questions()).toEqual(["the first task"]));

    await typeInComposer("/edit");
    await press("Enter", composer());

    // The message is edited in a chat of its own (DESKTOP §16 B39): the chat before that turn, forked.
    await vi.waitFor(() => expect(sent(requests, "thread/fork")).toHaveLength(1));
    expect(sent(requests, "thread/fork")[0]).toMatchObject({ threadId: "thread-1", beforeTurnId: "thread-1-turn" });
    await vi.waitFor(() => expect(selectedChat()).toBe("thread-2"));
    await vi.waitFor(() => expect(composer().value).toBe("the first task"));
    expect(questions()).toEqual([]);
    expect(sent(requests, "turn/start")).toEqual([]);
    expect(sent(requests, "thread/revert")).toEqual([]);
  });

  it("names the image to reattach when editing in a new chat (#6547)", async () => {
    window.location.hash = "#work";
    const original = chat("thread-1", 1);
    const history = asked(original, "describe this", [{ type: "localImage", path: `${FOLDER}/diagram.png` }]);
    const requests = fakeBridge({
      target: { cwd: FOLDER, thread: original.id }, list: [original], stored: STORED,
      answers: {
        "thread/resume": { thread: history },
        "thread/fork": { thread: chat("thread-2", 2) },
      },
    });
    await openWindow(requests);
    const edit = await vi.waitFor(() => {
      const button = host.querySelector<HTMLButtonElement>(".edit-in-new");
      expect(button).not.toBeNull();
      return button!;
    });
    await act(async () => edit.click());

    expect(sent(requests, "thread/fork")).toMatchObject([{ threadId: original.id, beforeTurnId: "thread-1-turn" }]);
    await vi.waitFor(() => expect(selectedChat()).toBe("thread-2"));
    expect(composer().value).toBe("describe this");
    expect(host.querySelector(".toast.notice")?.textContent).toBe("Reattach images to this draft: diagram.png");
  });

  it("goes to the Nth most recent chat for Ctrl+Alt+N, past a temporary chat and a subagent's (#3137)", async () => {
    window.location.hash = "#work";
    // Listed in no particular order, and not in the order of their last activity.
    const chats = [
      chat("thread-1", 1), chat("thread-2", 50), chat("thread-3", 60), chat("thread-4", 20),
      chat("thread-5", 40), chat("thread-6", 10), chat("thread-7", 30),
    ];
    const requests = fakeBridge({
      target: { cwd: FOLDER },
      list: [...chats, chat("temporary", 99, { ephemeral: true }), chat("subagent", 98, { parentThreadId: "thread-2" })],
      stored: STORED,
      // A chat is read as it is listed, so that opening it does not make it the most recent one.
      answers: {
        "thread/read": (request: Request) => {
          const listed = chats.find((thread) => thread.id === request.params.threadId)!;
          return { thread: asked(listed, `asked in ${listed.id}`) };
        },
      },
    });
    await openWindow(requests);
    // The sidebar has listed the chats, and none is in front.
    await vi.waitFor(() => expect(host.querySelector('.thread-row[data-thread-id="thread-3"]')).not.toBeNull());
    expect(selectedChat()).toBeNull();

    // The seventh (thread-1, the oldest) is past the six the shortcuts reach.
    for (const [index, id] of ["thread-3", "thread-2", "thread-5", "thread-7", "thread-4", "thread-6"].entries()) {
      await press(String(index + 1), document.body, { ctrlKey: true, altKey: true });
      await vi.waitFor(() => expect(selectedChat()).toBe(id));
      await vi.waitFor(() => expect(questions()).toEqual([`asked in ${id}`]));
    }
  }, 20_000);

  it("starts Ctrl+Alt+O's chat in no project after New chat in this project (bug #3845)", async () => {
    window.location.hash = "#work";
    const project = { id: "project-1", name: "Retry", position: 0, metadata: {}, sources: [{ type: "localDirectory", path: FOLDER }], roots: [{ path: FOLDER }] };
    const requests = fakeBridge({
      target: { cwd: null },
      stored: STORED,
      answers: { "project/list": { data: [project] } },
    });
    const forward = window.electronBridge!.sendMessageFromView;
    window.electronBridge!.sendMessageFromView = async (message) =>
      (message as { type: string }).type === "app/home" ? "/home/user"
        : (message as { type: string }).type === "project/knowledge-list" ? [] : forward(message);
    await openWindow(requests);
    const inProject = await vi.waitFor(() => {
      const button = host.querySelector<HTMLButtonElement>('button[aria-label="Project Retry"]');
      expect(button).not.toBeNull();
      return button!;
    });
    await act(async () => { inProject.click(); });
    const newChat = [...host.querySelectorAll<HTMLButtonElement>('.menu[aria-label="Project Retry"] button')][0];
    await act(async () => { newChat.click(); });
    await press("o", document.body, { ctrlKey: true, altKey: true });
    await typeInComposer("where does this go?");
    await press("Enter", composer());
    await vi.waitFor(() => expect(sent(requests, "thread/start")).toHaveLength(1));
    expect(sent(requests, "thread/start")[0].cwd).toBe("/home/user");
    expect(sent(requests, "thread/start")[0]).not.toHaveProperty("projectId");
  });

  for (const offered of [false, true]) it(`gives a project chat the docs_search hint only when the app-server offers it (${offered}, bug #7172)`, async () => {
    window.location.hash = "#work";
    const project = { id: "project-1", name: "Retry", position: 0, metadata: {}, sources: [{ type: "localDirectory", path: FOLDER }], roots: [{ path: FOLDER }] };
    const docs = { name: "ragon_docs", runtimeStatus: "connected", tools: offered ? { docs_search: {} } : {}, toolsError: null, authStatus: "unsupported", pluginId: null, httpOrigin: null };
    const requests = fakeBridge({ target: { cwd: null }, stored: STORED,
      answers: { "project/list": { data: [project] }, "mcpServerStatus/list": { data: [docs], nextCursor: null } } });
    const forward = window.electronBridge!.sendMessageFromView;
    window.electronBridge!.sendMessageFromView = async (message) => {
      const type = (message as { type: string }).type;
      if (type === "project/knowledge-list") return [{ name: "first.md", size: 20 }];
      if (type === "docs/status") return { runtime_missing: null, collections: [{ name: "project-project-1",
        counts: { documents: 1, indexed: 1, pending: 0, failed: 0, duplicates: 0, skipped: 0, chunks: 1, embedded: 1, needs_ocr_pages: 0, needs_ocr_documents: 0 } }] };
      return forward(message);
    };
    await openWindow(requests);
    const inProject = await vi.waitFor(() => { const b = host.querySelector<HTMLButtonElement>('button[aria-label="Project Retry"]'); expect(b).not.toBeNull(); return b!; });
    await act(async () => { inProject.click(); });
    await act(async () => { [...host.querySelectorAll<HTMLButtonElement>('.menu[aria-label="Project Retry"] button')][0].click(); });
    await typeInComposer("what does first.md say?");
    await press("Enter", composer());
    await vi.waitFor(() => expect(sent(requests, "turn/start")).toHaveLength(1));
    const input = JSON.stringify(sent(requests, "turn/start")[0].input);
    expect(input).toContain("first.md");
    expect(input.includes("docs_search")).toBe(offered);
  });
});
