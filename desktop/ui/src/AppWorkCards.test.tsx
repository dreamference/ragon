// @vitest-environment happy-dom
// Three controls of Work pressed in the whole window: the first-run card's Got it (#3433), Learn more in the
// permission menu (#3532), and opening the screenshot of a browser card (#3587).
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

// Set before App.tsx is read: it asks for its host once.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };

const CODEX_HOME = "/home/owner/.codex";
const PROJECT = "/work/project";
const SHOT = `${CODEX_HOME}/browser/shots/thread-1/1.png`;
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
const THREAD = {
  id: "thread-1", preview: "Look at the page", cwd: PROJECT, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
const SHOT_TURN = {
  id: "turn-1", status: "completed", error: null, itemsView: "full",
  items: [{
    type: "mcpToolCall", id: "call-1", server: "ragon_browser", tool: "browser_screenshot", status: "completed", arguments: {},
    appContext: null, mcpAppUi: null, pluginId: null, readOnlyHint: null, error: null, durationMs: 5,
    result: { content: [{ type: "text", text: SHOT }], structuredContent: null, _meta: null },
  }],
};

let requests: Request[];
let resumedTurn: unknown;
/** What the main process keeps of the preferences, from one start of the window to the next. */
let kept: Record<string, unknown>;
/** The files the app-server can read, by path, as base64. */
let files: Record<string, string>;
/** The chat the window is opened on, if any. */
let opened: string | null;
/** What the main process says of browser use, by the record of the server it started. */
let browserStatus: { switchable: boolean | null; firstRun: unknown; chats: string[] };
let browserAsks: number;
let host: HTMLDivElement;
let root: Root;

function installBridge(): void {
  const answers: Record<string, unknown> = {
    "thread/start": { thread: { ...THREAD, id: "thread-2" } },
    "thread/resume": { thread: { ...THREAD, turns: [resumedTurn] } },
    "turn/start": { turn: { id: "turn-2", items: [], status: "inProgress", error: null } },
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
    sendMessageFromView: async (message: { type: string; message?: unknown; values?: Record<string, unknown> }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: `${CODEX_HOME}/ask` };
      if (message.type === "work/target") return { cwd: PROJECT, thread: opened };
      if (message.type === "prefs/read") return { ...kept };
      if (message.type === "prefs/write") return { ...Object.assign(kept, message.values) };
      if (message.type === "mcpb/list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "work/airgapped") return { level: "off", source: "the test" };
      if (message.type === "work/browser-status") {
        browserAsks++;
        return structuredClone(browserStatus);
      }
      if (message.type !== "work/send") return null;
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      requests.push(request);
      const path = request.params?.path as string;
      const reply = request.method !== "fs/readFile" ? { result: answers[request.method] ?? {} }
        : path in files ? { result: { dataBase64: files[path] } }
          : { error: { code: -32000, message: `no such file: ${path}` } };
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
        data: { channel: "work://message", payload: { id: request.id, ...reply } },
      })));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
}

/** Opens the window on Work. */
async function openWindow(): Promise<void> {
  window.location.hash = "#work";
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector(".work.view-work .composer textarea")).not.toBeNull());
}

/** Closes the window and opens it again, as a restart of the app does: only what the main process kept is left. */
async function reopen(): Promise<void> {
  act(() => root.unmount());
  localStorage.clear();
  requests = [];
  browserAsks = 0;
  await openWindow();
}

const buttonNamed = (scope: Element, name: string) => {
  const found = [...scope.querySelectorAll("button")].find((each) => each.textContent === name);
  if (!found) throw new Error(`no button ${name}`);
  return found;
};
const press = (button: Element) => act(async () => (button as HTMLButtonElement).click());

beforeEach(() => {
  localStorage.clear();
  requests = [];
  resumedTurn = SHOT_TURN;
  kept = {};
  files = {};
  opened = null;
  browserStatus = { switchable: null, firstRun: null, chats: [] };
  browserAsks = 0;
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  installBridge();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
});

describe("the browser's first-run card in Work (#3433)", () => {
  const card = () => host.querySelector('section[aria-label="Browser use is on"]');
  /** The note the launcher writes at an app start, for one browser and system. */
  const note = (key: string) => {
    browserStatus = { switchable: false, firstRun: { key, title: "Browser use is on", lines: ["Ragon found Chrome.", "It works in its own window."] }, chats: [] };
  };
  const noteRead = () => vi.waitFor(() => expect(browserAsks).toBe(1));

  it("stays away after Got it when the app starts again, and comes back for another browser", async () => {
    note("chrome-linux");
    await openWindow();
    await vi.waitFor(() => expect(card()).not.toBeNull());
    expect([...card()!.querySelectorAll("li")].map((line) => line.textContent)).toEqual(["Ragon found Chrome.", "It works in its own window."]);

    await press(buttonNamed(card()!, "Got it"));
    expect(card()).toBeNull();
    await vi.waitFor(() => expect(kept.browserFirstRunSeen).toEqual(["chrome-linux"]));

    await reopen();
    await noteRead();
    await act(async () => new Promise((done) => setTimeout(done, 20)));
    expect(card()).toBeNull();

    note("firefox-linux");
    await reopen();
    await vi.waitFor(() => expect(card()).not.toBeNull());
  });

  it("comes back at the next start when it was not answered", async () => {
    note("chrome-linux");
    await openWindow();
    await vi.waitFor(() => expect(card()).not.toBeNull());
    await reopen();
    await vi.waitFor(() => expect(card()).not.toBeNull());
  });
});

describe("the browser mention in Work (#4235)", () => {
  const chip = () => host.querySelector(".browser-chip")?.textContent ?? null;
  const type = (text: string) => act(async () => {
    const textarea = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
  /** Sends a first message that names the browser; `after` is what the app says once the chat was started. */
  const sendMention = async (after: typeof browserStatus) => {
    browserStatus = { switchable: true, firstRun: null, chats: [] };
    await openWindow();
    await type("@Browser look around");
    await vi.waitFor(() => expect(chip()).toContain("Sending this message turns it on for this chat only"));
    browserStatus = after;
    await press(host.querySelector('.composer button[aria-label="Send"]')!);
    await vi.waitFor(() => expect(requests.map((each) => each.method)).toContain("turn/start"));
    expect(requests.find((each) => each.method === "thread/start")!.params).toMatchObject({ browserUse: true });
    await type("@Browser once more");
  };

  it("says the browser is on for a chat the app really started with it", async () => {
    await sendMention({ switchable: true, firstRun: null, chats: ["thread-2"] });
    expect(chip()).toContain("Browser use is on for this chat");
  });

  it("does not say so for a chat the app started without it", async () => {
    await sendMention({ switchable: true, firstRun: null, chats: [] });
    expect(chip()).toContain("this chat was started without it");
  });

  it("says nothing once the server's record is gone", async () => {
    await sendMention({ switchable: null, firstRun: null, chats: [] });
    expect(chip()).toBeNull();
  });
});

describe("Learn more in Work's permission menu (#3532)", () => {
  const chip = () => host.querySelector<HTMLButtonElement>(".permission-chip")!;
  const panel = () => host.querySelector('section[aria-label="Permissions"]');

  it("opens the list of permissions, and the one chosen there is what the next chat runs under", async () => {
    await openWindow();
    expect(panel()).toBeNull();
    await press(chip());
    await press(buttonNamed(host.querySelector(".permission-menu")!, "Learn more"));

    expect(host.querySelector(".permission-menu")).toBeNull();
    const rows = () => [...panel()!.querySelectorAll(".info-list button")].map((row) => row.textContent);
    expect(rows()).toEqual(["Ask for approval (in use)", "Full access", "Read only"]);

    await press(buttonNamed(panel()!, "Read only"));
    expect(panel()).toBeNull();
    expect(chip().textContent).toBe("Read only");

    const textarea = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "look around");
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press(host.querySelector('.composer button[aria-label="Send"]')!);
    await vi.waitFor(() => expect(requests.map((each) => each.method)).toContain("thread/start"));
    expect(requests.find((each) => each.method === "thread/start")!.params).toMatchObject({ cwd: PROJECT, permissions: ":read-only" });
  });

  it("closes with its own button and changes nothing", async () => {
    await openWindow();
    await press(chip());
    await press(buttonNamed(host.querySelector(".permission-menu")!, "Learn more"));
    await press(panel()!.querySelector('button[aria-label="Close"]')!);
    expect(panel()).toBeNull();
    expect(chip().textContent).toBe("Ask for approval");
  });
});

describe("a browser card's screenshot in Work (#3587)", () => {
  /** The tabs beside the chat, each by its file's path, the one in front starred. */
  const tabs = () => [...host.querySelectorAll('[role="tab"]')].map((tab) => `${tab.getAttribute("title")}${tab.getAttribute("aria-selected") === "true" ? " *" : ""}`);
  beforeEach(async () => {
    files[SHOT] = PNG;
    opened = "thread-1";
    await openWindow();
    await vi.waitFor(() => expect(host.querySelector(".browser-shot-img")).not.toBeNull());
  });

  it.each([["the thumbnail", ".browser-shot-trigger"], ["Open", ".browser-shot-meta button"]])("opens in a tab with %s", async (_name, control) => {
    expect(tabs().join()).not.toContain(SHOT);
    await press(host.querySelector(control)!);
    await vi.waitFor(() => expect(tabs()).toContain(`${SHOT} *`));
  });
});

it.fails("failed_file_change_is_not_presented_as_applied (#5867)", async () => {
  resumedTurn = {
    ...SHOT_TURN,
    items: [{
      type: "fileChange", id: "edit-1", status: "failed",
      changes: [{ path: "edit.txt", kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-original\n+proposed" }],
    }],
  };
  opened = THREAD.id;
  installBridge();
  await openWindow();
  await vi.waitFor(() => expect(host.querySelector(".item.files.status-failed summary")).not.toBeNull());
  const card = host.querySelector(".item.files.status-failed")!;
  expect(card.querySelector("summary")?.textContent).toContain("Edit failed");
  expect(card.querySelector("summary")?.textContent).not.toContain("Edited");
  expect([...card.querySelectorAll("button")].map((button) => button.textContent)).not.toContain("Undo");
  expect([...card.querySelectorAll("button")].map((button) => button.textContent)).not.toContain("View changes");
  expect(card.textContent).toContain("Proposed changes");
  expect(card.textContent).toContain("proposed");
});
