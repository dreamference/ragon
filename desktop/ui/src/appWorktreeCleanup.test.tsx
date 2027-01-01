// @vitest-environment happy-dom
// Cross-window worktree retention settings and pinned chats during automatic cleanup (tracker #6318):
// <App /> on a disposable Git repository with the real git, worktree and preferences stores behind it.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import * as realGit from "../../electron/src/git";
import { Prefs } from "../../electron/src/prefs";
import { WorktreeCleanup, type CleanupRequest } from "../../electron/src/worktree-cleanup";
import { installMain, settled, sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-cleanup-home-"));
const savedEnv = {
  HOME: process.env.HOME,
  CODEX_HOME: process.env.CODEX_HOME,
  GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL,
  GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM,
};

beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.CODEX_HOME = path.join(scratchHome, "codex");
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.mkdirSync(process.env.CODEX_HOME, { recursive: true });
  fs.writeFileSync(
    process.env.GIT_CONFIG_GLOBAL,
    "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n",
  );
});

afterAll(() => {
  for (const [key, value] of Object.entries(savedEnv)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  fs.rmSync(scratchHome, { recursive: true, force: true });
});

const run = (cwd: string, ...args: string[]) =>
  execFileSync("git", args, { cwd, encoding: "utf8", env: realGit.gitEnv() });

const titled = (container: HTMLElement, selector: string, title: string) =>
  [...container.querySelectorAll(selector)].find((element) => element.getAttribute("title") === title) ?? null;

type Request = { id: number; method: string; params: Record<string, unknown> };

let host: HTMLDivElement;
let root: Root;
let dir: string;
let repo: string;
let checkouts: string;
let codexHome: string;
let prefsStore: Prefs;
let desktopConfig: Record<string, string | number | boolean>;
let requests: Request[];
let started: { id: string; cwd: string }[];
let beforeAutomaticRemoval: (() => void) | null;
let cleanupCalls: { spare: unknown; completion: Promise<unknown> }[];
let missingConfig: boolean;

function syncConfigToml(): void {
  fs.mkdirSync(codexHome, { recursive: true });
  const lines = ["[desktop]"];
  for (const [key, value] of Object.entries(desktopConfig)) {
    lines.push(`${key} = ${typeof value === "string" ? JSON.stringify(value) : String(value)}`);
  }
  fs.writeFileSync(path.join(codexHome, "config.toml"), `${lines.join("\n")}\n`);
}

function saveDesktopSetting(key: string, value: string | number | boolean): void {
  desktopConfig[key] = value;
  syncConfigToml();
}

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: unknown) =>
    String(url).endsWith("/ragon/v1/setup")
      ? new Response(JSON.stringify({ accounts: false, local: true }))
      : new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-cleanup-")));
  repo = path.join(dir, "project");
  checkouts = path.join(dir, "checkouts");
  codexHome = path.join(dir, "codex-home");
  process.env.CODEX_HOME = codexHome;
  fs.mkdirSync(repo);
  fs.mkdirSync(checkouts);
  run(repo, "init", "-q");
  fs.writeFileSync(path.join(repo, "a.txt"), "alpha\n");
  run(repo, "add", ".");
  run(repo, "commit", "-q", "-m", "first");
  prefsStore = new Prefs(path.join(dir, "prefs"));
  prefsStore.write({ welcomed: true });
  desktopConfig = {
    "git-worktree-root": checkouts,
    "worktree-keep-count": 2,
    "worktree-auto-cleanup-enabled": true,
    "ragon-worktree-mode": "local",
  };
  syncConfigToml();
  requests = [];
  started = [];
  beforeAutomaticRemoval = null;
  cleanupCalls = [];
  missingConfig = false;
}, 60_000);

afterEach(async () => {
  act(() => root.unmount());
  await settled();
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
  vi.unstubAllGlobals();
  fs.rmSync(dir, { recursive: true, force: true });
}, 60_000);

const checkedOut = () =>
  run(repo, "worktree", "list", "--porcelain")
    .split(/\r?\n/)
    .filter((line) => line.startsWith("worktree "))
    .map((line) => path.normalize(line.slice("worktree ".length)));

const say = (payload: unknown) =>
  window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));

const thread = (id: string, cwd: string) => ({
  id,
  preview: id,
  cwd,
  createdAt: 1,
  updatedAt: 1,
  name: id,
  turns: [],
  status: { type: "idle" },
  modelProvider: "ragon",
  source: "vscode",
});

async function open(): Promise<void> {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list":
        return {
          data: [thread("thread-0", repo), ...started.map((entry) => thread(entry.id, entry.cwd))],
          nextCursor: null,
        };
      case "thread/read":
      case "thread/resume": {
        const id = String(params.threadId);
        const found = started.find((entry) => entry.id === id);
        return { thread: thread(id, found?.cwd ?? repo) };
      }
      case "project/list":
      case "permissionProfile/list":
      case "model/list":
      case "collaborationMode/list":
        return { data: [] };
      case "thread/start": {
        const id = `thread-${started.length + 1}`;
        const cwd = String(params.cwd ?? repo);
        started.push({ id, cwd });
        return { thread: thread(id, cwd) };
      }
      case "turn/start":
        return { turn: { id: `turn-${started.length}`, items: [], status: "completed", error: null } };
      case "config/read":
        return missingConfig ? {} : { config: { desktop: { ...desktopConfig } } };
      case "config/value/write": {
        const keyPath = String(params.keyPath ?? "");
        if (keyPath.startsWith("desktop.")) {
          const key = keyPath.slice("desktop.".length);
          const value = params.value;
          if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
            saveDesktopSetting(key, value);
          }
        }
        return {};
      }
      case "configRequirements/read":
        return { requirements: null };
      case "fs/readDirectory":
        return { entries: [] };
      default:
        return {};
    }
  };

  const cleanup = new WorktreeCleanup();
  installMain(checkouts, async (message) => {
    if (message.type === "worktree/cleanup") {
      return cleanup.run(message as unknown as CleanupRequest, prefsStore,
        async () => answers("config/read", {}), (root) => root ?? checkouts,
        async (threadId) => ({ result: answers("thread/read", { threadId, includeTurns: false }) }), () => () => undefined, path.join(dir, "no-agent-home"));
    }
    if (message.type === "prefs/read") return prefsStore.read();
    if (message.type === "prefs/write") return prefsStore.write(message.values);
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return { cwd: null };
    if (message.type === "env/list") return { found: [], problems: [] };
    if (message.type === "app/home") return path.join(dir, "elsewhere");
    if (message.type === "folder/check") return fs.existsSync(String(message.dir));
    if (message.type === "git/origin") return null;
    if (message.type === "project/knowledge-list") return [];
    if (message.type.startsWith("cloud/")) return { enabled: false, environments: [], tasks: [], cursor: null };
    if (message.type === "work/send") {
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      requests.push(request);
      queueMicrotask(() => say({ id: request.id, result: answers(request.method, request.params) }));
      return undefined;
    }
    return null;
  }, (message) => {
    if (message.type !== "worktree/remove" && message.type !== "worktree/cleanup") return;
    const save = beforeAutomaticRemoval;
    beforeAutomaticRemoval = null;
    save?.();
  });

  const send = window.electronBridge!.sendMessageFromView;
  window.electronBridge!.sendMessageFromView = (message) => {
    const completion = send(message);
    const call = message as { type: string; spare?: unknown; preview?: boolean };
    if (call.type === "worktree/cleanup" || (call.type === "worktree/remove" && !call.preview)) {
      cleanupCalls.push({ spare: call.spare, completion });
    }
    return completion;
  };

  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(titled(host, ".project h2", repo)).not.toBeNull(), { timeout: 10_000 });
}

const click = async (element: Element | null | undefined, what = "the control") => {
  expect(element, `${what} is on screen`).toBeTruthy();
  await act(async () => {
    (element as HTMLElement).click();
  });
};

function typeText(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

async function pressSend(): Promise<void> {
  const send = () => click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
  const held = () => host.textContent?.includes("are still being read. Your message is kept");
  const left = () =>
    sent.filter((message) => message.type === "worktree/create").length +
    requests.filter((request) => request.method === "thread/start" || request.method === "turn/start").length;
  const words = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value;
  const [written, before] = [words(), left()];
  await send();
  for (let turn = 0; turn < 30 && written && held() && words() === written && left() === before; turn++) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    if (words() === written && left() === before) await send();
  }
}

async function placeIs(row: "Local" | "Worktree"): Promise<void> {
  await click(host.querySelector(".location-chip"), "location chip");
  const entry = await vi.waitFor(() => {
    const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((item) => item.textContent?.trim() === row);
    expect(found).toBeDefined();
    return found!;
  }, { timeout: 15_000 });
  await click(entry, row);
}

async function startWorktreeChat(prompt: string): Promise<string> {
  const before = started.length;
  const turnsBefore = requests.filter((request) => request.method === "turn/start").length;
  await click(host.querySelector(".new-thread-button"), "new thread");
  await click(titled(host, ".project h2", repo), "project");
  await placeIs("Worktree");
  const area = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    return found!;
  });
  await act(async () => typeText(area, prompt));
  await pressSend();
  await vi.waitFor(() => {
    expect(started.length).toBe(before + 1);
    expect(requests.filter((request) => request.method === "turn/start").length).toBe(turnsBefore + 1);
  }, { timeout: 20_000 });
  return started[before].cwd;
}

const longAgo = (folder: string, year: number) => {
  const stamp = new Date(Date.UTC(year, 0, 1));
  fs.utimesSync(path.dirname(folder), stamp, stamp);
  fs.utimesSync(folder, stamp, stamp);
};

async function startChatAndWaitForCleanup(prompt: string): Promise<string> {
  const before = cleanupCalls.length;
  const checkout = await startWorktreeChat(prompt);
  const call = await vi.waitFor(() => {
    // The pre-fix renderer issues the removal directly and has no cleanup request.
    const found = cleanupCalls.slice(before).find(({ spare }) => spare === checkout || spare === undefined);
    expect(found, "cleanup IPC for the new checkout").toBeDefined();
    return found!;
  }, { timeout: 15_000 });
  await act(async () => { await call.completion; });
  return checkout;
}

async function twoChatsLoadedInSecondWindow(pinOldest = false): Promise<{ one: string; oneId: string; two: string; twoId: string }> {
  await open();
  const one = await startWorktreeChat("first worktree");
  const oneId = started[0].id;
  const two = await startWorktreeChat("second worktree");
  const twoId = started[1].id;
  longAgo(one, 2020);
  longAgo(two, 2021);
  await vi.waitFor(() => {
    const links = prefsStore.read().worktreeThreads as Record<string, unknown> | undefined;
    expect(Boolean(links?.[oneId] && links?.[twoId])).toBe(true);
  });
  await settled();

  if (pinOldest) prefsStore.write({ pinnedThreads: [oneId] });

  // Open the second window on the same project after both chats and keep=2 are saved.
  act(() => root.unmount());
  await settled();
  sent.length = 0;
  requests = [];
  root = createRoot(host);
  await open();
  await vi.waitFor(() => {
    expect(host.querySelector(`[data-thread-id="${oneId}"]`)).not.toBeNull();
    expect(host.querySelector(`[data-thread-id="${twoId}"]`)).not.toBeNull();
    expect(requests.some((request) => request.method === "config/read")).toBe(true);
  }, { timeout: 10_000 });
  return { one, oneId, two, twoId };
}

describe("cross-window worktree cleanup", { timeout: 90_000 }, () => {
  it("removes the oldest unpinned checkout when keep count remains at two", async () => {
    const { one, two } = await twoChatsLoadedInSecondWindow();
    const three = await startChatAndWaitForCleanup("third worktree");
    expect(fs.existsSync(path.join(one, "a.txt"))).toBe(false);
    expect(fs.existsSync(path.join(two, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
  });

  it.each(["disable", "raise the limit", "pin", "missing config", "damaged preferences"] as const)(
    "rechecks protection at the removal boundary: %s (#6318)", async (change) => {
      const { one, oneId, two } = await twoChatsLoadedInSecondWindow();
      beforeAutomaticRemoval = () => {
        switch (change) {
          case "disable": saveDesktopSetting("worktree-auto-cleanup-enabled", false); break;
          case "raise the limit": saveDesktopSetting("worktree-keep-count", 3); break;
          case "pin": prefsStore.write({ pinnedThreads: [oneId] }); break;
          case "missing config": missingConfig = true; break;
          case "damaged preferences": fs.writeFileSync(path.join(dir, "prefs", "prefs.json"), "{"); break;
        }
      };
      const three = await startChatAndWaitForCleanup("third worktree");
      expect(beforeAutomaticRemoval).toBeNull();
      expect(checkedOut()).toContain(one);
      expect(checkedOut()).toContain(three);
      if (change === "pin") expect(checkedOut()).not.toContain(two);
      else expect(checkedOut()).toContain(two);
    },
  );

  it("uses a saved unpin despite the initiating window's stale pin (#6318)", async () => {
    const { one, two } = await twoChatsLoadedInSecondWindow(true);
    prefsStore.write({ pinnedThreads: [] });
    const three = await startChatAndWaitForCleanup("third worktree");
    expect(checkedOut()).not.toContain(one);
    expect(checkedOut()).toContain(two);
    expect(checkedOut()).toContain(three);
  });

  it("automatic cleanup obeys disabling auto-cleanup saved in another window (bug #6318)", async () => {
    const { one, two } = await twoChatsLoadedInSecondWindow();

    // Another window disables automatic cleanup in the shared config after this window loaded.
    saveDesktopSetting("worktree-auto-cleanup-enabled", false);

    const three = await startChatAndWaitForCleanup("third worktree");

    expect(fs.existsSync(path.join(one, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(two, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
    expect(checkedOut()).toContain(one);
  });

  it("automatic cleanup obeys a higher keep count saved in another window (bug #6318)", async () => {
    const { one, two } = await twoChatsLoadedInSecondWindow();

    // Another window raises the keep count to three in the shared config after this window loaded.
    saveDesktopSetting("worktree-keep-count", 3);

    const three = await startChatAndWaitForCleanup("third worktree");

    expect(fs.existsSync(path.join(one, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(two, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
    expect(checkedOut()).toContain(one);
  });

  it("automatic cleanup protects a chat pinned in another window (bug #6318)", async () => {
    const { one, oneId, two } = await twoChatsLoadedInSecondWindow();

    // Another window pins the oldest chat in the shared preferences store after this window loaded.
    prefsStore.write({ pinnedThreads: [oneId] });

    const three = await startChatAndWaitForCleanup("third worktree");

    expect(fs.existsSync(path.join(one, "a.txt"))).toBe(true);
    expect(checkedOut()).toContain(one);
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(two, "a.txt"))).toBe(false);
  });

  it("a pass cut short after a removal keeps that snapshot link (bug #6714)", async () => {
    saveDesktopSetting("worktree-auto-cleanup-enabled", false);
    await open();
    const one = await startWorktreeChat("first worktree");
    const two = await startWorktreeChat("second worktree");
    const three = await startChatAndWaitForCleanup("third worktree");
    const [oneId, twoId] = [started[0].id, started[1].id];
    longAgo(one, 2020);
    longAgo(two, 2021);
    await vi.waitFor(() => expect(Object.keys(prefsStore.read().worktreeThreads as object)).toHaveLength(3));
    let asked: string | null = null;
    // The second chat's status never arrives: the pass stops here, as when the app is ended.
    void new WorktreeCleanup().run({ sourceCwd: repo, otherSources: [], spare: "", running: [], shown: null }, prefsStore,
      async () => ({ config: { desktop: { "worktree-keep-count": 1 } } }), (root) => root ?? checkouts,
      (threadId) => {
        if (threadId === oneId) return Promise.resolve({ result: { thread: { status: { type: "idle" } } } });
        asked = threadId;
        return new Promise(() => {});
      }, () => () => undefined, path.join(dir, "no-agent-home"));
    await vi.waitFor(() => expect(asked).toBe(twoId), { timeout: 30_000 });
    expect(checkedOut()).not.toContain(one);
    expect(checkedOut()).toContain(two);
    expect(checkedOut()).toContain(three);
    const links = prefsStore.read().worktreeThreads as Record<string, { snapshot: string | null }>;
    expect(links[oneId].snapshot).toEqual(expect.stringMatching(/^[0-9a-f]{40,}$/));
  });
});
