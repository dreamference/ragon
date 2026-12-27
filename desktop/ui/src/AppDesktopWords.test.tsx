// @vitest-environment happy-dom
// Package #4954 in the whole window: the copy shortcut over plain http, the update banner, what @Browser
// says under /airgapped and where its first-run card waits, and Import from the Plugins page.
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
const THREAD = {
  id: "thread-1", preview: "Look at the page", cwd: PROJECT, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
const CODE_TURN = {
  id: "turn-1", status: "completed", error: null, itemsView: "full",
  items: [{ type: "agentMessage", id: "answer-1", text: "Run this:\n\n```sh\nragon update\n```\n", phase: null }],
};

let requests: Request[];
/** What the main process keeps of the preferences, from one start of the window to the next. */
let kept: Record<string, unknown>;
/** The files the app-server can read, by path, as base64. */
let files: Record<string, string>;
/** The chat the window is opened on, if any. */
let opened: string | null;
/** What the main process says of browser use, by the record of the server it started. */
let browserStatus: { switchable: boolean | null; firstRun: unknown; chats: string[] };
let browserAsks: number;
let airgap: string;
let updateVersion: string | null;
let host: HTMLDivElement;
let root: Root;

function installBridge(): void {
  const answers: Record<string, unknown> = {
    "thread/start": { thread: { ...THREAD, id: "thread-2" } },
    "thread/resume": { thread: { ...THREAD, turns: [CODE_TURN] } },
    "config/read": { config: { features: { desktop_languages: true } } },
    "turn/start": { turn: { id: "turn-2", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown; values?: Record<string, unknown> }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: `${CODEX_HOME}/ask`, update_version: updateVersion };
      if (message.type === "work/target") return { cwd: PROJECT, thread: opened };
      if (message.type === "prefs/read") return { ...kept };
      if (message.type === "prefs/write") return { ...Object.assign(kept, message.values) };
      if (message.type === "mcpb/list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "work/airgapped") return { level: airgap, source: "the test" };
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
  kept = {};
  files = {};
  opened = null;
  browserStatus = { switchable: null, firstRun: null, chats: [] };
  browserAsks = 0;
  airgap = "off";
  updateVersion = null;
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

const type = (text: string) => act(async () => {
  const textarea = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
});
const said = () => document.body.textContent ?? "";
/** A page over plain http has no `navigator.clipboard`: only `execCommand` copies there. */
function plainHttp(copies: boolean): string[] {
  const copied: string[] = [];
  vi.stubGlobal("navigator", { ...window.navigator, clipboard: undefined, userAgent: window.navigator.userAgent, platform: window.navigator.platform, language: "en" });
  document.execCommand = vi.fn(() => {
    const field = document.activeElement as HTMLTextAreaElement | null;
    if (copies) copied.push(field?.value ?? "");
    return copies;
  });
  return copied;
}

describe("the shortcut that copies the last code block (#4321)", () => {
  const shortcut = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: ";", code: "Semicolon", ctrlKey: true, shiftKey: true, bubbles: true })); });
  const openChat = async () => {
    opened = "thread-1";
    await openWindow();
    await vi.waitFor(() => expect(host.querySelector(".thread-pane .turns pre")).not.toBeNull());
  };

  it("copies on a page without navigator.clipboard and says so", async () => {
    const copied = plainHttp(true);
    await openChat();
    await shortcut();
    await vi.waitFor(() => expect(copied).toEqual(["ragon update"]));
    await vi.waitFor(() => expect(said()).toContain("Copied the code block."));
  });

  it("says that the copy failed", async () => {
    plainHttp(false);
    await openChat();
    await shortcut();
    await vi.waitFor(() => expect(said()).toContain("Could not copy"));
  });
});

describe("the update banner (#1000)", () => {
  const banner = () => host.querySelector(".restore-notice")?.textContent ?? "";

  it("is in the chosen language and copies the command", async () => {
    localStorage.setItem("ragon.language", "pt");
    updateVersion = "9.9.9";
    const copied = plainHttp(true);
    await openWindow();
    await vi.waitFor(() => expect(banner()).toContain("O Ragon 9.9.9 está disponível."));
    expect(host.querySelector(".restore-notice code")?.textContent).toBe("ragon update");
    await press(buttonNamed(host.querySelector(".restore-notice")!, "Copiar comando de atualização"));
    await vi.waitFor(() => expect(copied).toEqual(["ragon update"]));
    await vi.waitFor(() => expect(said()).toContain("Comando de atualização copiado."));
  });

  it("says that the copy failed", async () => {
    updateVersion = "9.9.9";
    plainHttp(false);
    await openWindow();
    await vi.waitFor(() => expect(banner()).toContain("Ragon 9.9.9 is available."));
    await press(buttonNamed(host.querySelector(".restore-notice")!, "Copy update command"));
    await vi.waitFor(() => expect(said()).toContain("Could not copy"));
  });
});

describe("@Browser and its first-run card (#2860)", () => {
  const chip = () => host.querySelector(".browser-chip")?.textContent ?? "";
  const card = () => host.querySelector("section.browser-first-run");
  const firstRun = { key: "chrome-linux", title: "Browser use is on", lines: ["It works in its own window."] };

  it("names /airgapped, not an administrator, when that is what blocks it", async () => {
    airgap = "on";
    browserStatus = { switchable: true, firstRun: null, chats: [] };
    await openWindow();
    await type("@Browser look");
    await vi.waitFor(() => expect(chip()).toContain("/airgapped is on"));
    expect(chip()).not.toContain("administrator");
  });

  it("shows the card once @Browser switched it on for a chat, not before", async () => {
    browserStatus = { switchable: true, firstRun, chats: [] };
    await openWindow();
    await type("@Browser look around");
    await vi.waitFor(() => expect(chip()).toContain("for this chat only"));
    expect(card()).toBeNull();
    browserStatus = { switchable: true, firstRun, chats: ["thread-2"] };
    await press(host.querySelector('.composer button[aria-label="Send"]')!);
    await vi.waitFor(() => expect(card()).not.toBeNull());
  });
});

describe("Import on the Plugins page (#1189)", () => {
  it("is a button that says Import", async () => {
    await openWindow();
    await press(host.querySelector('.space-rail button[aria-label="Customize"], button[aria-label="Customize"]')!);
    await vi.waitFor(() => expect(host.querySelector('button[aria-label="Import"]')).not.toBeNull());
    expect(said()).toContain("Import skills");
  });
});
