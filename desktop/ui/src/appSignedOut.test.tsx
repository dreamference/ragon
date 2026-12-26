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
const ANN: AccountState = { ...OUT, signedIn: true, user: "ann", role: "user" };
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

function mainProcess(): void {
  const results: Record<string, unknown> = {
    "thread/list": { data: [THREAD], nextCursor: null }, "thread/resume": { thread: THREAD }, "thread/read": { thread: THREAD },
    "thread/start": { thread: { ...THREAD, id: "thread-2" } }, "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} }, "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] }, "project/list": { data: [] }, "project/create": { project: PROJECT }, "fs/readDirectory": { entries: [] },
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
  queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } })));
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
  account = OUT;
  target = { cwd: FOLDER };
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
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
const composer = () => document.querySelector<HTMLTextAreaElement>(".composer textarea")!;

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

  it("opens no settings and no other view for a link or the main process", async () => {
    await open();
    await news("link", { page: "settings", settingsPage: "general" });
    await settle();
    expect(document.querySelector(".settings-view")).toBeNull();
    expect(page()).toContain("Sign in first");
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
    expect(composer().value).toBe("Fix the login page");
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
    expect(composer().value).toBe("Before the account");
    expect(page()).toContain("could not be read which account");
    account = ANN;
    await act(async () => { window.dispatchEvent(new Event("storage")); });
    await settle();
    await press("Enter", {}, composer());
    await vi.waitFor(() => expect(left()).toEqual(["thread/start", "turn/start"]));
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
  async function create(): Promise<(folder: string) => Promise<void>> {
    account = ANN;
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

  it("sends it for the same account", async () => {
    const finish = await create();
    await finish("/projects/delta");
    expect(requests("project/create").map((message) => message.message!.params!.metadata)).toEqual([{ "ragon.instructions": "Ann's private plan" }]);
  });
});
