// @vitest-environment happy-dom
// What the whole window still does while nobody is signed in, or it is not known who is (#4314, #4289, #4288):
// <App /> against a fake main process whose account the test changes. Each test comes to the window as a user or
// the main process does (a key, a link, a click) and reads which requests left it for the app-server.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import type { AccountState } from "./account";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const OUT: AccountState = {
  lang: "en", text: {}, reachable: true, accounts: true, passwordLogin: true, setup: false, local: false,
  node: "box", primary: "box", signedIn: false, user: null, role: null, apiKey: false, error: null, replaced: null,
};
const ANN: AccountState = { ...OUT, primaryId: "node-1", signedIn: true, user: "ann", role: "user" };
const BOB: AccountState = { ...ANN, user: "bob" };
const AWAY: AccountState = { ...OUT, reachable: false, accounts: false, error: "box does not answer." };

const FOLDER = "/scratch/project";
const THREAD = {
  id: "thread-1", preview: "Audit", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: "Audit", turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
const PROJECT = { id: "p1", name: "Delta", roots: [{ path: "/projects/delta" }], metadata: {}, position: 0, createdAt: 1, updatedAt: 1, recencyAt: null };

interface Message { type: string; message?: { id?: number; method: string; params?: Record<string, unknown> }; [key: string]: unknown }
type Reading = AccountState | Error | Promise<AccountState>;

let account: Reading;
let target: Record<string, unknown>;
let sent: Message[];
/** What the main process answers a message of one type, when the test says so. */
let answers: Record<string, (message: Message) => unknown>;
/** Runs before the app-server's answer to a request, when the test says so. */
let beforeAnswer: (method: string) => void;
/** The projects the app-server has. */
let projects: unknown[];
/** What the page asked for by itself, not through the main process. */
let fetched: string[];

function mainProcess(): void {
  const results: Record<string, unknown> = {
    "thread/list": { data: [THREAD], nextCursor: null }, "thread/resume": { thread: THREAD }, "thread/read": { thread: THREAD },
    "thread/start": { thread: { ...THREAD, id: "thread-2" } }, "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} }, "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] }, "project/list": { data: projects }, "project/create": { project: PROJECT }, "project/update": { project: PROJECT }, "project/read": { project: { ...PROJECT, roots: [] } }, "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      sent.push(message);
      if (answers[message.type]) return answers[message.type](message);
      switch (message.type) {
        case "account/state": {
          const now = await account;
          if (now instanceof Error) throw now;
          return now;
        }
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return target;
        case "prefs/read": return { welcomed: true };
        case "prefs/write": return { welcomed: true };
        case "window/state": return { self: "window-1", owners: {}, fallback: null };
        case "terminal/list": case "editors/list": case "git/repos": return [];
        case "env/list": return { found: [], problems: [] };
        case "night/list": return { tasks: [], reports: [] };
        case "work/send": {
          const request = message.message!;
          if (request.method) beforeAnswer(request.method);
          if (request.id !== undefined) tell("work://message", { id: request.id, result: results[request.method] ?? {} });
          return null;
        }
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
}

/** News from the main process. */
const tell = (channel: string, payload: unknown) =>
  queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel, payload }, origin: "ragon-desktop" })));
const news = (channel: string, payload: unknown) => act(async () => { tell(channel, payload); await Promise.resolve(); });
const requests = (method: string) => sent.filter((message) => message.type === "work/send" && message.message!.method === method);
/** Everything that starts work or carries words. */
const left = () => sent.flatMap((message) => (message.type === "work/send" && /^(thread\/start|turn\/|project\/create|command\/exec$)/.test(message.message!.method) ? [message.message!.method] : []));
const accountReads = () => sent.filter((message) => message.type === "account/state").length;
const settle = () => act(async () => { for (let turn = 0; turn < 40; turn++) await Promise.resolve(); });

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  sent = [];
  answers = {};
  beforeAnswer = () => {};
  fetched = [];
  projects = [];
  account = OUT;
  target = { cwd: FOLDER };
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async (url: unknown) => { fetched.push(String(url)); return new Response("{}", { status: 404 }); });
  host = document.body.appendChild(Object.assign(document.createElement("div"), { id: "root" }));
  root = createRoot(host);
  mainProcess();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
});

/** The window and a pop-out of the chat: which one it is App.tsx reads once, when it is loaded (slow on a busy machine). */
const kinds: Record<string, () => ReactNode> = {};
beforeAll(async () => {
  window.ragonWindowType = "electron";
  for (const hash of ["#popout=thread-1", "#work"]) {
    window.location.hash = hash;
    vi.resetModules();
    kinds[hash] = (await import("./App")).App;
  }
}, 120_000);

async function open(hash = "#work"): Promise<void> {
  window.location.hash = hash;
  const App = kinds[hash];
  await act(async () => root.render(<App />));
  await settle();
  await vi.waitFor(() => expect(requests("model/list").length).toBeGreaterThan(0));
  await settle();
}

const gate = () => document.querySelector("section.account-gate");
const page = () => document.body.textContent ?? "";
const press = (key: string, more: KeyboardEventInit = {}, at: Element = document.activeElement ?? document.body) =>
  act(async () => { at.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more })); });
const write = (field: HTMLInputElement | HTMLTextAreaElement, text: string) => act(async () => {
  const kind = field instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
  Object.getOwnPropertyDescriptor(kind.prototype, "value")!.set!.call(field, text);
  field.dispatchEvent(new Event("input", { bubbles: true }));
});
const click = (button: HTMLElement) => act(async () => { button.click(); });
const labelled = (words: string) => [...document.querySelectorAll("button")].find((button) => button.textContent?.trim() === words)!;
const accountChanged = () => news("work://message", { method: "account/updated", params: {} });
const pick = (files: File[]) => act(async () => {
  const input = document.querySelector<HTMLInputElement>('.composer input[type="file"], input[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: files });
  input.dispatchEvent(new Event("change", { bubbles: true }));
});
const openChat = () => click(document.querySelector<HTMLElement>('.thread-row[data-thread-id="thread-1"] .thread-label')!);
const composer = () => document.querySelector<HTMLTextAreaElement>(".composer textarea")!;

it.each([
  { window: "main", hash: "#work", args: { mode: "create", name: "Fixture", prompt: "Check", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [FOLDER] }, method: null },
  { window: "main", hash: "#work", args: { mode: "update", id: "fixture", prompt: "Recheck" }, method: null },
  { window: "pop-out", hash: "#popout=thread-1", args: { mode: "delete", id: "fixture" }, method: null },
  { window: "pop-out", hash: "#popout=thread-1", args: { mode: "view" }, method: "GET" },
])("answers an automation $args.mode from a signed-out $window (#4408)", async ({ hash, args, method }) => {
  account = ANN;
  answers["automations/request"] = () => ({ automations: [] });
  await open(hash);
  account = OUT;
  await accountChanged();
  await settle();
  const id = "tool-after-logout";
  await news("work://message", {
    id, method: "item/tool/call",
    params: { threadId: THREAD.id, turnId: "turn-1", callId: id, namespace: "codex_app", tool: "automation_update", arguments: args },
  });
  const calls = () => sent.filter((message) => message.type === "automations/request").map((message) => message.method);
  const reply = () => sent.find((message) => message.type === "work/send" && (message.message?.id as unknown) === id)?.message;
  await vi.waitFor(() => expect(reply()).toBeDefined());
  expect(calls()).toEqual(method ? [method] : []);
  expect(reply()).toMatchObject({ result: method ? { success: true } : {
    success: false,
    contentItems: [{ type: "inputText", text: "Sign in first: nothing was sent or opened." }],
  } });
});

/** Ann's window with the SSH project dialog open on a chat there, and words in its composer. */
async function openSshChat() {
  account = ANN;
  answers["ssh-project/enabled"] = () => true;
  answers["ssh-project/open"] = () => FOLDER;
  answers["ssh-project/send"] = (message) => {
    const request = message.message!;
    if (request.id !== undefined && request.method) {
      const result = request.method === "thread/list" ? { data: [THREAD], nextCursor: null }
        : request.method === "thread/resume" ? { thread: THREAD } : {};
      tell("ssh-project://message", { id: request.id, result });
    }
    return null;
  };
  await open();
  await vi.waitFor(() => expect(labelled("Open SSH project")).toBeDefined());
  await click(labelled("Open SSH project"));
  const dialog = () => document.querySelector<HTMLElement>('[aria-label="SSH project"]')!;
  await act(async () => dialog().querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  const dialogButton = (label: string) => [...dialog().querySelectorAll("button")].find((entry) => entry.textContent === label)!;
  await vi.waitFor(() => expect(dialogButton("Audit")).toBeDefined());
  await click(dialogButton("Audit"));
  const draft = () => dialog().querySelector("textarea")!;
  await vi.waitFor(() => expect(draft()).not.toBeNull());
  await write(draft(), "  Keep these words  ");
  return { dialog, dialogButton, draft };
}

it.each(["Send", "Approve once"] as const)("keeps the open SSH dialog and its draft after refusing %s (#4407)", async (action) => {
  const { dialog, dialogButton, draft } = await openSshChat();
  await news("ssh-project://message", {
    id: 7, method: "item/commandExecution/requestApproval",
    params: { threadId: THREAD.id, turnId: "turn-1", itemId: "item-1", command: "true", cwd: FOLDER, availableDecisions: ["accept", "decline"] },
  });
  const button = () => dialogButton(action);
  await vi.waitFor(() => expect(button()?.disabled).toBe(false));
  account = OUT;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).not.toBeNull());

  const before = sent.length;
  await click(button());
  await settle();
  expect(sent.slice(before).filter((message) => message.type === "ssh-project/send")).toEqual([]);
  expect(draft().value).toBe("  Keep these words  ");
  expect(dialog().textContent).toContain("Sign in first: nothing was sent or opened.");

  await news("ssh-project://message", { method: "item/agentMessage/delta", params: { delta: "Read-only result" } });
  await news("ssh-project://message", { method: "turn/completed", params: { turn: { id: "turn-1", error: null } } });
  account = ANN;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).toBeNull());
  expect(draft().value).toBe("  Keep these words  ");
  expect(dialog().textContent).toContain("Read-only result");
});

it("puts the SSH dialog out of sight when signed out, shows it again to the same account and ends it for another (#4407)", async () => {
  const { draft } = await openSshChat();
  const shown = () => document.querySelector<HTMLElement>('[aria-label="SSH project"]');
  const put = () => shown()!.closest<HTMLElement>("[inert]");
  const closed = () => sent.filter((message) => message.type === "ssh-project/close").length;
  expect(put()).toBeNull();

  account = OUT;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).not.toBeNull());
  expect(put()?.style.display).toBe("none");

  account = ANN;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).toBeNull());
  expect(put()).toBeNull();
  expect(draft().value).toBe("  Keep these words  ");

  account = OUT;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).not.toBeNull());
  const before = closed();
  account = BOB;
  await accountChanged();
  await vi.waitFor(() => expect(gate()).toBeNull());
  await settle();
  expect(shown()).toBeNull();
  expect(closed()).toBeGreaterThan(before);
});

describe("the window while nobody is signed in (#4314)", () => {
  it("sends no question that Quick Entry or a link brings, and does once somebody is signed in", async () => {
    await open();
    expect(gate()).not.toBeNull();
    await news("link", { page: "ask", prompt: "What is new?", send: true });
    await settle();
    expect(left()).toEqual([]);
    account = ANN;
    await news("work://message", { method: "account/updated", params: {} });
    await vi.waitFor(() => expect(gate()).toBeNull());
    await news("link", { page: "ask", prompt: "What is new?", send: true });
    await vi.waitFor(() => expect(left()).toEqual(["thread/start", "turn/start"]));
  });

  it("runs no command by its key or from the menu bar but those that leave the app or size it", async () => {
    await open();
    await press(",", { ctrlKey: true });
    await news("command", "settings");
    await settle();
    expect(document.querySelector(".settings-view")).toBeNull();
    await press("`", { ctrlKey: true });
    await settle();
    expect(left()).toEqual([]);
    await press("q", { ctrlKey: true });
    expect(sent.some((message) => message.type === "app/quit")).toBe(true);
  });

  it("does not go full screen by its key or from the menu bar, and does once somebody is signed in", async () => {
    const asked = () => sent.filter((message) => message.type === "window/fullscreen").length;
    await open();
    expect(page(), "the start-up itself met the gate").not.toContain("Sign in first");
    await press("F11");
    await news("command", "fullScreen");
    await settle();
    expect(asked()).toBe(0);
    account = ANN;
    await accountChanged();
    await vi.waitFor(() => expect(gate()).toBeNull());
    await press("F11");
    expect(asked()).toBe(1);
    await news("command", "fullScreen");
    await vi.waitFor(() => expect(asked()).toBe(2));
  });

  it("opens no settings and no other view for a link or the main process", async () => {
    await open();
    await news("link", { page: "settings", settingsPage: "general" });
    await settle();
    expect(document.querySelector(".settings-view")).toBeNull();
    expect(page()).toContain("Sign in first");
  });

  describe("an Ask link refused behind the dialog", () => {
    const QUICK_ENTRY = { page: "ask", prompt: "What is new?", send: true };
    const ASK_LINK = { page: "ask", prompt: "What is new?" };
    const shown = () => ({
      view: document.querySelector(".new-thread-button")?.textContent,
      thread: document.querySelector(".thread-row.selected")?.getAttribute("data-thread-id"),
      draft: composer().value,
      address: window.location.hash,
    });
    /** The account's own words are out of sight behind the dialog, and there again when it is back (#3795). */
    const WORDS = "Fix the login page";
    async function ownWordsAreBack(): Promise<void> {
      await news("view", "work");
      await openChat();
      await settle();
      expect(shown()).toMatchObject({ thread: "thread-1", draft: WORDS });
    }
    /** Signs in again and reads the new question's own draft, which the dialog hid. */
    async function newQuestionDraft(): Promise<string> {
      account = ANN;
      await accountChanged();
      await vi.waitFor(() => expect(gate()).toBeNull());
      await news("view", "ask");
      await settle();
      expect(composer().placeholder, "Ask was not shown").toBe("Ask anything…");
      return composer().value;
    }

    it.each([
      ["Quick Entry's question", OUT, async () => news("link", QUICK_ENTRY)],
      ["ragon://ask or the pet's question", OUT, async () => news("link", ASK_LINK)],
      ["Quick Entry's question with the view the main process asks for first", OUT, async () => { await news("view", "ask"); await news("link", QUICK_ENTRY); }],
      ["a link with the view the main process asks for first", OUT, async () => { await news("view", "ask"); await news("link", ASK_LINK); }],
      ["a link while the node does not answer", AWAY, async () => news("link", ASK_LINK)],
    ] as [string, AccountState, () => Promise<void>][])("leaves the view, the open chat and the drafts as they were: %s", async (_name, refusedBy, deliver) => {
      account = ANN;
      await open();
      await openChat();
      await settle();
      await write(composer(), "Fix the login page");
      account = refusedBy;
      await accountChanged();
      await vi.waitFor(() => expect(gate()).not.toBeNull());
      const before = shown();
      expect(before).toMatchObject({ thread: "thread-1", draft: "", address: "#work" });
      expect(page()).not.toContain(WORDS);
      await deliver();
      await settle();
      expect(page()).toContain("Sign in first");
      expect(shown()).toEqual(before);
      expect(left()).toEqual([]);
      expect(await newQuestionDraft()).toBe("");
      await ownWordsAreBack();
    });

    it("leaves them as they were when a later reading failed and the dialog stayed up", async () => {
      account = ANN;
      await open();
      await openChat();
      await write(composer(), "Fix the login page");
      account = OUT;
      await accountChanged();
      await vi.waitFor(() => expect(gate()).not.toBeNull());
      account = new Error("busy");
      await accountChanged();
      await settle();
      expect(gate()).not.toBeNull();
      const before = shown();
      expect(before).toMatchObject({ thread: "thread-1", draft: "" });
      await news("link", ASK_LINK);
      await settle();
      expect(page()).toContain("Sign in first");
      expect(shown()).toEqual(before);
      expect(left()).toEqual([]);
      expect(await newQuestionDraft()).toBe("");
      await ownWordsAreBack();
    });

    it.each([["Quick Entry's question", QUICK_ENTRY], ["a link", ASK_LINK]])("sends and keeps nothing of the one the window was opened with: %s", async (_name, link) => {
      target = { cwd: null, thread: null, ...link };
      await open();
      expect(gate()).not.toBeNull();
      expect(shown()).toMatchObject({ thread: undefined, draft: "", address: "#work" });
      expect(left()).toEqual([]);
      expect(await newQuestionDraft()).toBe("");
    });

    it.each([["Quick Entry's question", QUICK_ENTRY], ["a link", ASK_LINK]])("leaves them as they were when it waited for the first reading: %s", async (_name, link) => {
      let answer: (state: AccountState) => void = () => {};
      account = new Promise<AccountState>((resolve) => { answer = resolve; });
      await open();
      await openChat();
      await settle();
      const before = shown();
      expect(before).toMatchObject({ thread: "thread-1", address: "#work" });
      await news("link", link);
      await act(async () => answer(OUT));
      await vi.waitFor(() => expect(gate()).not.toBeNull());
      await settle();
      expect(page()).toContain("Sign in first");
      expect(shown()).toEqual(before);
      expect(left()).toEqual([]);
      expect(await newQuestionDraft()).toBe("");
    });
  });

  it("holds the question the app was launched with until it is known who is signed in", async () => {
    let answer: (state: AccountState) => void = () => {};
    account = new Promise<AccountState>((resolve) => { answer = resolve; });
    await open();
    await news("link", { page: "ask", prompt: "Before the account", send: true });
    await settle();
    expect(left(), "sent before the account was read").toEqual([]);
    await act(async () => answer(OUT));
    await settle();
    expect(left(), "sent though nobody is signed in").toEqual([]);
  });

  it("sends nothing from the composer of a window whose account was signed out meanwhile, and keeps the words", async () => {
    account = ANN;
    await open();
    expect(gate()).toBeNull();
    await write(composer(), "Fix the login page");
    account = OUT;
    await news("work://message", { method: "account/updated", params: {} });
    await vi.waitFor(() => expect(gate()).not.toBeNull());
    await press("Enter", {}, composer());
    await settle();
    expect(left()).toEqual([]);
    // Out of sight while nobody is signed in, and there again for the account that wrote them (#3795).
    expect(composer().value).toBe("");
    account = ANN;
    await accountChanged();
    await vi.waitFor(() => expect(gate()).toBeNull());
    await settle();
    expect(composer().value).toBe("Fix the login page");
    expect(left()).toEqual([]);
  });

  it("sends nothing from a pop-out, which draws no dialog", async () => {
    await open("#popout=thread-1");
    expect(gate()).toBeNull();
    await write(composer(), "From the small window");
    await press("Enter", {}, composer());
    await settle();
    expect(left()).toEqual([]);
    expect(composer().value).toBe("From the small window");
    expect(page()).toContain("Sign in first");
  });

  it("runs no command and answers no approval in a pop-out by a key", async () => {
    await open("#popout=thread-1");
    await news("work://message", {
      id: 77, method: "item/commandExecution/requestApproval",
      params: { threadId: "thread-1", turnId: "turn-1", itemId: "item-1", command: "rm -r build", cwd: FOLDER, reason: null, proposedExecpolicyAmendment: null, availableDecisions: ["accept", "decline"] },
    });
    await settle();
    expect(page()).toContain("rm -r build");
    await press("Enter", {}, document.body);
    expect(sent.filter((message) => message.type === "work/send" && message.message!.id === 77)).toEqual([]);
    await press(",", { ctrlKey: true }, document.body);
    await press("/", { ctrlKey: true }, document.body);
    await news("command", "settings");
    expect(document.querySelector(".settings-view")).toBeNull();
  });

  it("sends nothing while it could not be read who is signed in, and keeps the words", async () => {
    account = new Error("busy");
    await open();
    await news("link", { page: "ask", prompt: "Before the account", send: true });
    await settle();
    expect(left()).toEqual([]);
    // It is not known whose words they are until somebody is confirmed: they are kept out of sight (#3795).
    expect(composer().value).toBe("");
    expect(page()).toContain("It is not known right now which account is signed in");
    account = ANN;
    await act(async () => { window.dispatchEvent(new Event("storage")); });
    await settle();
    expect(left()).toEqual([]);
    expect(composer().value).toBe("Before the account");
    await press("Enter", {}, composer());
    await vi.waitFor(() => expect(left()).toEqual(["thread/start", "turn/start"]));
  });

  it.each<[string, AccountState]>([
    ["an account", { ...ANN, primaryId: undefined }], ["an API key", { ...OUT, apiKey: true }], ["a node without accounts", { ...OUT, accounts: false }],
  ])("works for %s whose launcher names no ids", async (_who, now) => {
    account = now;
    await open();
    await news("command", "settings");
    expect(document.querySelector(".settings-view")).not.toBeNull();
    await news("command", "settings");
    await news("link", { page: "ask", prompt: "Hello", send: true });
    await settle();
    await vi.waitFor(() => expect(left()).toEqual(["thread/start", "turn/start"]));
  });

  describe("an approval", () => {
    const answered = () => sent.filter((message) => message.type === "work/send" && message.message!.id === 77);
    async function asked(): Promise<void> {
      await open();
      await openChat();
      await settle();
      await news("work://message", {
        id: 77, method: "item/commandExecution/requestApproval",
        params: { threadId: "thread-1", turnId: "turn-1", itemId: "item-1", command: "rm -r build", cwd: FOLDER, reason: null, proposedExecpolicyAmendment: null, availableDecisions: ["accept", "decline"] },
      });
      await settle();
      expect(page()).toContain("rm -r build");
    }
    const approve = async () => { await press("Enter", {}, document.body); await settle(); };

    it("is not answered before the account was read once, and is after it", async () => {
      let answer: (state: AccountState) => void = () => {};
      account = new Promise<AccountState>((resolve) => { answer = resolve; });
      await asked();
      await approve();
      expect(answered()).toEqual([]);
      expect(page()).toContain("could not be read which account");
      await act(async () => answer(ANN));
      await settle();
      await approve();
      expect(answered()).toHaveLength(1);
    });

    it("is not answered while a changed account is being read again", async () => {
      account = ANN;
      await asked();
      let answer: (state: AccountState) => void = () => {};
      account = new Promise<AccountState>((resolve) => { answer = resolve; });
      await accountChanged();
      await approve();
      expect(answered()).toEqual([]);
      await act(async () => answer(ANN));
      await settle();
      await approve();
      expect(answered()).toHaveLength(1);
    });

    it("keeps an approval pending when the launcher cannot confirm the account", async () => {
      account = ANN;
      await asked();
      account = AWAY;
      await accountChanged();
      await settle();
      await click(labelled("Not now"));
      await approve();
      expect(answered()).toEqual([]);
      expect(page()).toContain("could not be read which account");
    });

    it("is not answered after a reading of the account that failed", async () => {
      account = ANN;
      await asked();
      account = new Error("busy");
      await accountChanged();
      await settle();
      expect(gate()).toBeNull();
      await approve();
      expect(answered()).toEqual([]);
    });
  });

  describe("every way out of a composer (#4355)", () => {
    const PICTURE = () => new File(["pixels"], "plan.png", { type: "image/png" });
    /** Runs `submit` and answers what left the window by any way meanwhile. */
    async function leaving(submit: () => Promise<void>): Promise<string[]> {
      await settle();
      const [messages, requested] = [sent.length, fetched.length];
      await submit();
      await settle();
      return [...sent.slice(messages).map((message) => message.message?.method ?? message.type), ...fetched.slice(requested)];
    }

    it.each([
      ["words", "From the small window"], ["a command with words", "/night add Ship the plan"], ["a question to the advisor", "/advisor Is the plan sound?"],
      ["a command", "/compact"], ["a shell command", "!ls"],
    ])("is shut in a pop-out for %s, which stay there", async (_what, words) => {
      await open("#popout=thread-1");
      await write(composer(), words);
      expect(await leaving(() => press("Enter", {}, composer()))).toEqual([]);
      expect(composer().value).toBe(words);
      expect(page()).toContain("Sign in first");
    });

    it("retains the pop-out draft and attachment when the launcher cannot confirm the account", async () => {
      let answer: (state: AccountState) => void = () => {};
      account = new Promise<AccountState>((resolve) => { answer = resolve; });
      await open("#popout=thread-1");
      await pick([PICTURE()]);
      await write(composer(), "Review this sketch");
      await act(async () => answer(AWAY));
      expect(await leaving(() => press("Enter", {}, composer()))).toEqual([]);
      // Out of sight while it is not known whose they are (#3795), and all there with the account.
      expect(composer().value).toBe("");
      expect(document.body.innerHTML).not.toContain("plan.png");
      expect(page()).toContain("It is not known right now which account is signed in");
      account = ANN;
      await act(async () => { window.dispatchEvent(new Event("storage")); });
      await settle();
      expect(composer().value).toBe("Review this sketch");
      expect(document.body.innerHTML).toContain("plan.png");
    });

    it("is shut in a pop-out for a picture, which stays there", async () => {
      await open("#popout=thread-1");
      await pick([PICTURE()]);
      await write(composer(), "Look at this");
      expect(page() + document.body.innerHTML).toContain("plan.png");
      expect(await leaving(() => press("Enter", {}, composer()))).toEqual([]);
      expect(composer().value).toBe("Look at this");
      expect(document.body.innerHTML).toContain("plan.png");
      expect(page()).toContain("Sign in first");
      // The same picture goes once somebody is signed in.
      answers["work/attach"] = () => ({ path: "/scratch/plan.png" });
      account = ANN;
      await accountChanged();
      await settle();
      const out = await leaving(() => press("Enter", {}, composer()));
      expect(out.filter((what) => what === "work/attach" || what === "turn/start")).toEqual(["work/attach", "turn/start"]);
    });

    it("#6120 keeps a new Ask draft and its attachments after refusal and sends after removal", async () => {
      account = ANN;
      await open();
      await news("link", { page: "ask", prompt: "Review these notes" });
      await settle();
      const large = new File([], "oversized.csv", { type: "text/csv" });
      Object.defineProperty(large, "size", { value: 200 * 1024 * 1024 });
      const read = vi.spyOn(large, "arrayBuffer").mockRejectedValue(new Error("oversized attachment was read"));
      await pick([large, new File(["notes"], "notes.txt", { type: "text/plain" })]);
      const send = () => document.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!;
      const removal = (name: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="Remove ${name}"]`)!;
      answers["ask/upload"] = () => ({ path: "/scratch/ask/notes.txt", bytes: 5 });

      await click(send());
      expect(page()).toContain("The limit is 100 MB.");
      expect(read).not.toHaveBeenCalled();
      expect(sent.filter((message) => message.type === "ask/upload")).toEqual([]);
      expect(left()).toEqual([]);
      expect(composer().value).toBe("Review these notes");
      expect(removal("notes.txt")).not.toBeNull();
      expect(removal("oversized.csv")).not.toBeNull();

      await click(removal("oversized.csv"));
      expect(send().disabled).toBe(false);
      await click(send());
      await vi.waitFor(() => expect(left()).toEqual(["thread/start", "turn/start"]));
      expect(sent.filter((message) => message.type === "ask/upload").map((message) => message.name)).toEqual(["notes.txt"]);
      expect(JSON.stringify(requests("turn/start")[0])).toContain("Review these notes");
    });

    it("sends no file of a question whose account changed while its chat was made", async () => {
      account = ANN;
      await open();
      await news("link", { page: "ask", prompt: "What is in it?" });
      await settle();
      await pick([new File(["private"], "notes.txt", { type: "text/plain" })]);
      beforeAnswer = (method) => {
        if (method !== "thread/start") return;
        account = OUT;
        tell("work://message", { method: "account/updated", params: {} });
      };
      const out = await leaving(() => press("Enter", {}, composer()));
      expect(out).toContain("thread/start");
      // The app's own queue has it from Enter on (send-queue.ts); nothing else gets it.
      expect(sent.filter((message) => !message.type.startsWith("send-queue/") && JSON.stringify(message).includes("notes.txt"))).toEqual([]);
      expect(left()).toEqual(["thread/start"]);
    });

    it("keeps the words of a side chat", async () => {
      account = ANN;
      await open();
      await openChat();
      await settle();
      await write(composer(), "/side");
      await press("Enter", {}, composer());
      await vi.waitFor(() => expect(document.querySelector(".side-chat textarea")).not.toBeNull());
      const box = document.querySelector<HTMLTextAreaElement>(".side-chat textarea")!;
      await write(box, "Beside the chat");
      account = new Error("busy");
      await accountChanged();
      expect(await leaving(() => press("Enter", {}, box))).toEqual([]);
      expect(box.value).toBe("Beside the chat");
    });
  });

  it("keeps the dialog up when the account cannot be read", async () => {
    await open();
    account = new Error("the launcher printed nothing");
    const before = accountReads();
    await act(async () => { window.dispatchEvent(new Event("storage")); });
    await settle();
    expect(accountReads()).toBeGreaterThan(before);
    expect(gate(), "a failed reading let the user past the dialog").not.toBeNull();
  });

  it("asks for the sign-in when a node whose note was put away answers again", async () => {
    account = AWAY;
    await open();
    await act(async () => { [...document.querySelectorAll("button")].find((button) => button.textContent === "Not now")!.click(); });
    expect(gate()).toBeNull();
    // Still away: the note stays put away.
    await act(async () => { window.dispatchEvent(new Event("storage")); });
    await settle();
    expect(gate()).toBeNull();
    account = OUT;
    await act(async () => { window.dispatchEvent(new Event("storage")); });
    await settle();
    expect(gate(), "nobody is signed in and nothing asks for it").not.toBeNull();
  });
});

describe("a reading of the account that fails (#4289)", () => {
  it("is made again after 2, 5 and 10 seconds, and then with the ordinary ones", async () => {
    account = ANN;
    await open();
    expect(document.querySelector(".avatar-button .avatar")?.textContent).toBe("A");
    vi.useFakeTimers();
    account = new Error("busy");
    await act(async () => { window.dispatchEvent(new Event("storage")); await vi.advanceTimersByTimeAsync(0); });
    expect(document.querySelector(".avatar-button .avatar")?.textContent).not.toBe("A");
    let reads = accountReads();
    for (const wait of [2_000, 5_000, 10_000]) {
      await act(async () => { await vi.advanceTimersByTimeAsync(wait - 1); });
      expect(accountReads(), `before ${wait} ms`).toBe(reads);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(accountReads(), `after ${wait} ms`).toBe(++reads);
    }
    // No fourth of its own.
    await act(async () => { await vi.advanceTimersByTimeAsync(12_000); });
    expect(accountReads()).toBe(reads);
    // The next failure starts again at 2 s, and a reading that succeeds shows the account.
    account = ANN;
    await act(async () => { window.dispatchEvent(new Event("storage")); await vi.advanceTimersByTimeAsync(0); });
    account = new Error("busy");
    await act(async () => { window.dispatchEvent(new Event("storage")); await vi.advanceTimersByTimeAsync(0); });
    account = ANN;
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(document.querySelector(".avatar-button .avatar")?.textContent).toBe("A");
  });
});

describe("a new project saved while another account signs in (#4288)", () => {
  /** Opens the dialog as ann, writes the project and presses Create; the folder is not made yet. */
  async function create(who: Reading = ANN): Promise<(folder: string) => Promise<void>> {
    account = who;
    let made: (folder: string) => void = () => {};
    answers["project/folder-create"] = () => new Promise((resolve) => { made = resolve; });
    await open();
    await act(async () => { document.querySelector<HTMLButtonElement>('button[aria-label="Add new project"]')!.click(); });
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Delta");
    await write(document.querySelector<HTMLTextAreaElement>(".project-instructions")!, "Ann's private plan");
    await act(async () => { document.querySelector<HTMLButtonElement>(".project-buttons .primary")!.click(); });
    await settle();
    expect(sent.some((message) => message.type === "project/folder-create")).toBe(true);
    return async (folder) => { await act(async () => made(folder)); await settle(); };
  }

  it.each([["another account", BOB], ["nobody", OUT], ["an account that cannot be read", new Error("busy")]])("does not send its text for %s", async (_who, now) => {
    const finish = await create();
    account = now;
    await finish("/projects/delta");
    expect(requests("project/create")).toEqual([]);
    expect(sent.filter((message) => message.type === "project/folder-remove").map((message) => message.folder)).toEqual(["/projects/delta"]);
    expect(document.querySelector<HTMLTextAreaElement>(".project-instructions")!.value).toBe("Ann's private plan");
  });

  const KEY: AccountState = { ...OUT, apiKey: true, primaryId: "node-1", apiKeyId: "0a" };
  const FREE: AccountState = { ...OUT, accounts: false, primaryId: "node-1" };
  it.each<[string, AccountState, AccountState]>([
    ["another API key", KEY, { ...KEY, apiKeyId: "0b" }],
    ["an API key that is not named", KEY, { ...KEY, apiKeyId: undefined }],
    ["the same name on another node", { ...ANN, primaryId: "node-1" }, { ...ANN, primaryId: "node-2" }],
    ["another node without accounts", FREE, { ...FREE, primaryId: "node-2" }],
    ["a node that has accounts by now", FREE, { ...OUT, primaryId: "node-1" }],
    ["a node that does not answer", FREE, { ...FREE, reachable: false }],
  ])("does not send it for %s", async (_who, before, now) => {
    const finish = await create(before);
    account = now;
    await finish("/projects/delta");
    expect(requests("project/create")).toEqual([]);
    expect(document.querySelector<HTMLTextAreaElement>(".project-instructions")!.value).toBe("Ann's private plan");
  });

  it.each<[string, AccountState]>([["an API key", KEY], ["a node without accounts", FREE]])("sends it for %s that stays the same", async (_who, same) => {
    const finish = await create(same);
    account = { ...same };
    await finish("/projects/delta");
    expect(requests("project/create")).toHaveLength(1);
  });

  it("keeps the project draft when the launcher supplies only display names", async () => {
    account = { ...ANN, primaryId: undefined };
    await open();
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Add new project"]')!);
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Delta");
    const instructions = document.querySelector<HTMLTextAreaElement>(".project-instructions")!;
    await write(instructions, "Project notes");
    await click(document.querySelector<HTMLButtonElement>(".project-buttons .primary")!);
    await settle();
    expect(sent.filter((message) => message.type === "project/folder-create")).toEqual([]);
    expect(requests("project/create")).toEqual([]);
    expect(instructions.value).toBe("Project notes");
  });

  it("makes nothing for a window of which it is not known whose it is", async () => {
    account = AWAY;
    await open();
    await click(labelled("Not now"));
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Add new project"]')!);
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Delta");
    await write(document.querySelector<HTMLTextAreaElement>(".project-instructions")!, "A private plan");
    await click(document.querySelector<HTMLButtonElement>(".project-buttons .primary")!);
    await settle();
    expect(sent.filter((message) => message.type === "project/folder-create")).toEqual([]);
    expect(requests("project/create")).toEqual([]);
    expect(document.querySelector<HTMLTextAreaElement>(".project-instructions")!.value).toBe("A private plan");
  });

  it("makes no folder for a project while it is not known who is signed in, and does after", async () => {
    account = ANN;
    projects.push({ ...PROJECT, roots: [] });
    answers["project/folder-create"] = () => "/projects/delta";
    await open();
    const made = () => sent.filter((message) => message.type === "project/folder-create");
    const add = async () => {
      await click(document.querySelector<HTMLButtonElement>('button[aria-label="Project Delta"]')!);
      await click(labelled("Add folder"));
      await settle();
    };
    account = new Error("busy");
    await accountChanged();
    await settle();
    expect(gate()).toBeNull();
    await add();
    expect(made()).toEqual([]);
    expect(page()).toContain("It could not be read which account is signed in");
    account = ANN;
    await accountChanged();
    await settle();
    await add();
    expect(made()).toHaveLength(1);
    expect(requests("project/update")).toHaveLength(1);
  });

  it.each([["another account", BOB], ["nobody", OUT], ["an account that cannot be read", new Error("busy")]])("sends no file of it that was still being read when the window became one of %s (#4288)", async (_who, now) => {
    account = ANN;
    answers["project/folder-create"] = () => "/projects/delta";
    let read: () => void = () => {};
    const file = new File(["Ann's private figures"], "figures.txt", { type: "text/plain" });
    const reading = vi.fn(() => new Promise<ArrayBuffer>((resolve) => { read = () => resolve(new TextEncoder().encode("Ann's private figures").buffer as ArrayBuffer); }));
    Object.defineProperty(file, "arrayBuffer", { value: reading });
    await open();
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Add new project"]')!);
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Delta");
    await act(async () => {
      const input = document.querySelector<HTMLInputElement>('.project-dialog input[type="file"]')!;
      Object.defineProperty(input, "files", { configurable: true, value: [file] });
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click(document.querySelector<HTMLButtonElement>(".project-buttons .primary")!);
    await vi.waitFor(() => expect(reading).toHaveBeenCalled());
    account = now;
    await act(async () => read());
    await settle();
    expect(sent.filter((message) => message.type === "project/file-write")).toEqual([]);
  });

  it("gives a project no folder that was made when the window is another account's by then, and takes it back (#4288)", async () => {
    account = ANN;
    projects.push({ ...PROJECT, roots: [] });
    let made: (folder: string) => void = () => {};
    answers["project/folder-create"] = () => new Promise((resolve) => { made = resolve; });
    await open();
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Project Delta"]')!);
    await click(labelled("Add folder"));
    await vi.waitFor(() => expect(sent.some((message) => message.type === "project/folder-create")).toBe(true));
    account = BOB;
    await act(async () => made("/projects/delta"));
    await settle();
    expect(requests("project/update")).toEqual([]);
    expect(sent.filter((message) => message.type === "project/folder-remove").map((message) => message.folder)).toEqual(["/projects/delta"]);
  });

  it("makes no folder for a project when the launcher supplies only display names", async () => {
    account = { ...ANN, primaryId: undefined };
    projects.push({ ...PROJECT, roots: [] });
    await open();
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Project Delta"]')!);
    await click(labelled("Add folder"));
    await settle();
    expect(sent.filter((message) => message.type === "project/folder-create")).toEqual([]);
    expect(requests("project/update")).toEqual([]);
    expect(page()).toContain("It cannot be confirmed that this window still belongs to the account");
  });

  it("sends it for the same account", async () => {
    const finish = await create();
    await finish("/projects/delta");
    expect(requests("project/create").map((message) => message.message!.params!.metadata)).toEqual([{ "ragon.instructions": "Ann's private plan" }]);
  });
});

describe("#6120 Work attachment refusal", () => {
  it.each([
    { scenario: "a new chat with a folder", folder: true, mixed: false },
    { scenario: "a new chat without a folder", folder: false, mixed: false },
    { scenario: "a new chat with only one oversized image in the batch", folder: true, mixed: true },
  ])("keeps the draft and attachments in $scenario", async ({ folder, mixed }) => {
    if (!folder) target = {};
    account = ANN;
    await open();
    await write(composer(), "Review these notes");

    const large = new File([], "oversized.png", { type: "image/png" });
    Object.defineProperty(large, "size", { value: 20 * 1024 * 1024 + 1 });
    const files = mixed ? [new File(["pixels"], "small.png", { type: "image/png" }), large] : [large];
    const reads = files.map((file) => vi.spyOn(file, "arrayBuffer"));
    await pick(files);
    await click(document.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!);
    await settle();

    expect(composer().value).toBe("Review these notes");
    expect(page()).toContain("The limit is 20 MB.");
    for (const file of files) {
      expect(document.querySelector(`.composer button[aria-label="Remove ${file.name}"]`)).not.toBeNull();
    }
    for (const read of reads) expect(read).not.toHaveBeenCalled();
    expect(left()).toEqual([]);
    expect(sent.filter((message) => message.type === "work/attach" || message.type === "ask/upload")).toEqual([]);
  });
});

describe("a turn that runs while it cannot be read who is signed in (#6600)", () => {
  it("is still stopped by the button and by Escape (bug #6600)", async () => {
    account = ANN;
    await open();
    await openChat();
    await settle();
    await write(composer(), "go on");
    await press("Enter", {}, composer());
    await vi.waitFor(() => expect(requests("turn/start")).toHaveLength(1));
    await news("work://message", { method: "turn/started", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } } });
    await settle();
    // The reading fails: nothing says who is signed in, and no sign-in dialog covers the window.
    account = new Error("busy");
    await accountChanged();
    await settle();
    expect(page()).toContain("It is not known right now which account is signed in");
    const stop = labelled("Stop");
    expect(stop, "a Stop control is on screen").toBeDefined();
    await click(stop);
    await settle();
    expect(requests("turn/interrupt").map((sentOne) => sentOne.message!.params)).toEqual([{ threadId: "thread-1", turnId: "turn-1" }]);
    // That turn ends and another is running: Escape stops it too.
    const turn = (method: string, id: string, status: string) => news("work://message", { method, params: { threadId: "thread-1", turn: { id, items: [], status, error: null } } });
    await turn("turn/completed", "turn-1", "interrupted");
    await turn("turn/started", "turn-2", "inProgress");
    await settle();
    await press("Escape", {}, document.body);
    await settle();
    expect(requests("turn/interrupt").map((sentOne) => sentOne.message!.params)[1]).toEqual({ threadId: "thread-1", turnId: "turn-2" });
  });

  describe.each(["unreachable primary", "replacement prompt", "replacement sign-in form"] as const)("%s", (blocking) => {
    it.each(["button", "Escape"])("stops through the blocking account dialog by %s (bug #6600)", async (control) => {
      account = ANN;
      await open();
      await openChat();
      await settle();
      await write(composer(), "go on");
      await press("Enter", {}, composer());
      await vi.waitFor(() => expect(requests("turn/start")).toHaveLength(1));
      await news("work://message", {
        method: "turn/started",
        params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
      });

      const replacement = { name: "box", id: "node-1", certificate: "ab".repeat(32) };
      answers["account/lookPrimary"] = () => ({
        ...replacement, accounts: true, passwordLogin: true, setup: false, error: null,
        current: { name: ANN.node, id: ANN.primaryId },
      });
      account = blocking === "unreachable primary" ? AWAY : { ...OUT, replaced: replacement };
      await accountChanged();
      await settle();
      expect(gate()?.getAttribute("aria-modal")).toBe("true");
      if (blocking === "replacement sign-in form") {
        await click(labelled("Sign in again"));
        expect(gate()?.querySelector('input[type="password"]')).not.toBeNull();
      }

      if (control === "button") {
        const stop = [...gate()!.querySelectorAll("button")].find((button) => button.textContent?.trim() === "Stop");
        expect(stop, "Stop is inside the blocking dialog").toBeDefined();
        await click(stop!);
      } else {
        expect(gate()!.contains(document.activeElement)).toBe(true);
        await press("Escape");
      }
      await settle();
      expect(requests("turn/interrupt").map((sentOne) => sentOne.message!.params)).toEqual([
        { threadId: "thread-1", turnId: "turn-1" },
      ]);
      expect(gate()?.getAttribute("aria-modal")).toBe("true");
    });
  });

});


describe("projects on a bare model server without accounts (#4683)", () => {
  // Such a node names no primary id: the window is told apart by the host the launcher gives.
  const BARE: AccountState = { ...OUT, accounts: false };
  const folders = () => sent.filter((message) => message.type === "project/folder-create");
  const projectMenu = () => click(document.querySelector<HTMLButtonElement>('button[aria-label="Project Delta"]')!);

  async function newProject(): Promise<(folder: string) => Promise<void>> {
    account = BARE;
    let made: (folder: string) => void = () => {};
    answers["project/folder-create"] = () => new Promise((resolve) => { made = resolve; });
    await open();
    await click(document.querySelector<HTMLButtonElement>('button[aria-label="Add new project"]')!);
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Delta");
    await click(document.querySelector<HTMLButtonElement>(".project-buttons .primary")!);
    await settle();
    expect(folders()).toHaveLength(1);
    return async (folder) => { await act(async () => made(folder)); await settle(); };
  }

  it("makes a new project in the dialog (#4683)", async () => {
    const finish = await newProject();
    await finish("/projects/delta");
    expect(requests("project/create")).toHaveLength(1);
    expect(document.querySelector(".project-dialog")).toBeNull();
  });

  it("makes none once the window is at another bare server (#4683)", async () => {
    const finish = await newProject();
    account = { ...BARE, primary: "other", node: "other" };
    await finish("/projects/delta");
    expect(requests("project/create")).toEqual([]);
  });

  it("saves an edited project (#4683)", async () => {
    account = BARE;
    projects.push({ ...PROJECT });
    // The dialog lists the project's knowledge files.
    answers["project/knowledge-list"] = () => [];
    await open();
    await projectMenu();
    await click(labelled("Edit project…"));
    await write(document.querySelector<HTMLInputElement>('.project-dialog input[aria-label="Name"]')!, "Epsilon");
    await click(document.querySelector<HTMLButtonElement>(".project-buttons .primary")!);
    await settle();
    expect(requests("project/update").map((message) => message.message!.params!.name)).toEqual(["Epsilon"]);
    expect(document.querySelector(".project-dialog")).toBeNull();
  });

  it("gives a project its folder with Add folder (#4683)", async () => {
    account = BARE;
    projects.push({ ...PROJECT, roots: [] });
    answers["project/folder-create"] = () => "/projects/delta";
    await open();
    await projectMenu();
    await click(labelled("Add folder"));
    await settle();
    expect(folders()).toHaveLength(1);
    expect(requests("project/update")).toHaveLength(1);
  });
});
