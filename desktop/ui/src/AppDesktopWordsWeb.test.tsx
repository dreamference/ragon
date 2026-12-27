// @vitest-environment happy-dom
// The web client has no Import page, so its Plugins page offers no way to it (#1189).
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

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

describe("Import on the web client's Plugins page (#1189)", () => {
  it("is not offered", async () => {
    window.location.hash = "#work";
    root = createRoot(host);
    await act(async () => root.render(<App />));
    const customize = await vi.waitFor(() => {
      const found = host.querySelector('button[aria-label="Customize"]');
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => (customize as HTMLButtonElement).click());
    await vi.waitFor(() => expect(host.textContent).toContain("Skills"));
    await act(async () => new Promise((done) => setTimeout(done, 20)));
    expect(host.querySelector('button[aria-label="Import"], button[aria-label="Import settings"]')).toBeNull();
    expect(host.textContent).not.toContain("Import skills");
  });
});
