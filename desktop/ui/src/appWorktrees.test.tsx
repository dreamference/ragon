// @vitest-environment happy-dom
// Worktrees through the whole window (tracker #3411, #3243): <App /> on a real repository, the project's "New permanent
// worktree" button, chats started in a managed worktree, the clean-up that keeps the newest, and archiving. The main
// process's `git/*` and `worktree/*` messages are answered by the real git and worktree code on folders under one temporary
// directory (desktopMain.testkit.ts); the app-server is the part that is somewhere else, a stand-in that records its requests.
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { Prefs } from "../../electron/src/prefs";
import { BusyTracker } from "../../electron/src/busy";
import { WorktreeCleanup, type CleanupRequest } from "../../electron/src/worktree-cleanup";
import { fakeIndexedDb } from "./indexedDb.fake";
import { bindThread, create } from "../../electron/src/worktree";
import * as realGit from "../../electron/src/git";
import { ACCOUNT_FREE_NODE, installMain, settled, sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-home-"));
const saved = { HOME: process.env.HOME, CODEX_HOME: process.env.CODEX_HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };
beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.CODEX_HOME = path.join(scratchHome, "codex");
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.writeFileSync(process.env.GIT_CONFIG_GLOBAL, "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n");
});
afterAll(() => {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  fs.rmSync(scratchHome, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: realGit.gitEnv() });
/** The folders git has checked out, spelled as this system spells them: git prints `C:/...` on Windows. */
const checkedOut = () => run(repo, "worktree", "list", "--porcelain").split(/\r?\n/)
  .filter((line) => line.startsWith("worktree ")).map((line) => path.normalize(line.slice("worktree ".length)));
/** The element whose title is `title`. Not a `[title="..."]` selector: a Windows path's backslashes are escapes there. */
const titled = (selector: string, title: string) => [...host.querySelectorAll(selector)].find((element) => element.getAttribute("title") === title) ?? null;
type Request = { id: number; method: string; params: Record<string, unknown> };

let host: HTMLDivElement;
let root: Root;
let dir: string;
let repo: string;
let checkouts: string;
let requests: Request[];
let started: { id: string; cwd: string }[];
/** The server's named projects, and what the folder picker answers. */
let projects: unknown[];
/** What the folder picker and the home folder answer, the folder the app was launched for, and the cloud's environments. */
let picked: string;
let launchedFor: string | null;
let cloud: { id: string; label: string }[];
/** The home folder when it is not the picker's, the mode `config.toml` names, and what `prefs/read` answers. */
let homeIs: string | null;
let defaultMode: "local" | "worktree";
let storedPrefs: Record<string, unknown>;
/** Which of the hosts the window is in: the desktop app, or a browser (`ragon web`, whose page brings the same bridge). */
let inBrowser: boolean;
/** App-server methods whose answers wait for a promise; one that is rejected is answered with an error. */
let slow: Record<string, Promise<unknown>>;
/** Answers of the app-server and of the main process that a test gives itself, by method and by message type. */
let appServer: Record<string, (params: Record<string, unknown>) => unknown>;
let mainAnswers: Record<string, (message: Record<string, unknown>) => unknown>;
let sourceGit: Promise<unknown> | undefined;

beforeEach(async () => {
  localStorage.clear();
  // In a browser the node says itself that it has no accounts (the desktop's stand-in answers the same, ACCOUNT_FREE_NODE).
  vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/ragon/v1/setup") ? new Response(JSON.stringify({ accounts: false, local: true })) : new Response("{}", { status: 404 })));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-")));
  repo = path.join(dir, "project");
  checkouts = path.join(dir, "checkouts");
  fs.mkdirSync(repo);
  fs.mkdirSync(checkouts);
  run(repo, "init", "-q");
  fs.writeFileSync(path.join(repo, "a.txt"), "alpha\n");
  run(repo, "add", ".");
  run(repo, "commit", "-q", "-m", "first");
  requests = [];
  started = [];
  projects = [];
  picked = path.join(dir, "elsewhere");
  launchedFor = null;
  cloud = [];
  homeIs = null;
  defaultMode = "local";
  storedPrefs = {};
  slow = {};
  appServer = {};
  mainAnswers = {};
  sourceGit = undefined;
  inBrowser = false;
}, 60_000);
afterEach(async () => {
  act(() => root.unmount());
  await settled(90_000); // a checkout may still be going: 22.1 and 46.4 s on a slow Windows machine (#6978)
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
  vi.unstubAllGlobals();
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}, 120_000);

/** What the main process knows of the turns that run: it sees every message before a window does. */
let busy = new BusyTracker();
const say = (payload: unknown) => {
  const { method, params } = payload as { method?: unknown; params?: unknown };
  if (typeof method === "string") busy.observe(method, params);
  return window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
};
const thread = (id: string, cwd: string) => ({ id, preview: id, cwd, createdAt: 1, updatedAt: 1, name: id, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });

/** The window on the repo, with the app-server stood in for; the worktree settings are what Settings writes into config.toml. */
async function open(keep: number, beforeStart: () => () => Promise<void> = () => async () => {}, inAsk = false, worktreeRoot = checkouts) {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    if (method in appServer) return appServer[method](params);
    switch (method) {
      case "thread/list": return { data: [thread("thread-0", repo), ...started.map((entry) => thread(entry.id, entry.cwd))], nextCursor: null };
      case "thread/read": case "thread/resume": return { thread: thread(String(params.threadId), repo) };
      case "project/list": return { data: projects };
      case "project/create": {
        projects = [...projects, { id: "made-1", name: params.name, roots: params.roots, metadata: params.metadata, position: 0 }];
        return { project: projects[projects.length - 1] };
      }
      case "project/update":
        if (params.roots) projects = projects.map((project, index) => (index === 0 ? { ...(project as object), roots: params.roots } : project));
        return { project: projects[0] };
      case "project/read": return { project: projects[0] };
      case "thread/start": {
        const id = `thread-${started.length + 1}`;
        // A question names no folder: the launcher gives it one of its own under the Ask root.
        const cwd = params.cwd === undefined ? path.join(dir, "ask", `q-${started.length + 1}`) : String(params.cwd);
        started.push({ id, cwd });
        return { thread: { ...thread(id, cwd), ephemeral: params.ephemeral === true } };
      }
      // Over at once: nothing here says later that it ended, and while a turn runs the next message is not a new turn.
      case "turn/start": return { turn: { id: "turn-1", items: [], status: "completed", error: null } };
      case "config/read": return { config: { desktop: { "git-worktree-root": worktreeRoot, "worktree-keep-count": keep, "worktree-auto-cleanup-enabled": true, "ragon-worktree-mode": defaultMode } } };
      case "permissionProfile/list": case "model/list": case "collaborationMode/list": return { data: [] };
      case "configRequirements/read": return { requirements: null };
      case "fs/readDirectory": return { entries: [] };
      default: return {};
    }
  };
  busy = new BusyTracker();
  const cleanup = new WorktreeCleanup();
  const retention = new Prefs(path.join(dir, "retention-prefs"));
  installMain(null, async (message) => {
    if (message.type === "worktree/cleanup") {
      return cleanup.run(message as unknown as CleanupRequest, {
        readWorktreeProtection: () => {
          retention.write({
            pinnedThreads: storedPrefs.pinnedThreads ?? [],
            permanentWorktrees: storedPrefs.permanentWorktrees ?? [],
            worktreeThreads: storedPrefs.worktreeThreads ?? {},
          });
          return retention.readWorktreeProtection();
        },
        write: (values) => {
          Object.assign(storedPrefs, values);
          return retention.write(values);
        },
      }, async () => answers("config/read", {}), (root) => root ?? worktreeRoot, async (threadId) => {
        const params = { threadId, includeTurns: false };
        requests.push({ id: 0, method: "thread/read", params });
        try {
          return { result: await answers("thread/read", params) };
        } catch (error) {
          return { error: { code: error instanceof Error && "code" in error ? error.code : -32000, message: error instanceof Error ? error.message : String(error) } };
        }
      }, (threadId) => (busy.isWorking(threadId) ? null : () => undefined), path.join(dir, "no-agent-home"));
    }
    if (message.type === "test/wait-for-source-git") return sourceGit;
    if (message.type === "prefs/read") return { ...storedPrefs };
    if (message.type === "prefs/write") return Object.assign(storedPrefs, message.values);
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return { cwd: launchedFor };
    if (message.type === "env/list") return { found: [], problems: [] };
    if (message.type === "app/home") return homeIs ?? picked;
    if (message.type === "dialog/open-folder") return picked;
    if (message.type === "folder/check") return fs.existsSync(String(message.dir));
    if (message.type === "git/origin") return run(String(message.dir), "config", "--default", "", "remote.origin.url").trim() || null;
    if (message.type === "project/knowledge-list") return [];
    if (message.type === "project/folder-create") return path.join(dir, "made");
    if (message.type === "cloud/create") throw new Error("no cloud here");
    if (message.type.startsWith("cloud/")) return { enabled: cloud.length > 0, environments: cloud, tasks: [], cursor: null };
    if (message.type === "work/send") {
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      requests.push(request);
      const refuse = (why: unknown) => say({ id: request.id, error: {
        code: why instanceof Error && "code" in why ? why.code : -32000,
        message: why instanceof Error ? why.message : String(why),
      } });
      const answer = () => {
        try {
          say({ id: request.id, result: answers(request.method, request.params) });
        } catch (error) {
          refuse(error);
        }
      };
      if (request.method in slow) void slow[request.method].then(answer, refuse);
      else queueMicrotask(answer);
      return undefined;
    }
    return null;
  // A test's own answers come first; they are no real code, so the clean-up (`settled`) does not wait for one that never comes.
  }, async (message) => (message.type in mainAnswers ? (await mainAnswers[message.type](message)) ?? null : undefined));
  if (inBrowser) delete window.ragonWindowType;
  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  const whileConnecting = beforeStart();
  await act(async () => root.render(<App />));
  await whileConnecting();
  // A window that was sent to Ask meanwhile lists no folders.
  await vi.waitFor(() => expect(titled(".project h2", repo) ?? (inAsk ? host.querySelector(".view-ask") : null), host.innerHTML.slice(0, 1500)).not.toBeNull(), { timeout: 10_000 });
}
const click = async (element: Element | null | undefined, what = "the control") => {
  expect(element, `${what} is on screen: ${host.textContent?.slice(0, 600)}`).toBeTruthy();
  await act(async () => { (element as HTMLElement).click(); });
};
const entries = () => fs.readdirSync(checkouts).filter((name) => fs.existsSync(path.join(checkouts, name))).sort();
/** The finished checkouts under the worktree root: `<root>/<id>/<project name>`, with the repository's file in it. */
const grown = () => entries().flatMap((name) => fs.readdirSync(path.join(checkouts, name)).map((inner) => path.join(checkouts, name, inner))).filter((entry) => fs.existsSync(path.join(entry, "a.txt")));

/** Presses Send, and again while the window asks for that: a new folder's branches and environments are read a moment after it is chosen (#4122). */
async function pressSend(): Promise<void> {
  const send = () => click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
  const held = () => host.textContent?.includes("are still being read. Your message is kept");
  /** What a Send that is not held starts: once there is some, or the notice is an older one's, it is not pressed again. */
  const left = () => sent.filter((message) => /^(cloud\/create|worktree\/create|ask\/upload|work\/attach)$/.test(message.type)).length + requests.filter((request) => /^(thread|turn|review)\/(start|shellCommand)$/.test(request.method)).length;
  const words = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value;
  const [written, before] = [words(), left()];
  await send();
  for (let turn = 0; turn < 30 && written && held() && words() === written && left() === before; turn++) {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
    if (words() === written && left() === before) await send();
  }
}

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}
// A slow Windows machine needed 22.1 and 46.4 s to remove one checkout (#6978).
const until = (check: () => unknown, what: string) => vi.waitFor(() => expect(check(), `${what}: ${JSON.stringify([entries(), grown(), started])}`).toBeTruthy(), { timeout: 90_000 });
/** Where the next chat works: the location chip's menu row. */
const placeIs = async (row: "Local" | "Worktree") => {
  await click(host.querySelector(".location-chip"));
  // The Worktree row appears after the debounced repository lookup and branch read finish.
  const entry = await vi.waitFor(() => {
    const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.trim() === row);
    expect(found, host.textContent?.slice(0, 500)).toBeDefined();
    return found!;
  }, { timeout: 20_000 });
  await click(entry);
};
/** A new chat of the project, in `place`, that sends `text`; resolves with the folder the server was told to work in. */
async function chat(place: "Local" | "Worktree", text: string, from: string | null): Promise<string> {
  const before = started.length;
  await click(host.querySelector(".new-thread-button"));
  if (from) await click(titled(".project h2", from), "the project");
  await placeIs(place);
  const area = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    return found!;
  });
  await act(async () => type(area, text));
  await pressSend();
  await until(() => started.length === before + 1 && requests.filter((request) => request.method === "turn/start").length === before + 1, `chat ${text} started`);
  return started[before].cwd;
}
const archived = async (threadId: string) => {
  const row = await vi.waitFor(() => {
    const found = [...host.querySelectorAll(".row-actions")].find((entry) => entry.parentElement?.textContent?.includes(threadId));
    expect(found).toBeDefined();
    return found!;
  });
  await click(row.querySelector('button[aria-label="Archive"]'));
  await until(() => requests.some((request) => request.method === "thread/archive" && request.params.threadId === threadId), `${threadId} archived`);
};
const deleted = async (threadId: string) => {
  vi.stubGlobal("confirm", () => true);
  const row = host.querySelector(`[data-thread-id="${threadId}"]`);
  await act(async () => { row?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })); });
  await click([...host.querySelectorAll('[role="menuitem"]')].find((entry) => entry.textContent === "Delete for good…"), "Delete for good");
  await until(() => requests.some((request) => request.method === "thread/delete" && request.params.threadId === threadId), `${threadId} deleted`);
};
const longAgo = (folder: string, year: number) => fs.utimesSync(folder, new Date(Date.UTC(year, 0, 1)), new Date(Date.UTC(year, 0, 1)));

// Above every wait of the longest case together, so that the wait that ran out is what a red run names: the permanent
// worktree's case opens the page (10 s), waits five times itself (90 s each), starts three chats (20 + 1 + 90 s each)
// and archives two (1 + 90 s each), 975 s in all, and Git's own time comes on top. A wait that fails ends its case at once.
describe("worktrees", { timeout: 1_200_000 }, () => {
  it("names the conflicting path and keeps the chat in its older worktree (#5973)", async () => {
    await open(4);
    const checkout = await chat("Worktree", "prepare a change", repo);
    const older = run(checkout, "rev-parse", "HEAD").trim();
    fs.writeFileSync(path.join(checkout, "a.txt"), "worktree edit\n");
    fs.writeFileSync(path.join(repo, "newer.txt"), "local commit\n");
    run(repo, "add", "newer.txt");
    run(repo, "commit", "-qm", "advance local branch");
    const newer = run(repo, "rev-parse", "HEAD").trim();
    expect(newer).not.toBe(older);
    await act(async () => {
      say({ method: "turn/completed", params: { threadId: started[0].id, turn: { id: "turn-1", items: [], status: "completed", error: null } } });
    });
    const handoff = () => [...host.querySelectorAll<HTMLButtonElement>(".worktree-header button")]
      .find((entry) => entry.textContent === "Hand off" && !entry.disabled);
    await until(handoff, "the chat can hand off");
    await click(handoff());
    await click([...host.querySelectorAll('[role="menuitem"]')].find((entry) => entry.textContent === "To the local checkout"));
    await until(() => host.textContent?.includes("The destination already contains newer.txt."), "the conflicting local path is shown");
    expect(host.querySelector(".worktree-header .location.worktree")?.getAttribute("title")).toBe(checkout);
    expect(run(repo, "branch", "--show-current").trim()).toBe("main");
    expect(run(repo, "rev-parse", "HEAD").trim()).toBe(newer);
    expect(fs.readFileSync(path.join(repo, "newer.txt"), "utf8")).toBe("local commit\n");
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha\n");
    expect(run(checkout, "rev-parse", "HEAD").trim()).toBe(older);
    expect(fs.readFileSync(path.join(checkout, "a.txt"), "utf8")).toBe("worktree edit\n");
  });

  it("finds an element by a title that is a Windows path (tracker #3794)", () => {
    // On every system, so that a [title="..."] selector, which reads the backslashes as escapes, is not only seen on Windows.
    const windowsPath = String.raw`C:\Users\user\0c4f\project`;
    const button = host.appendChild(document.createElement("button"));
    button.title = windowsPath;
    expect(titled("button", windowsPath)).toBe(button);
  });

  it("the project's New permanent worktree button makes a checkout that archiving and the clean-up leave alone (#3411)", async () => {
    await open(1);
    await click(host.querySelector(".project h2"));
    await click(host.querySelector('button[aria-label="New permanent worktree"]'));
    await until(() => grown().length === 1, "the permanent worktree is made");
    const [permanent] = grown();
    // The folder is on disk a moment before the page has switched to it, and a chat works where the page is.
    await until(() => titled(".project.permanent button", permanent), "the page has the permanent worktree");
    expect(fs.readFileSync(path.join(permanent, "a.txt"), "utf8")).toBe("alpha\n");
    expect(checkedOut()).toContain(permanent);
    // The oldest checkout on disk: the clean-up would take it first if it did not know it is permanent.
    longAgo(permanent, 2019);

    // A chat that works in it, archived: the folder stays.
    expect(await chat("Local", "work in the permanent one", null)).toBe(permanent);
    await archived(started[0].id);
    expect(fs.existsSync(path.join(permanent, "a.txt"))).toBe(true);

    // Two chats in managed worktrees with the keep count at one: the first one's checkout goes, the permanent one does not.
    const first = await chat("Worktree", "first managed", repo);
    await until(() => grown().length === 2, "the first managed worktree is made");
    const second = await chat("Worktree", "second managed", repo);
    await until(() => !fs.existsSync(path.join(first, "a.txt")), "the older managed worktree is cleaned up");
    expect(fs.existsSync(path.join(second, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(permanent, "a.txt"))).toBe(true);
    expect(checkedOut()).toContain(permanent);

    // Archiving the chat of a managed worktree takes its checkout away, the permanent one is still there.
    await archived(started[started.length - 1].id);
    await until(() => !fs.existsSync(path.join(second, "a.txt")), "the archived chat's managed worktree is removed");
    expect(fs.existsSync(path.join(permanent, "a.txt"))).toBe(true);
  });

  /** Holds a message to the main process (`worktree/create`; for `dir` only, when given) back until the test lets it go, or fails it. */
  function holdCreate(type = "worktree/create", dir: string | null = null): { make: () => void; fail: (why: string) => void } {
    const main = window.electronBridge!;
    const send = main.sendMessageFromView.bind(main);
    let make = () => {};
    let fail = (_why: string) => {};
    const held = new Promise<void>((resolve, reject) => { make = resolve; fail = (why) => reject(new Error(why)); });
    main.sendMessageFromView = async (message: unknown) => {
      const asked = message as { type: string; dir?: string };
      if (asked.type === type && (dir === null || asked.dir === dir)) await held;
      return send(message);
    };
    return { make, fail };
  }
  /** Types `text` into the composer and sends it. */
  async function sendNow(text: string): Promise<HTMLTextAreaElement> {
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => type(area, text));
    await pressSend();
    return area;
  }

  it("a message sent while the permanent worktree is being made waits for it, and then works there (#3795)", async () => {
    await open(4);
    await click(host.querySelector(".project h2"));
    const creation = holdCreate();
    await click(host.querySelector('button[aria-label="New permanent worktree"]'));
    const area = await sendNow("in the new one");
    await until(() => host.textContent?.includes("still being made"), "the send is refused with its reason");
    expect(started).toEqual([]);
    expect(area.value).toBe("in the new one");

    await act(async () => creation.make());
    await until(() => titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
    await sendNow("in the new one");
    await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
    expect(started.map((chat) => chat.cwd)).toEqual([grown()[0]]);
  });

  it("a permanent worktree that cannot be made leaves the chat where it was (#3795)", async () => {
    await open(4);
    await click(host.querySelector(".project h2"));
    const creation = holdCreate();
    await click(host.querySelector('button[aria-label="New permanent worktree"]'));
    await act(async () => creation.fail("no room for a worktree"));
    await until(() => host.textContent?.includes("no room for a worktree"), "the failure is said");
    await sendNow("still here");
    await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
    expect(started.map((chat) => chat.cwd)).toEqual([repo]);
  });

  const gitFork = () => host.querySelector('button[aria-label="New permanent worktree"]');
  const openChat = () => click([...host.querySelectorAll(".project:not(.permanent) .thread-title, .project:not(.permanent) .thread")].find((element) => element.textContent?.includes("thread-0")), "the chat thread-0");
  const press = (key: string, more: KeyboardEventInit = {}) => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, ...more })); });
  /** The folder group's header for the repository (a named project's header comes first and is another thing). */
  const folderHeader = () => titled(".project h2", repo);
  /** The folder of every chat that was given a message, by the requests the server got. */
  const toldIn = () => requests.filter((request) => ["turn/start", "thread/shellCommand", "review/start"].includes(request.method))
    .map((request) => started.find((chat) => chat.id === request.params.threadId)?.cwd ?? repo);
  /** Lets the held creation go and waits for the page to have the checkout. */
  async function finish(creation: { make: () => void }): Promise<string> {
    await act(async () => creation.make());
    await until(() => grown().length === 1 && titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
    return grown()[0];
  }

  it("an open chat is left for a new one while its permanent worktree is being made (#3795)", async () => {
    await open(4);
    await openChat();
    const creation = holdCreate();
    await click(gitFork());
    await sendNow("in the new one");
    expect(toldIn()).toEqual([]);
    const made = await finish(creation);
    await sendNow("in the new one");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(toldIn()).toEqual([made]);
  });

  it("New chat while the permanent worktree is being made still waits for it (#3795)", async () => {
    await open(4);
    await openChat();
    const creation = holdCreate();
    await click(gitFork());
    await click(host.querySelector('.section-head button[aria-label="Add a chat"]'), "Add a chat");
    await sendNow("in the new one");
    expect(toldIn()).toEqual([]);
    expect(started).toEqual([]);
    const made = await finish(creation);
    await sendNow("in the new one");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(toldIn()).toEqual([made]);
  });

  it("/init picked from the completion menu waits for the permanent worktree (#3795)", async () => {
    await open(4);
    await click(host.querySelector(".project h2"));
    const creation = holdCreate();
    await click(gitFork());
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => type(area, "/init"));
    const entry = [...host.querySelectorAll('[role="option"]')].find((element) => element.textContent?.includes("init"));
    expect(entry, `/init is in the menu: ${host.querySelector('[role="listbox"]')?.textContent}`).toBeTruthy();
    await act(async () => { entry!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
    await until(() => host.textContent?.includes("still being made"), "the command is refused with its reason");
    expect(area.value).toBe("/init");
    expect(started).toEqual([]);
    expect(toldIn()).toEqual([]);

    const made = await finish(creation);
    await pressSend();
    await until(() => toldIn().length === 1, "/init is sent");
    expect(toldIn()).toEqual([made]);
  });

  /** A permanent worktree already made, listed under Permanent worktrees. */
  async function permanent(): Promise<string> {
    await click(folderHeader());
    await click(gitFork());
    await until(() => grown().length === 1 && titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
    return grown()[0];
  }
  const elsewhere = () => { const folder = path.join(dir, "elsewhere"); fs.mkdirSync(folder, { recursive: true }); return folder; };
  /** A named project whose folder is `repo`, chosen as where the next chat starts. */
  async function chooseNamedProject(): Promise<void> {
    await until(() => host.querySelector(".server-project h2"), "the named project is listed");
    await click(host.querySelector(".server-project h2"));
  }
  const named = () => [{ id: "p1", name: "Named", roots: [{ path: repo }], metadata: {}, position: 0 }];

  it("reopens a permanent worktree at the source subdirectory (#5650)", async () => {
    repo = path.join(repo, "nested");
    fs.mkdirSync(repo);
    fs.writeFileSync(path.join(repo, "b.txt"), "nested\n");
    run(repo, "add", "b.txt");
    run(repo, "commit", "-qm", "Add nested project");
    await open(4);
    const made = await permanent();
    const nested = path.join(made, "nested");
    await sendNow("from the new checkout");
    await until(() => toldIn().length === 1, "the first message is sent");
    expect(toldIn()).toEqual([nested]);
    await settled();

    act(() => root.unmount());
    root = createRoot(host);
    await open(4);
    await until(() => titled(".project.permanent button", made), "the saved worktree is listed");
    await click(titled(".project.permanent button", made));
    await sendNow("from the saved checkout");
    await until(() => toldIn().length === 2, "the second message is sent");
    expect(toldIn()).toEqual([nested, nested]);
  });

  it("Undo Archive restores the managed checkout and Redo removes it (#5657)", async () => {
    await open(4);
    const own = await chat("Worktree", "work in the checkout", repo);
    const id = started[0].id;
    const edited = "edited in the checkout\n";
    fs.writeFileSync(path.join(own, "a.txt"), edited);
    appServer["thread/unarchive"] = () => ({ thread: thread(id, own) });

    await archived(id);
    await until(() => !fs.existsSync(own), "Archive removes the checkout");
    await act(async () => settled());

    await press("z");
    await until(() => host.textContent?.includes("Undone: archive."), "Undo finishes");
    expect(grown()).toHaveLength(1);
    const [restored] = grown();
    expect(fs.readFileSync(path.join(restored, "a.txt"), "utf8")).toBe(edited);

    await press("z", { shiftKey: true });
    await until(() => host.textContent?.includes("Redone: archive."), "Redo finishes");
    await until(() => !fs.existsSync(restored), "Redo removes the restored checkout");
  });

  it("Undo Archive brings every chat back when a checkout cannot be restored (bug #6602)", async () => {
    await open(4);
    const own = await chat("Worktree", "work in the checkout", repo);
    const first = started[0].id;
    fs.writeFileSync(path.join(own, "a.txt"), "edited in the checkout\n");
    await chat("Local", "work beside it", repo);
    const second = started[1].id;
    appServer["thread/unarchive"] = ({ threadId }) => ({ thread: thread(String(threadId), repo) });
    mainAnswers["worktree/restore"] = () => { throw new Error("the source checkout is gone"); };

    for (const id of [first, second]) {
      const row = host.querySelector(`.sidebar .thread-row[data-thread-id="${id}"] button.thread`);
      expect(row, `the row of ${id}`).toBeTruthy();
      await act(async () => { row!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true })); });
    }
    await click([...host.querySelectorAll("button")].find((entry) => entry.title.startsWith("Archive the chosen chats")), "the choice's Archive");
    await until(() => !fs.existsSync(own), "Archive removes the checkout");
    await act(async () => settled());

    await press("z");
    await until(() => requests.filter((request) => request.method === "thread/unarchive").length === 2, "both chats are unarchived");
    expect(requests.filter((request) => request.method === "thread/unarchive").map((request) => request.params.threadId)).toEqual([first, second]);
    await until(() => host.textContent?.includes("Undone: archive 2 chats."), "Undo finishes");
    expect(host.textContent).toContain("the source checkout is gone");
    for (const id of [first, second]) expect(host.querySelector(`.thread-row[data-thread-id="${id}"]`), id).toBeTruthy();
    // The saved work stays with the chat, so Restore can be asked for again.
    expect((storedPrefs.worktreeThreads as Record<string, { snapshot: string | null }>)[first].snapshot).toBeTruthy();
  });

  it("a permanent worktree clicked with a chat open starts a new chat there (#3795)", async () => {
    await open(4);
    const made = await permanent();
    await openChat();
    await click(titled(".project.permanent button", made));
    await sendNow("in the permanent one");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(toldIn()).toEqual([made]);
  });

  it("a permanent worktree clicked with a named project chosen starts the chat there (#3795)", async () => {
    projects = named();
    await open(4);
    const made = await permanent();
    await chooseNamedProject();
    await click(titled(".project.permanent button", made));
    await sendNow("in the permanent one");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(toldIn()).toEqual([made]);
  });

  it("a folder's header clicked with a chat open starts a new chat in that folder (#3874)", async () => {
    await open(4);
    await openChat();
    await click(folderHeader());
    await sendNow("a new one");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(started.map((chat) => chat.cwd)).toEqual([repo]);
  });

  /** With a named project chosen, `choose` another folder: the next chat must start in that folder. */
  async function leavesNamedProject(choose: (folder: string) => Promise<void>, expected: (folder: string) => string): Promise<void> {
    projects = named();
    const folder = elsewhere();
    await open(4);
    await chooseNamedProject();
    await choose(folder);
    await sendNow("over there");
    await until(() => started.length === 1, "a chat is started");
    expect(started.map((chat) => chat.cwd)).toEqual([expected(folder)]);
  }

  it("a standalone chat leaves the named project that was chosen (#3874)", async () => {
    await leavesNamedProject(async () => { await sendNow("/chat"); }, (folder) => folder);
  });

  it("a folder picked in the command palette leaves the named project that was chosen (#3874)", async () => {
    const folder = elsewhere();
    projects = [{ id: "p1", name: "Named", roots: [{ path: folder }], metadata: {}, position: 0 }];
    await open(4);
    await chooseNamedProject();
    await press("k");
    const box = host.querySelector<HTMLInputElement>(".command-menu input")!;
    await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, repo); box.dispatchEvent(new Event("input", { bubbles: true })); });
    const entry = [...host.querySelectorAll('[role="option"]')].find((element) => element.querySelector(".kind.project") !== null && element.querySelector(".command-detail")?.textContent === repo);
    expect(entry, "the folder is in the palette").toBeTruthy();
    // The palette takes its entry on the mouse's press, before the box loses focus.
    await act(async () => { entry!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
    await sendNow("over there");
    await until(() => started.length === 1, "a chat is started");
    expect(started.map((chat) => chat.cwd)).toEqual([repo]);
  });

  it("Open folder leaves the named project that was chosen (#3874)", async () => {
    await leavesNamedProject(async () => { await press("o"); }, (folder) => folder);
  });

  it("a link's folder leaves the named project that was chosen (#3874)", async () => {
    await leavesNamedProject(async (folder) => {
      await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: folder, thread: null, page: null } } })); });
    }, (folder) => folder);
  });

  /** How many checkouts the page asked the main process for. */
  const asksForCheckout = () => sent.filter((message) => message.type === "worktree/create").length;
  /** Sends the first message of the new chat on screen; resolves with the folder its chat was started in. */
  async function firstMessage(): Promise<string> {
    await sendNow("the first message");
    await until(() => toldIn().length === 1, "the message is sent");
    expect(started).toHaveLength(1);
    return started[0].cwd;
  }
  const chip = () => host.querySelector(".location-chip")?.textContent ?? "";
  /** The repository's new chat with `mode` picked, as the user left it. */
  async function modeInRepo(mode: "Local" | "Worktree"): Promise<void> {
    await click(folderHeader());
    await placeIs(mode);
  }
  /** The two ways to a permanent worktree: made now, or picked from the list with another folder's chat on screen. */
  const ways: Record<"new" | "listed", () => Promise<string>> = {
    new: permanent,
    listed: async () => {
      const made = await permanent();
      await openChat();
      await click(titled(".project.permanent button", made));
      return made;
    },
  };

  describe.each(["new", "listed"] as const)("the first message of a %s permanent worktree (#3795)", (way) => {
    it.each(["Local", "Worktree"] as const)("works in it with %s already chosen", async (mode) => {
      await open(4);
      await modeInRepo(mode);
      const made = await ways[way]();
      expect(await firstMessage()).toBe(made);
      expect(asksForCheckout()).toBe(1);
      expect(grown()).toEqual([made]);
    });

    it("works in a worktree of its own when Worktree is picked afterwards", async () => {
      await open(4);
      await modeInRepo("Worktree");
      const made = await ways[way]();
      await placeIs("Worktree");
      const cwd = await firstMessage();
      expect(cwd).not.toBe(made);
      expect(grown()).toContain(cwd);
      expect(asksForCheckout()).toBe(2);
    });

    it("works in it when the mode is changed to Worktree and back to Local", async () => {
      await open(4);
      const made = await ways[way]();
      await placeIs("Worktree");
      await placeIs("Local");
      expect(await firstMessage()).toBe(made);
      expect(asksForCheckout()).toBe(1);
    });

    it("works in it with a cloud environment already chosen", async () => {
      cloud = [{ id: "env-1", label: "Spark" }];
      await open(4);
      await click(folderHeader());
      await click(host.querySelector(".location-chip"));
      const entry = await vi.waitFor(() => {
        const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
        expect(found).toBeDefined();
        return found!;
      });
      await click(entry);
      expect(chip()).toContain("Cloud");
      const made = await ways[way]();
      await sendNow("the first message");
      expect(sent.filter((message) => message.type === "cloud/create")).toEqual([]);
      await until(() => toldIn().length === 1, "the message is sent");
      expect(started.map((chat) => chat.cwd)).toEqual([made]);
      expect(asksForCheckout()).toBe(1);
    });
  });

  it("Worktree picked while the permanent worktree is being made is kept (#3795)", async () => {
    await open(4);
    await click(folderHeader());
    const creation = holdCreate();
    await click(gitFork());
    await placeIs("Worktree");
    const made = await finish(creation);
    expect(chip()).toContain("Worktree");
    expect(await firstMessage()).not.toBe(made);
    expect(asksForCheckout()).toBe(2);
  });

  it("Worktree stays the choice for the repository after a permanent worktree was chosen (#3795)", async () => {
    await open(4);
    await modeInRepo("Worktree");
    const made = await permanent();
    expect(chip()).toContain("Local");
    await click(folderHeader());
    expect(chip()).toContain("Worktree");
    const cwd = await firstMessage();
    expect([repo, made]).not.toContain(cwd);
    expect(asksForCheckout()).toBe(2);
  });

  it("a permanent worktree that cannot be made leaves Worktree chosen for the repository (#3795)", async () => {
    await open(4);
    await modeInRepo("Worktree");
    const creation = holdCreate();
    await click(gitFork());
    await act(async () => creation.fail("no room for a worktree"));
    await until(() => host.textContent?.includes("no room for a worktree"), "the failure is said");
    expect(chip()).toContain("Worktree");
  });

  it("a permanent worktree opened as a folder is worked in with Worktree already chosen (#3795)", async () => {
    await open(4);
    await modeInRepo("Worktree");
    const made = await permanent();
    await click(folderHeader());
    picked = made;
    await press("o");
    expect(await firstMessage()).toBe(made);
    expect(asksForCheckout()).toBe(1);
  });

  const follow = (link: { cwd?: string; origin?: string; prompt?: string; page?: string; thread?: string; send?: boolean; automationRun?: string }) =>
    act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: null, thread: null, page: null, ...link } } })); });
  it("warns for siblings in one checkout and excludes a linked worktree (#5925)", async () => {
    const current = path.join(repo, "current");
    const sibling = path.join(repo, "sibling");
    const linked = path.join(dir, "linked");
    fs.mkdirSync(current);
    fs.mkdirSync(sibling);
    run(repo, "worktree", "add", "-q", "--detach", linked);
    const chats = [
      thread("thread-0", repo),
      thread("current", current),
      { ...thread("sibling", sibling), status: { type: "active", activeFlags: [] } },
      { ...thread("separate", linked), status: { type: "active", activeFlags: [] } },
    ];
    appServer["thread/list"] = () => ({ data: chats, nextCursor: null });
    appServer["thread/read"] = appServer["thread/resume"] = ({ threadId }) => ({
      thread: chats.find((chat) => chat.id === threadId),
    });

    await open(4);
    await follow({ thread: "current", page: "work" });
    await settle();
    const warning = host.querySelector(".checkout-clash");
    expect(warning?.textContent).toContain("Another chat is working in this checkout: sibling");
    expect(warning?.textContent).not.toContain("separate");
  });

  it("warns a new chat of work in a sibling folder of its checkout (#5925)", async () => {
    const current = path.join(repo, "current");
    const sibling = path.join(repo, "sibling");
    fs.mkdirSync(current);
    fs.mkdirSync(sibling);
    const chats = [thread("thread-0", repo), { ...thread("sibling", sibling), status: { type: "active", activeFlags: [] } }];
    appServer["thread/list"] = () => ({ data: chats, nextCursor: null });
    appServer["thread/read"] = appServer["thread/resume"] = ({ threadId }) => ({ thread: chats.find((chat) => chat.id === threadId) });

    await open(2);
    await follow({ cwd: current, page: "work" });
    await settle();
    expect(host.querySelector(".checkout-clash")?.textContent).toContain("Another chat is working in this checkout: sibling");
  });

  const startedWith = () => requests.filter((request) => request.method === "thread/start").map((request) => ({ cwd: request.params.cwd, projectId: request.params.projectId ?? null }));
  const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  const REMOTE = "https://example.invalid/team/project.git";
  /** A link's two ways to name a folder, the message its lookup waits on, and the folder it names. */
  const lookups = {
    folder: { type: "folder/check", link: () => ({ cwd: elsewhere() }), names: () => elsewhere() },
    remote: { type: "git/origin", link: () => { run(repo, "remote", "add", "origin", REMOTE); return { origin: REMOTE }; }, names: () => repo },
  };

  describe.each(["folder", "remote"] as const)("a link whose %s is looked up slowly (#3874)", (kind) => {
    /** A named project in a third folder, so that neither the link's folder nor the repository can be taken for it. */
    const third = () => { const folder = path.join(dir, "third"); fs.mkdirSync(folder, { recursive: true }); projects = [{ id: "p1", name: "Named", roots: [{ path: folder }], metadata: {}, position: 0 }]; return folder; };

    it("does not replace a named project chosen meanwhile", async () => {
      const folder = third();
      await open(4);
      const lookup = holdCreate(lookups[kind].type);
      await follow(lookups[kind].link());
      await chooseNamedProject();
      await act(async () => lookup.make());
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: folder, projectId: "p1" }]);
    });

    it("does not replace a folder chosen meanwhile", async () => {
      await open(4);
      const lookup = holdCreate(lookups[kind].type);
      await follow(lookups[kind].link());
      picked = path.join(dir, "picked");
      fs.mkdirSync(picked);
      await press("o");
      await act(async () => lookup.make());
      expect(await firstMessage()).toBe(picked);
    });

    it("keeps its prompt until the folder is known, and then works there", async () => {
      third();
      await open(4);
      await chooseNamedProject();
      const lookup = holdCreate(lookups[kind].type);
      await follow({ ...lookups[kind].link(), prompt: "from the link" });
      expect(composer().value).toBe("from the link");
      await pressSend();
      expect(startedWith()).toEqual([]);
      await until(() => host.textContent?.includes("still being looked up"), "the send is refused with its reason");
      expect(composer().value).toBe("from the link");
      await sendNow("/init now");
      expect(composer().value).toBe("/init now");
      expect(startedWith()).toEqual([]);
      await act(async () => lookup.make());
      expect(await firstMessage()).toBe(lookups[kind].names());
      expect(startedWith()[0].projectId).toBeNull();
    });

    it("sends nothing when it is not found, until a place is chosen", async () => {
      await open(4);
      await click(folderHeader());
      await follow(kind === "folder" ? { cwd: path.join(dir, "gone"), prompt: "from the link" } : { origin: REMOTE, prompt: "from the link" });
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
      await pressSend();
      expect(startedWith()).toEqual([]);
      await until(() => host.textContent?.includes("Choose a folder or a project"), "the failure is said");
      await click(host.querySelector(".new-thread-button"));
      await pressSend();
      expect(startedWith()).toEqual([]);
      expect(composer().value).toBe("from the link");
      await click(folderHeader());
      await pressSend();
      await until(() => toldIn().length === 1, "the message is sent");
      expect(startedWith()).toEqual([{ cwd: repo, projectId: null }]);
    });

    it("leaves an open chat alone, and is where the next new chat starts", async () => {
      await open(4);
      const lookup = holdCreate(lookups[kind].type);
      await follow(lookups[kind].link());
      await openChat();
      await sendNow("to the open chat");
      await until(() => toldIn().length === 1, "the open chat has its message");
      expect(started).toEqual([]);
      await act(async () => lookup.make());
      await click(host.querySelector(".new-thread-button"));
      await sendNow("a new one");
      await until(() => started.length === 1, "a chat is started");
      expect(started[0].cwd).toBe(lookups[kind].names());
    });
  });

  it("of two links the later one counts, whichever is found first (#3874)", async () => {
    const first = elsewhere();
    const second = path.join(dir, "second");
    fs.mkdirSync(second);
    await open(4);
    const slow = holdCreate("folder/check", first);
    await follow({ cwd: first });
    await follow({ cwd: second });
    await act(async () => slow.make());
    expect(await firstMessage()).toBe(second);
  });

  it("a link's prompt goes when a later link names another folder, and words of the user's own stay (#3874)", async () => {
    const first = elsewhere();
    const second = path.join(dir, "second");
    fs.mkdirSync(second);
    await open(4);
    await follow({ cwd: first, prompt: "for the first folder" });
    await follow({ cwd: second });
    expect(composer().value).toBe("");
    await act(async () => type(composer(), "my own words"));
    await follow({ cwd: first });
    expect(composer().value).toBe("my own words");
    await pressSend();
    await until(() => toldIn().length === 1, "the message is sent");
    expect(started.map((chat) => chat.cwd)).toEqual([first]);
  });

  it("a prompt with no folder is not moved to the folder of an earlier link (#3874)", async () => {
    await open(4);
    await click(folderHeader());
    const slow = holdCreate("folder/check");
    await follow({ cwd: elsewhere() });
    await follow({ prompt: "no folder named" });
    await act(async () => slow.make());
    expect(await firstMessage()).toBe(repo);
  });

  it("a link followed while a permanent worktree is being made is where the next chat starts (#3795, #3874)", async () => {
    await open(4);
    const creation = holdCreate();
    const lookup = holdCreate("folder/check");
    await click(gitFork());
    // The repository itself: the place looks the same as the one the permanent worktree was asked from.
    await follow({ cwd: repo, prompt: "from the link" });
    await finish(creation);
    await sendNow("too early");
    expect(startedWith()).toEqual([]);
    await act(async () => lookup.make());
    expect(await firstMessage()).toBe(repo);
  });

  it("a permanent worktree asked for after a link is where the next chat starts (#3795, #3874)", async () => {
    await open(4);
    const lookup = holdCreate("folder/check");
    await follow({ cwd: elsewhere() });
    const made = await permanent();
    await act(async () => lookup.make());
    expect(await firstMessage()).toBe(made);
  });

  it("a standalone chat whose home folder is found late does not replace a newer choice (#3874)", async () => {
    elsewhere();
    await open(4);
    const lookup = holdCreate("app/home");
    await sendNow("/chat");
    await click(folderHeader());
    await act(async () => lookup.make());
    expect(await firstMessage()).toBe(repo);
  });

  it("a folder made late for a project does not replace a newer choice (#3874)", async () => {
    projects = [{ id: "p1", name: "Named", roots: [], metadata: {}, position: 0 }];
    await open(4);
    const making = holdCreate("project/folder-create");
    await until(() => host.querySelector('button[aria-label="Project Named"]'), "the named project is listed");
    await click(host.querySelector('button[aria-label="Project Named"]'));
    await click([...host.querySelectorAll('[role="menuitem"]')].find((element) => element.textContent === "Add folder"), "Add folder");
    await until(() => requests.some((request) => request.method === "project/read"), "the folder is asked for");
    await click(folderHeader());
    await act(async () => making.make());
    await until(() => requests.some((request) => request.method === "project/update"), "the project has its folder");
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
    expect(await firstMessage()).toBe(repo);
  });

  it("the folder the app was launched for does not replace the one a link named meanwhile (#3874)", async () => {
    launchedFor = repo;
    const folder = elsewhere();
    await open(4, () => {
      const connecting = holdCreate("work/target");
      return async () => {
        await follow({ cwd: folder });
        await act(async () => connecting.make());
      };
    });
    expect(await firstMessage()).toBe(folder);
  });

  /** A folder under the test's own directory. */
  const folderNamed = (name: string) => { const folder = path.join(dir, name); fs.mkdirSync(folder, { recursive: true }); return folder; };
  /** A little while, for an answer that must change nothing. */
  const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
  /** A promise the test settles itself. */
  const later = () => {
    let make = () => {};
    let fail = (_why: string) => {};
    const promise = new Promise<void>((resolve, reject) => { make = resolve; fail = reject; });
    promise.catch(() => {});
    return { promise, make: () => act(async () => make()), fail: (why: string) => act(async () => fail(why)) };
  };
  const bare = () => [{ id: "p1", name: "Named", roots: [], metadata: {}, position: 0 }];
  /** The ways to the next chat whose place is known only when an answer comes, and what that answer is to. */
  const slowWays = {
    "a standalone chat": {
      type: "app/home", prepare: () => { homeIs = folderNamed("home"); }, place: () => ({ cwd: folderNamed("home"), projectId: null }),
      go: () => press("o", { altKey: true }), whenFailed: null,
    },
    "a link's folder": {
      type: "folder/check", prepare: () => {}, place: () => ({ cwd: folderNamed("linked"), projectId: null }),
      go: () => follow({ cwd: folderNamed("linked") }), whenFailed: null,
    },
    "a link's remote": {
      type: "git/origin", prepare: () => { run(repo, "remote", "add", "origin", REMOTE); }, place: () => ({ cwd: repo, projectId: null }),
      go: () => follow({ origin: REMOTE }), whenFailed: null,
    },
    "a project's Add folder": {
      type: "project/folder-create", prepare: () => { projects = bare(); }, place: () => ({ cwd: path.join(dir, "made"), projectId: "p1" }),
      go: async () => {
        await click(host.querySelector('button[aria-label="Project Named"]'));
        await click([...host.querySelectorAll('[role="menuitem"]')].find((element) => element.textContent === "Add folder"), "Add folder");
      },
      whenFailed: null,
    },
    "the default task folder": {
      type: "app/home", prepare: () => { homeIs = folderNamed("home"); }, place: () => ({ cwd: path.join(folderNamed("home"), "Documents", "Ragon"), projectId: null }),
      go: async () => {
        await click(host.querySelector(".new-thread-button"));
        await click(host.querySelector(".project-chip"));
        await click([...host.querySelectorAll('[role="menuitem"]')].find((element) => element.textContent?.startsWith("New task in a folder")), "New task in a folder");
        await click(host.querySelector(".task-folder-dialog button.primary"), "Use the default folder");
      },
      whenFailed: null,
    },
    // A worktree that cannot be made leaves its project as the place, as before (#3795).
    "a new permanent worktree": {
      type: "worktree/create", prepare: () => {}, place: () => ({ cwd: grown()[0], projectId: null }),
      go: () => click(gitFork()), whenFailed: () => ({ cwd: repo, projectId: null }),
    },
  };
  type SlowWay = keyof typeof slowWays;
  /** Opens the window with the chat thread-0 on screen and `way` asked for, its answer held back. */
  async function asked(way: SlowWay): Promise<{ make: () => Promise<void>; fail: (why: string) => Promise<void> }> {
    slowWays[way].prepare();
    await open(4);
    if (projects.length) await until(() => host.querySelector('button[aria-label="Project Named"]'), "the named project is listed");
    await openChat();
    const answer = holdCreate(slowWays[way].type, way === "a link's folder" ? folderNamed("linked") : null);
    await slowWays[way].go();
    return {
      make: async () => { await act(async () => answer.make()); await arrived(way); },
      fail: async (why) => { await act(async () => answer.fail(why)); await settle(); },
    };
  }
  /** Waits until what `way` asked for has been made; the git command of a worktree takes a moment. */
  const arrived = async (way: SlowWay) => {
    if (way === "a new permanent worktree") await until(() => grown().length === 1 && titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
    await settle();
  };
  const nothingSent = () => { expect(startedWith()).toEqual([]); expect(toldIn()).toEqual([]); };

  describe.each(Object.keys(slowWays) as SlowWay[])("where the first message goes after %s (#3795, #3874)", (way) => {
    it("nothing is sent before the place is known, not to the chat that was open either, and then it is sent there", async () => {
      const answer = await asked(way);
      await sendNow("too early");
      await settle();
      nothingSent();
      expect(composer().value).toBe("too early");
      await answer.make();
      await firstMessage();
      expect(startedWith()).toEqual([slowWays[way].place()]);
    });

    it("when it fails, nothing goes to the place left behind", async () => {
      const answer = await asked(way);
      await answer.fail("it cannot be had");
      const { whenFailed } = slowWays[way];
      if (whenFailed === null) {
        await sendNow("after the failure");
        await settle();
        nothingSent();
        await until(() => host.textContent?.includes("Choose a folder or a project"), "the reason is said");
        await click(folderHeader());
      }
      await firstMessage();
      expect(startedWith()).toEqual([whenFailed?.() ?? { cwd: repo, projectId: null }]);
    });

    it("a folder chosen meanwhile wins over the late answer", async () => {
      const answer = await asked(way);
      picked = folderNamed("chosen");
      await press("o");
      await answer.make();
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: picked, projectId: null }]);
    });

    it("a folder chosen meanwhile is worked in before the late answer comes, and stays when that fails", async () => {
      const answer = await asked(way);
      picked = folderNamed("chosen");
      await press("o");
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: picked, projectId: null }]);
      await answer.fail("it cannot be had");
      await click(host.querySelector(".new-thread-button"));
      await sendNow("another one");
      await until(() => started.length === 2, "a second chat is started");
      expect(started[1].cwd).toBe(picked);
    });

    it.each(["first", "last"] as const)("wins over an older link that is answered %s", async (order) => {
      slowWays[way].prepare();
      await open(4);
      if (projects.length) await until(() => host.querySelector('button[aria-label="Project Named"]'), "the named project is listed");
      const link = holdCreate("folder/check", folderNamed("older link"));
      await follow({ cwd: folderNamed("older link") });
      const answer = holdCreate(slowWays[way].type, way === "a link's folder" ? folderNamed("linked") : null);
      await slowWays[way].go();
      if (order === "first") {
        await act(async () => link.make());
        await settle();
        await sendNow("too early");
        await settle();
        nothingSent();
      }
      await act(async () => answer.make());
      await arrived(way);
      if (order === "last") {
        await act(async () => link.make());
        await settle();
      }
      await firstMessage();
      expect(startedWith()).toEqual([slowWays[way].place()]);
    });

    it.each(["first", "last"] as const)("gives way to a newer link that is answered %s", async (order) => {
      const answer = await asked(way);
      const link = holdCreate("folder/check", folderNamed("newer link"));
      await follow({ cwd: folderNamed("newer link") });
      if (order === "first") await act(async () => link.make());
      await answer.make();
      if (order === "last") {
        await sendNow("too early");
        await settle();
        nothingSent();
        await act(async () => link.make());
      }
      await settle();
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: folderNamed("newer link"), projectId: null }]);
    });
  });

  it.each(["Local", "Worktree"] as const)("the project's own header clicked while its permanent worktree is being made still waits for it, with %s chosen (#3795)", async (mode) => {
    await open(4);
    await modeInRepo(mode);
    const creation = holdCreate();
    await click(gitFork());
    await click(folderHeader());
    await sendNow("too early");
    await settle();
    nothingSent();
    const made = await finish(creation);
    expect(await firstMessage()).toBe(made);
    expect(asksForCheckout()).toBe(1);
  });

  /** The ways to a place that is known at once, each taken with a slower link still under way. */
  const directWays: Record<string, () => Promise<{ cwd: string; projectId: string | null }>> = {
    "a folder's header": async () => { await click(folderHeader()); return { cwd: repo, projectId: null }; },
    "a named project's header": async () => { await chooseNamedProject(); return { cwd: folderNamed("third"), projectId: "p1" }; },
    "a named project in the row over the message": async () => {
      await click(host.querySelector(".project-chip"));
      await click([...host.querySelectorAll('.project-menu [role="menuitemradio"]')].find((element) => element.textContent?.includes("Named")), "Named");
      return { cwd: folderNamed("third"), projectId: "p1" };
    },
    "a listed permanent worktree": async () => {
      const listed = folderNamed("listed");
      await click(titled(".project.permanent button", listed));
      return { cwd: listed, projectId: null };
    },
    "a folder picked for a task": async () => {
      picked = folderNamed("chosen");
      await click(host.querySelector(".project-chip"));
      await click([...host.querySelectorAll('[role="menuitem"]')].find((element) => element.textContent?.startsWith("New task in a folder")), "New task in a folder");
      await click([...host.querySelectorAll(".task-folder-dialog button")].find((element) => element.textContent?.includes("Choose folder")), "Choose folder");
      return { cwd: picked, projectId: null };
    },
  };
  describe.each(Object.keys(directWays))("%s chosen while a link's folder is looked up (#3874)", (way) => {
    it.each(["found", "not found"] as const)("is where the first message goes, and stays when that folder is %s", async (outcome) => {
      projects = [{ id: "p1", name: "Named", roots: [{ path: folderNamed("third") }], metadata: {}, position: 0 }];
      storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
      await open(4);
      await until(() => host.querySelector(".server-project h2"), "the named project is listed");
      const lookup = holdCreate("folder/check");
      await follow({ cwd: folderNamed("linked") });
      const place = await directWays[way]();
      await act(async () => (outcome === "found" ? lookup.make() : lookup.fail("no answer")));
      await settle();
      await firstMessage();
      expect(startedWith()).toEqual([place]);
    });
  });

  it("what /night add queues in a new chat is for the folder its first message would go to, a project chosen in Ask too (#3874)", async () => {
    projects = [{ id: "p1", name: "Named", roots: [{ path: folderNamed("third") }], metadata: {}, position: 0 }];
    await open(4);
    await click(folderHeader());
    const view = async (name: string) => {
      await click(host.querySelector(".mode-button"));
      await click([...host.querySelectorAll('.mode-switch [role="menuitemradio"]')].find((element) => element.textContent?.startsWith(name)), name);
    };
    await view("Ask");
    await chooseNamedProject();
    await view("Work");
    await sendNow("/night add tidy up");
    await until(() => sent.some((message) => message.type === "night/add"), "the task is queued");
    expect(sent.find((message) => message.type === "night/add")?.repo).toBe(folderNamed("third"));
    await firstMessage();
    expect(startedWith()).toEqual([{ cwd: folderNamed("third"), projectId: "p1" }]);
  });

  it("a prompt with no folder leaves a standalone chat's place alone, also when a link came between (#3874)", async () => {
    homeIs = folderNamed("home");
    await open(4);
    const home = holdCreate("app/home");
    const lookup = holdCreate("folder/check");
    await press("o", { altKey: true });
    await follow({ cwd: folderNamed("linked"), prompt: "for the folder" });
    await act(async () => home.make());
    await settle();
    await follow({ prompt: "no folder named" });
    await act(async () => lookup.make());
    expect(await firstMessage()).toBe(homeIs);
  });

  describe("a repository opened in the browser (#3874)", () => {
    /** The window in a browser with the Repositories page open and `team/tool` clicked, its answer held back. */
    async function opening(mergeInProgress?: () => boolean): Promise<ReturnType<typeof later>> {
      inBrowser = true;
      const answer = later();
      vi.stubGlobal("fetch", async (url: string) => {
        if (String(url).endsWith("/ragon/v1/setup")) return new Response(JSON.stringify({ accounts: false, local: true }));
        if (url === "/api/repos") return Response.json([{ repo: "team/tool", private: false, archived: false, mirror: false, read_only: false, checkouts: [] }]);
        if (url === "/api/repos/state?thread=c1" && mergeInProgress) return Response.json({
          repo: "team/tool", branch: "phone/c1", base: "main", read_only: false,
          merge_in_progress: mergeInProgress(), ahead: 0, behind: 0, uncommitted: [],
          budget: { used: 0, limit: 0, resets_at: 0 },
        });
        if (url === "/api/repos/diff?thread=c1&scope=uncommitted") return Response.json({ diff: "" });
        if (url !== "/api/repos/open") return new Response("{}", { status: 404 });
        return answer.promise.then(() => Response.json({ thread: "c1", cwd: folderNamed("tool"), branch: "main", read_only: false }), () => Response.json({ error: "the node is busy" }, { status: 500 }));
      });
      await open(4);
      await openChat();
      const named = (name: string) => [...host.querySelectorAll('button, [role="menuitem"]')].find((element) => element.textContent?.trim() === name);
      await click(named("More"), "More");
      await click(named("Repositories"), "Repositories");
      await until(() => host.querySelector(".repo-open"), "the repositories are listed");
      await click(host.querySelector(".repo-open"), "team/tool");
      return answer;
    }

    it("nothing is sent before it is open, and then its chat is on screen", async () => {
      const answer = await opening();
      await sendNow("too early");
      await settle();
      nothingSent();
      await answer.make();
      await until(() => started.length === 1, "its chat is started");
      await settle();
      await sendNow("in the repository");
      await until(() => toldIn().length === 1, "the message is sent");
      expect(toldIn()).toEqual([folderNamed("tool")]);
    });


    it("shows Abort after refreshing Review for an external merge (bug #6426)", async () => {
      let mergeInProgress = false;
      const answer = await opening(() => mergeInProgress);
      await answer.make();
      await until(() => host.querySelector(".git-bar"), "the repository toolbar is on screen");
      const abort = () => [...host.querySelectorAll(".git-bar button")].find((button) => button.textContent === "Abort");
      await click(host.querySelector('button[aria-label="Review"]'), "Review");
      await until(() => host.querySelector('button[aria-label="Refresh"]'), "the Review refresh is on screen");
      expect(abort()).toBeUndefined();

      mergeInProgress = true;
      await click(host.querySelector('button[aria-label="Refresh"]'), "Refresh");
      await until(abort, "Abort appears in the repository toolbar");
    });

    it("does not replace a folder chosen meanwhile", async () => {
      const answer = await opening();
      await click(folderHeader());
      await answer.make();
      await until(() => started.length === 1, "its chat is started");
      await settle();
      await sendNow("in the folder");
      await until(() => toldIn().length === 1, "the message is sent");
      expect(toldIn()).toEqual([repo]);
    });

    it("does not take the place of a chat opened meanwhile", async () => {
      const answer = await opening();
      await openChat();
      await answer.make();
      await until(() => started.length === 1, "its chat is started");
      await settle();
      await sendNow("in the open chat");
      await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
      expect(requests.filter((request) => request.method === "turn/start").map((request) => request.params.threadId)).toEqual(["thread-0"]);
    });

    it("sends nothing when it cannot be opened, until a place is chosen", async () => {
      const answer = await opening();
      await answer.fail("busy");
      await settle();
      await sendNow("after the failure");
      await settle();
      nothingSent();
      await click(folderHeader());
      expect(await firstMessage()).toBe(repo);
    });
  });

  it("a standalone chat asked for with a named project chosen sends nothing to the project (#3874)", async () => {
    projects = named();
    homeIs = folderNamed("home");
    await open(4);
    await chooseNamedProject();
    const answer = holdCreate("app/home");
    await press("o", { altKey: true });
    await sendNow("too early");
    await settle();
    nothingSent();
    await act(async () => answer.make());
    await firstMessage();
    expect(startedWith()).toEqual([{ cwd: homeIs, projectId: null }]);
  });

  it("a standalone chat can be asked for again after its home folder was not found (#3874)", async () => {
    homeIs = folderNamed("home");
    await open(4);
    const main = window.electronBridge!;
    const answers = main.sendMessageFromView.bind(main);
    let refused = 0;
    main.sendMessageFromView = async (message: unknown) => {
      if ((message as { type: string }).type === "app/home" && refused++ === 0) throw new Error("no home now");
      return answers(message);
    };
    await sendNow("/chat");
    await until(() => host.textContent?.includes("no home now"), "the failure is said");
    await sendNow("/chat");
    expect(await firstMessage()).toBe(homeIs);
  });

  describe.each(["Worktree", "Cloud"] as const)("a permanent worktree whose preference is not saved, with %s already chosen (#3795)", (mode) => {
    async function madeButNotSaved(): Promise<{ made: string; refuse: () => Promise<void> }> {
      if (mode === "Cloud") cloud = [{ id: "env-1", label: "Spark" }];
      await open(4);
      await click(folderHeader());
      if (mode === "Worktree") await placeIs("Worktree");
      else {
        await click(host.querySelector(".location-chip"));
        await click(await vi.waitFor(() => {
          const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
          expect(found).toBeDefined();
          return found!;
        }));
      }
      const saving = holdCreate("prefs/write");
      await click(gitFork());
      await until(() => grown().length === 1 && sent.some((message) => message.type === "worktree/create"), "the worktree is made");
      await until(() => titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
      return { made: grown()[0], refuse: async () => {
        await act(async () => saving.fail("the preferences cannot be written"));
        await until(() => host.textContent?.includes("the preferences cannot be written"), "the failure is said");
      } };
    }

    it("the first message goes to it all the same", async () => {
      const { made, refuse } = await madeButNotSaved();
      await refuse();
      await sendNow("the first message");
      expect(sent.filter((message) => message.type === "cloud/create")).toEqual([]);
      await until(() => toldIn().length === 1, "the message is sent");
      expect(toldIn()).toEqual([made]);
      expect(asksForCheckout()).toBe(1);
    });

    it("the next new chat goes to it when the save fails only after the first message", async () => {
      const { made, refuse } = await madeButNotSaved();
      expect(await firstMessage()).toBe(made);
      await refuse();
      await click(host.querySelector(".new-thread-button"));
      await sendNow("another one");
      expect(sent.filter((message) => message.type === "cloud/create")).toEqual([]);
      await until(() => toldIn().length === 2, "the message is sent");
      expect(toldIn()).toEqual([made, made]);
      expect(asksForCheckout()).toBe(1);
    });
  });

  it("a permanent worktree whose preference is not saved is left alone by the clean-up (#3795)", async () => {
    await open(1);
    await click(folderHeader());
    const main = window.electronBridge!;
    const send = main.sendMessageFromView;
    const saving = holdCreate("prefs/write");
    await click(gitFork());
    await until(() => grown().length === 1 && titled(".project.permanent button", grown()[0]), "the page has the permanent worktree");
    const [made] = grown();
    await act(async () => saving.fail("the preferences cannot be written"));
    // Only that write fails: the clean-up removes no worktree whose chat's link was not saved.
    main.sendMessageFromView = send;
    await until(() => host.textContent?.includes("the preferences cannot be written"), "the failure is said");
    longAgo(made, 2019);
    const first = await chat("Worktree", "first managed", repo);
    await chat("Worktree", "second managed", repo);
    await until(() => !fs.existsSync(path.join(first, "a.txt")), "the older managed worktree is cleaned up");
    expect(fs.existsSync(path.join(made, "a.txt"))).toBe(true);
  });

  it.skipIf(process.platform === "win32")("a folder beside a permanent worktree whose name goes on with a backslash is not in it (#3795)", async () => {
    await open(4);
    await modeInRepo("Worktree");
    const made = await permanent();
    const sibling = `${made}\\copy`;
    fs.mkdirSync(sibling);
    run(sibling, "init", "-q");
    fs.writeFileSync(path.join(sibling, "a.txt"), "beside\n");
    run(sibling, "add", ".");
    run(sibling, "commit", "-q", "-m", "first");
    picked = sibling;
    await press("o");
    await until(() => chip().includes("Worktree"), "Worktree is still the mode");
    const cwd = await firstMessage();
    expect([sibling, made]).not.toContain(cwd);
    expect(sent.filter((message) => message.type === "worktree/create").map((message) => message.root ?? message.cwd ?? message.dir)).toHaveLength(2);
    expect(fs.readFileSync(path.join(cwd, "a.txt"), "utf8")).toBe("beside\n");
  });

  it("a mode picked before the settings are read is not replaced by them (#3795)", async () => {
    defaultMode = "worktree";
    const config = later();
    slow["config/read"] = config.promise;
    await open(4);
    await click(folderHeader());
    await placeIs("Worktree");
    await placeIs("Local");
    await config.make();
    await settle();
    expect(chip()).toContain("Local");
    expect(await firstMessage()).toBe(repo);
    expect(asksForCheckout()).toBe(0);
  });

  it("a message sent before the settings are read works in the mode they name (#3795)", async () => {
    defaultMode = "worktree";
    const config = later();
    slow["config/read"] = config.promise;
    await open(4);
    await click(folderHeader());
    await sendNow("the first message");
    await settle();
    nothingSent();
    await config.make();
    await until(() => toldIn().length === 1, "the message is sent");
    expect(grown()).toEqual([started[0].cwd]);
  });

  it("the folder the app was launched for is worked in when it is a permanent worktree, with Worktree the usual mode (#3795)", async () => {
    defaultMode = "worktree";
    launchedFor = folderNamed("kept");
    storedPrefs = { permanentWorktrees: [launchedFor], welcomed: true };
    await open(4);
    expect(await firstMessage()).toBe(launchedFor);
    expect(asksForCheckout()).toBe(0);
  });

  it("a message sent before the launch folder is known waits for it (#3874)", async () => {
    launchedFor = repo;
    await open(4, () => {
      const connecting = holdCreate("work/target");
      return async () => {
        await until(() => requests.some((request) => request.method === "thread/list") && composer(), "the window is there");
        await sendNow("too early");
        await settle();
        nothingSent();
        await act(async () => connecting.make());
      };
    });
    expect(await firstMessage()).toBe(repo);
  });

  it("when the launch folder cannot be read, nothing is sent until a place is chosen (#3874)", async () => {
    await open(4, () => {
      const connecting = holdCreate("work/target");
      return async () => { await act(async () => connecting.fail("no answer")); };
    });
    await sendNow("too early");
    await settle();
    nothingSent();
    await click(folderHeader());
    expect(await firstMessage()).toBe(repo);
  });

  /** Fills in the New project dialog and presses its button. */
  async function createProject(called = "Fresh"): Promise<void> {
    await click(host.querySelector('button[aria-label="Add new project"]'), "New project");
    const name = await vi.waitFor(() => { const found = host.querySelector<HTMLInputElement>('[role="dialog"] input:not([type="file"])'); expect(found).not.toBeNull(); return found!; });
    await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, called); name.dispatchEvent(new Event("input", { bubbles: true })); });
    await click(host.querySelector('[role="dialog"] footer button.primary, [role="dialog"] button.primary'), "Create");
  }

  it("a new project's first message is the project's, though the list is read slowly (#3874)", async () => {
    await open(4);
    const list = later();
    slow["project/list"] = list.promise;
    await createProject();
    await until(() => requests.some((request) => request.method === "project/create") && !host.querySelector('[role="dialog"]'), "the project is made");
    await firstMessage();
    expect(startedWith()).toEqual([{ cwd: path.join(dir, "made"), projectId: "made-1" }]);
    await list.make();
  });

  it("a project made late does not replace a link followed meanwhile (#3874)", async () => {
    await open(4);
    const making = holdCreate("project/folder-create");
    await createProject();
    await follow({ cwd: folderNamed("linked") });
    await act(async () => making.make());
    await until(() => requests.some((request) => request.method === "project/create"), "the project is made");
    await settle();
    await firstMessage();
    expect(startedWith()).toEqual([{ cwd: folderNamed("linked"), projectId: null }]);
  });

  describe("two projects that are being made at once (#3874)", () => {
    const dialog = () => host.querySelector('[role="dialog"].project-dialog');
    /** Each project's folder and answer are its own, and each folder is held until the test lets it go. */
    async function twoAtOnce() {
      await open(4);
      await click(folderHeader());
      const held: Record<string, ReturnType<typeof later>> = { First: later(), Second: later() };
      mainAnswers["project/folder-create"] = async (message) => { await held[String(message.name)].promise; return path.join(dir, String(message.name)); };
      appServer["project/create"] = (params) => {
        const made = { id: `made-${String(params.name)}`, name: params.name, roots: params.roots, metadata: params.metadata, position: 0 };
        projects = [...projects, made];
        return { project: made };
      };
      await createProject("First");
      await click(dialog()!.querySelector('button[aria-label="Close"]'), "Close");
      await createProject("Second");
      const answered = async (name: string) => {
        await held[name].make();
        await until(() => projects.some((project) => (project as { name: string }).name === name), `${name} is made`);
        await settle();
      };
      return answered;
    }

    it.each([["First", "Second"], ["Second", "First"]])("%s answered before %s: the one whose dialog was left open is the next chat's", async (...order) => {
      const answered = await twoAtOnce();
      for (const name of order) {
        await answered(name);
        // The first one's answer closes no dialog but its own, which is closed already.
        expect(dialog() !== null).toBe(name === "First" && order[0] === "First");
      }
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: path.join(dir, "Second"), projectId: "made-Second" }]);
    });

    it("both closed again: the next chat's place is as it was left", async () => {
      const answered = await twoAtOnce();
      await click(dialog()!.querySelector('button[aria-label="Close"]'), "Close");
      await answered("First");
      await answered("Second");
      await firstMessage();
      expect(startedWith()).toEqual([{ cwd: repo, projectId: null }]);
    });
  });

  it("a project whose changes are saved late leaves the dialog of a new one open (#3874)", async () => {
    projects = [{ id: "p1", name: "Named", roots: [{ path: folderNamed("third") }], metadata: {}, position: 0 }];
    await open(4);
    await until(() => host.querySelector('button[aria-label="Project Named"]'), "the named project is listed");
    await click(host.querySelector('button[aria-label="Project Named"]'));
    await click([...host.querySelectorAll('[role="menuitem"]')].find((entry) => entry.textContent === "Edit project…"), "Edit project");
    const save = heldAnswer("project/update");
    await click(host.querySelector('.project-dialog button.primary'), "Save");
    await save.asked();
    await click(host.querySelector('.project-dialog button[aria-label="Close"]'), "Close");
    await click(host.querySelector('button[aria-label="Add new project"]'), "New project");
    await save.make();
    await settle();
    expect(host.querySelector('.project-dialog[aria-label="New project"]')).not.toBeNull();
  });

  it("a project whose list cannot be read again keeps its place (#3874)", async () => {
    projects = bare();
    await open(4);
    await until(() => host.querySelector('button[aria-label="Project Named"]'), "the named project is listed");
    const list = later();
    slow["project/list"] = list.promise;
    await slowWays["a project's Add folder"].go();
    await until(() => requests.some((request) => request.method === "project/update"), "the project has its folder");
    await list.fail("no answer");
    await settle();
    await firstMessage();
    expect(startedWith()).toEqual([{ cwd: path.join(dir, "made"), projectId: "p1" }]);
  });

  /** Holds the answers to `method` that are asked for from now on. */
  function heldAnswer(method: string) {
    const answer = later();
    const before = requests.filter((request) => request.method === method).length;
    slow[method] = answer.promise;
    return {
      ...answer,
      /** Waits for the request, and answers the ones after it at once again. */
      asked: async () => {
        await until(() => requests.filter((request) => request.method === method).length > before, `${method} is asked for`);
        delete slow[method];
      },
    };
  }
  /** Every message the server got: the words, the chat they went to, that chat's folder, and the pictures sent with them. */
  const told = () => requests.filter((request) => request.method === "turn/start").map((request) => ({
    text: String((request.params.input as { text?: string }[])[0]?.text), id: String(request.params.threadId),
    cwd: started.find((chat) => chat.id === request.params.threadId)?.cwd ?? repo,
    files: (request.params.input as { type: string; path?: string }[]).filter((item) => item.type === "localImage").map((item) => item.path),
  }));
  /** Sends `text` from what is on screen; resolves with where it went. */
  async function goesTo(text: string) {
    await sendNow(text);
    await until(() => told().some((entry) => entry.text === text), `"${text}" is sent`);
    const found = told().filter((entry) => entry.text === text);
    expect(found).toHaveLength(1);
    return found[0];
  }

  /** What the user chooses while the first message's chat is still being started, and the folder the next message is for. */
  const newerChoices: Record<string, () => Promise<string>> = {
    "a standalone chat": async () => { await press("o", { altKey: true }); await settle(); return homeIs!; },
    "a folder that is opened": async () => { picked = folderNamed("chosen"); await press("o"); return picked; },
    "a link's folder": async () => { await follow({ cwd: folderNamed("linked") }); await settle(); return folderNamed("linked"); },
    "a named project's header": async () => { await chooseNamedProject(); return folderNamed("third"); },
    "a named project in the row over the message": async () => { await directWays["a named project in the row over the message"](); return folderNamed("third"); },
    "a listed permanent worktree": async () => { await directWays["a listed permanent worktree"](); return folderNamed("listed"); },
    "the folder's own header": async () => { await click(folderHeader()); return repo; },
    "New chat": async () => { await click(host.querySelector(".new-thread-button")); return repo; },
  };
  describe.each(Object.keys(newerChoices))("%s chosen while the first message's chat is being started (#3795, #3874)", (way) => {
    it.each(["before", "after"] as const)("is where the next message goes, sent %s the old chat has started", async (when) => {
      homeIs = folderNamed("home");
      projects = [{ id: "p1", name: "Named", roots: [{ path: folderNamed("third") }], metadata: {}, position: 0 }];
      storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
      await open(4);
      await until(() => host.querySelector(".server-project h2"), "the named project is listed");
      await click(folderHeader());
      const start = heldAnswer("thread/start");
      await sendNow("to the old place");
      await start.asked();
      const place = await newerChoices[way]();
      if (when === "after") { await start.make(); await settle(); }
      const next = await goesTo("to the new place");
      expect(next.cwd).toBe(place);
      if (when === "before") await start.make();
      await until(() => told().length === 2, "the first message is sent too");
      const old = told().find((entry) => entry.text === "to the old place")!;
      expect(old.cwd).toBe(repo);
      expect(old.id).not.toBe(next.id);
      await settle();
      // The chat in front is still the newer one.
      expect((await goesTo("one more")).id).toBe(next.id);
    });
  });

  describe.each(["Local", "Worktree"] as const)("a first message in %s whose chat starts late (#3795, #3874)", (mode) => {
    async function startLate() {
      await open(4);
      await modeInRepo(mode);
      const start = heldAnswer("thread/start");
      await sendNow("to the old place");
      await start.asked();
      return start;
    }
    /** The first message's own chat: in the repository, or in the checkout made for it. */
    const oldPlace = () => {
      const { cwd } = told().find((entry) => entry.text === "to the old place")!;
      if (mode === "Local") expect(cwd).toBe(repo);
      else expect(path.dirname(path.dirname(cwd))).toBe(checkouts);
      return cwd;
    };

    it("does not take the place of the permanent worktree that is being made", async () => {
      const start = await startLate();
      const before = grown().length;
      const creation = holdCreate();
      await click(gitFork());
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      await settle();
      await sendNow("too early");
      await settle();
      expect(told().map((entry) => entry.text)).toEqual(["to the old place"]);
      expect(composer().value).toBe("too early");
      await act(async () => creation.make());
      await until(() => grown().length === before + 1 && host.querySelector(".project.permanent button.thread"), "the page has the permanent worktree");
      const made = host.querySelector(".project.permanent button.thread")!.getAttribute("title")!;
      const next = await goesTo("in the worktree");
      expect(next.cwd).toBe(made);
      expect(next.cwd).not.toBe(oldPlace());
    });

    it("does not take the place of the chat that was opened meanwhile", async () => {
      const start = await startLate();
      await openChat();
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      await settle();
      expect((await goesTo("in the open chat")).id).toBe("thread-0");
      oldPlace();
    });

    it("does not take the place of a new question", async () => {
      const start = await startLate();
      await follow({ page: "ask" });
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      await settle();
      const question = await goesTo("a question");
      expect(path.dirname(question.cwd)).toBe(path.join(dir, "ask"));
      oldPlace();
    });

    it("is in front when nothing else was chosen, and a second send meanwhile starts no second chat", async () => {
      const start = await startLate();
      await sendNow("to the old place");
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      const next = await goesTo("one more");
      expect(started).toHaveLength(1);
      expect(next.id).toBe(started[0].id);
      expect(composer().value).toBe("");
    });
  });

  it("a mode picked while the first message's chat is being started is the next chat's (#3795)", async () => {
    await open(4);
    await modeInRepo("Local");
    const start = heldAnswer("thread/start");
    await sendNow("to the old place");
    await start.asked();
    await placeIs("Worktree");
    await start.make();
    await until(() => told().length === 1, "the first message is sent");
    await settle();
    expect(chip()).toContain("Worktree");
    const next = await goesTo("in a worktree");
    expect(path.dirname(path.dirname(next.cwd))).toBe(checkouts);
    expect(told()[0].cwd).toBe(repo);
  });

  it("words typed for the new place stay when the old chat has started, or its message fails (#3874)", async () => {
    await open(4);
    await click(folderHeader());
    const start = heldAnswer("thread/start");
    const turn = heldAnswer("turn/start");
    await sendNow("to the old place");
    await start.asked();
    picked = folderNamed("chosen");
    await press("o");
    await act(async () => type(composer(), "for the new place"));
    await start.make();
    await turn.asked();
    await settle();
    expect(composer().value).toBe("for the new place");
    await turn.fail("the model is not there");
    await until(() => host.textContent?.includes("the model is not there"), "the failure is said");
    expect(composer().value).toBe("for the new place");
    expect((await goesTo("for the new place")).cwd).toBe(picked);
    // The message that failed waits in its own chat.
    await click([...host.querySelectorAll(".project:not(.permanent) .thread")].find((element) => element.textContent?.includes("thread-1")), "the old chat");
    expect(composer().value).toBe("to the old place");
  });

  const userTurn = { id: "turn-0", status: "completed", error: null, items: [{ type: "userMessage", id: "u0", content: [{ type: "text", text: "earlier words", text_elements: [] }] }, { type: "agentMessage", id: "a0", text: "earlier answer" }] };
  const button = (name: string) => [...host.querySelectorAll('button, [role="menuitem"]')].find((element) => element.textContent?.trim() === name || element.getAttribute("aria-label") === name);
  /** The menu of a chat's row in the sidebar, by a right click. */
  const rowMenu = (name: string) => act(async () => {
    const row = [...host.querySelectorAll(".row-actions")].find((entry) => entry.parentElement?.textContent?.includes(name));
    expect(row, `the row of ${name}`).toBeDefined();
    row!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  });
  /** A saved question in Ask, open on screen. */
  async function openQuestion(): Promise<void> {
    const question = { ...thread("question-0", path.join(dir, "ask", "q-0")), turns: [userTurn] };
    appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), question], nextCursor: null });
    appServer["thread/read"] = (params) => ({ thread: params.threadId === "question-0" ? question : thread(String(params.threadId), repo) });
    await open(4);
    await follow({ thread: "question-0" });
    await settle();
  }
  /** Each other request whose answer puts a chat in front: what asks for it, and which answer is late. */
  const lateChats: Record<string, { method: string; go: () => Promise<void>; opens?: string }> = {
    "a fork": { method: "thread/fork", opens: "fork-0", go: async () => { await open(4); await openChat(); await sendNow("/fork"); } },
    "an edit in a new chat": {
      method: "thread/fork", opens: "fork-0", go: async () => {
        appServer["thread/read"] = () => ({ thread: { ...thread("thread-0", repo), turns: [userTurn] } });
        await open(4);
        await openChat();
        await settle();
        await sendNow("/edit");
      },
    },
    "a recap in a saved copy": {
      method: "thread/fork", opens: "fork-0", go: async () => {
        inBrowser = true;
        await open(4);
        await openChat();
        await rowMenu("thread-0");
        await click(button("Recap in a saved copy"), "Recap in a saved copy");
      },
    },
    "a review in a chat of its own": {
      method: "review/start", opens: "review-0", go: async () => {
        appServer["review/start"] = () => ({ reviewThreadId: "review-0" });
        await open(4);
        await openChat();
        await sendNow("/review");
      },
    },
    "a question continued in a project": {
      method: "thread/fork", opens: "fork-0", go: async () => {
        projects = [{ id: "p1", name: "Named", roots: [{ path: repo }], metadata: {}, position: 0 }];
        await openQuestion();
        await rowMenu("question-0");
        await click(button("Continue in a project…"), "Continue in a project");
        await click(host.querySelector(".continue-target"), "the project");
      },
    },
    "a question": { method: "thread/start", go: async () => { await open(4); await follow({ page: "ask" }); await sendNow("a question"); } },
    "a question asked from Quick Entry": { method: "thread/start", go: async () => { await open(4); await follow({ page: "ask", prompt: "a question", send: true }); } },
  };
  describe.each(Object.keys(lateChats))("%s that is answered late (#3795, #3874)", (what) => {
    async function late() {
      const { method, go } = lateChats[what];
      appServer["thread/fork"] = () => ({ thread: thread("fork-0", repo) });
      const answer = later();
      slow[method] = answer.promise;
      await go();
      await until(() => requests.some((request) => request.method === method), `${method} is asked for`);
      delete slow[method];
      return answer;
    }
    it("does not take the place of a folder chosen meanwhile", async () => {
      const answer = await late();
      picked = folderNamed("chosen");
      await press("o");
      await answer.make();
      await settle();
      expect((await goesTo("for the folder")).cwd).toBe(picked);
    });
    it("is in front when nothing else was chosen", async () => {
      const answer = await late();
      await answer.make();
      await settle();
      const { id, cwd } = await goesTo("in the chat it opened");
      if (lateChats[what].opens) expect(id).toBe(lateChats[what].opens);
      else expect(path.dirname(cwd)).toBe(path.join(dir, "ask"));
    });
  });

  it("a handoff opened late does not take the place of a folder chosen meanwhile (#3874)", async () => {
    mainAnswers["handoff/enabled"] = () => true;
    mainAnswers["handoff/receive"] = () => "received-0";
    await open(4);
    const receiving = holdCreate("handoff/receive");
    await until(() => button("Open handoff"), "Open handoff is offered");
    await click(button("Open handoff"));
    picked = folderNamed("chosen");
    await press("o");
    await act(async () => receiving.make());
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("a handoff that is not opened after all leaves the chat that was being started in front (#3874)", async () => {
    mainAnswers["handoff/enabled"] = () => true;
    mainAnswers["handoff/receive"] = () => null;
    await open(4);
    await until(() => button("Open handoff"), "Open handoff is offered");
    await click(folderHeader());
    const start = heldAnswer("thread/start");
    await sendNow("to the old place");
    await start.asked();
    await click(button("Open handoff"));
    await settle();
    await start.make();
    await until(() => told().length === 1, "the first message is sent");
    await settle();
    expect((await goesTo("one more")).id).toBe(told()[0].id);
  });

  it("the chat the app was launched for does not take the place of a folder chosen since, when it could be read only at the second try (#3874)", async () => {
    mainAnswers["work/target"] = () => ({ cwd: null, thread: "thread-0" });
    slow["thread/resume"] = Promise.reject(new Error("not today"));
    slow["thread/resume"].catch(() => {});
    await open(4);
    await until(() => host.textContent?.includes("not today"), "the failure is said");
    delete slow["thread/resume"];
    picked = folderNamed("chosen");
    await press("o");
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://exit", payload: 1 } })); });
    await click(await vi.waitFor(() => { expect(button("Try again")).toBeTruthy(); return button("Try again"); }));
    await settle();
    expect(await goesTo("for the folder")).toMatchObject({ cwd: picked });
  });

  it.each([["received while nothing else is chosen", "received-0"]])("a handoff %s is in front (#3874)", async (_what, id) => {
    mainAnswers["handoff/enabled"] = () => true;
    mainAnswers["handoff/receive"] = () => id;
    await open(4);
    await until(() => button("Open handoff"), "Open handoff is offered");
    await click(button("Open handoff"));
    await settle();
    expect((await goesTo("in the received chat")).id).toBe(id);
  });

  it("the chat the app was launched for does not take the place of a folder chosen while it was read (#3874)", async () => {
    mainAnswers["work/target"] = () => ({ cwd: null, thread: "thread-0" });
    const resume = later();
    slow["thread/resume"] = resume.promise;
    await open(4);
    await until(() => requests.some((request) => request.method === "thread/resume"), "the chat is asked for");
    picked = folderNamed("chosen");
    await press("o");
    await resume.make();
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("an automation's run found late does not take the place of a folder chosen meanwhile (#3874)", async () => {
    appServer["config/read"] = () => ({ config: { features: { scheduled_view: true }, desktop: { "ragon-worktree-mode": "local" } } });
    mainAnswers["automations/request"] = (message) => (String(message.path).includes("runs") ? { runs: [{ run_id: "run-1", automation_id: "auto-1", thread_id: "thread-0", state: "done", read: true }] } : { automations: [] });
    await open(4);
    const runs = holdCreate("automations/request");
    await follow({ page: "night", automationRun: "run-1" });
    await settle();
    picked = folderNamed("chosen");
    await press("o");
    await act(async () => runs.make());
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  /** Attaches a picture, as the system's picker hands it back. */
  async function attach(name: string): Promise<void> {
    window.electronBridge!.pathForFile = (file: File) => `/pictures/${file.name}`;
    const input = host.querySelector<HTMLInputElement>('input[type="file"][multiple]')!;
    Object.defineProperty(input, "files", { configurable: true, value: [new File(["x"], name, { type: "image/png" })] });
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(attached()).toEqual([name]);
  }
  const attached = () => [...host.querySelectorAll(".attachment-name")].map((name) => name.textContent);
  const failing: Record<string, () => Promise<void>> = {
    "the first message of a chat": async () => { await open(4); await click(folderHeader()); },
    "a message in an open chat": async () => { await open(4); await openChat(); await settle(); },
    "a question": async () => { mainAnswers["ask/upload"] = () => ({ path: "/pictures/secret.png" }); await open(4); await follow({ page: "ask" }); },
  };
  describe.each(Object.keys(failing))("the picture of %s that fails (#3874)", (what) => {
    async function sending() {
      await failing[what]();
      await attach("secret.png");
      const turn = heldAnswer("turn/start");
      await sendNow("look at this");
      await turn.asked();
      return turn;
    }
    it("is not put into the message for a folder chosen meanwhile", async () => {
      const turn = await sending();
      picked = folderNamed("chosen");
      await press("o");
      await turn.fail("the model is not there");
      await until(() => host.textContent?.includes("the model is not there"), "the failure is said");
      expect(attached()).toEqual([]);
      expect((await goesTo("for the folder")).cwd).toBe(picked);
      expect(JSON.stringify(requests.filter((request) => request.method === "turn/start").at(-1)!.params.input)).not.toContain("secret.png");
    });
    it("is there again when nothing else was chosen", async () => {
      const turn = await sending();
      await turn.fail("the model is not there");
      await until(() => host.textContent?.includes("the model is not there"), "the failure is said");
      expect(attached()).toEqual(["secret.png"]);
    });
  });

  describe("a cloud task that is answered late (#3874)", () => {
    const task = { id: "task-1", title: "in the cloud", prompt: "in the cloud", status: "pending", environmentId: "env-1", environmentLabel: "Spark", branch: "main", assistantMessages: [], diff: "", error: null, url: null, updatedAt: null };
    const shown = () => host.querySelector(".cloud-task-view");
    /** Answers to `type` from the main process that wait until the test lets them go. */
    function heldMain(type: string) {
      const answer = later();
      mainAnswers[type] = async () => { await answer.promise; return task; };
      return answer;
    }
    const asks: Record<string, () => Promise<ReturnType<typeof later>>> = {
      "just sent": async () => {
        cloud = [{ id: "env-1", label: "Spark" }];
        await open(4);
        await click(folderHeader());
        await click(host.querySelector(".location-chip"));
        await click(await vi.waitFor(() => {
          const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
          expect(found).toBeDefined();
          return found!;
        }));
        const answer = heldMain("cloud/create");
        await sendNow("in the cloud");
        await until(() => sent.some((message) => message.type === "cloud/create"), "the task is asked for");
        return answer;
      },
      "opened from the list": async () => {
        cloud = [{ id: "env-1", label: "Spark" }];
        mainAnswers["cloud/tasks"] = () => ({ enabled: true, tasks: [{ id: "task-1", title: "in the cloud", status: "ready", environmentLabel: "Spark", updatedAt: null, url: null }], cursor: null, error: null });
        await open(4);
        await click(folderHeader());
        await click(host.querySelector(".location-chip"));
        const answer = heldMain("cloud/task");
        await click(await vi.waitFor(() => {
          const found = host.querySelector('[role="menuitem"][title="in the cloud"]');
          expect(found).not.toBeNull();
          return found!;
        }));
        await until(() => sent.some((message) => message.type === "cloud/task"), "the task is read");
        return answer;
      },
    };
    it.each(Object.keys(asks))("%s, does not take the place of a folder chosen meanwhile", async (way) => {
      const answer = await asks[way]();
      picked = folderNamed("chosen");
      await press("o");
      await answer.make();
      await settle();
      expect(shown()).toBeNull();
      expect(composer()).not.toBeNull();
      await click(folderHeader());
      await placeIs("Local");
      expect(await goesTo("for the repository")).toMatchObject({ cwd: repo, files: [] });
    });
    it.each(Object.keys(asks))("%s, is in front when nothing else was chosen", async (way) => {
      const answer = await asks[way]();
      await answer.make();
      await until(shown, "the task is shown");
    });
    it("just sent, leaves the words typed since when it fails", async () => {
      const answer = await asks["just sent"]();
      await act(async () => type(composer(), "typed since"));
      await answer.fail("no room in the cloud");
      await until(() => host.textContent?.includes("no room in the cloud"), "the failure is said");
      expect(composer().value).toBe("in the cloud\n\ntyped since");
    });
  });

  it("a chat read again when the page is shown again does not take the place of a folder chosen meanwhile (#3874)", async () => {
    inBrowser = true;
    await open(4);
    await openChat();
    await settle();
    const turns = heldAnswer("thread/turns/list");
    await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
    await turns.asked();
    picked = folderNamed("chosen");
    await follow({ cwd: picked });
    await turns.make();
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  describe("a file of a question whose chat opens late (#3874)", () => {
    const fileTabs = () => [...host.querySelectorAll('[role="tab"]')].filter((tab) => tab.getAttribute("title")?.endsWith("answer.md"));
    async function opening() {
      appServer["fs/readDirectory"] = (params) => ({ entries: String(params.path).endsWith("q-0") ? [{ fileName: "answer.md", isFile: true, isDirectory: false }] : [] });
      const question = { ...thread("question-0", path.join(dir, "ask", "q-0")), turns: [userTurn] };
      appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), question], nextCursor: null });
      appServer["thread/read"] = appServer["thread/resume"] = (params) => ({ thread: params.threadId === "question-0" ? question : thread(String(params.threadId), repo) });
      await open(4);
      await click(host.querySelector('.rail-more button[aria-haspopup="menu"]'), "the spaces");
      await click(button("Files from answers"), "Files from answers");
      await until(() => host.querySelector(".ask-file"), "the file is listed");
      const read = heldAnswer("thread/read");
      await click(host.querySelector(".ask-file"), "the file");
      await read.asked();
      expect(fileTabs()).toEqual([]);
      return read;
    }
    it("is not shown beside a folder chosen meanwhile", async () => {
      const read = await opening();
      picked = folderNamed("chosen");
      await press("o");
      await read.make();
      await settle();
      expect((await goesTo("for the folder")).cwd).toBe(picked);
      await settle();
      expect(fileTabs()).toEqual([]);
      await follow({ thread: "question-0" });
      await settle();
      expect(fileTabs()).toEqual([]);
    });
    it("is shown when nothing else was chosen", async () => {
      const read = await opening();
      await read.make();
      await until(() => fileTabs().length === 1, "the file is shown");
    });
  });

  it("an incognito question taken back late does not take the place of a folder chosen meanwhile (#3874)", async () => {
    await open(4);
    await follow({ page: "ask" });
    await click(host.querySelector(".quick-ask"), "an incognito question");
    await goesTo("a secret question");
    const id = started[0].id;
    await act(async () => {
      say({ method: "turn/started", params: { threadId: id, turn: { id: "turn-1", items: [], status: "inProgress", error: null } } });
      say({ method: "item/completed", params: { threadId: id, turnId: "turn-1", item: userTurn.items[0] } });
      say({ method: "turn/completed", params: { threadId: id, turn: { id: "turn-1", items: [], status: "completed", error: null } } });
    });
    const back = heldAnswer("thread/revert");
    await sendNow("/edit");
    await back.asked();
    picked = folderNamed("chosen");
    await press("o");
    await back.make();
    await settle();
    expect(composer().value).toBe("");
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("an incognito question that is left before it opens is deleted, and nothing is sent to it (#3874)", async () => {
    await open(4);
    await follow({ page: "ask" });
    await click(host.querySelector(".quick-ask"), "an incognito question");
    const start = heldAnswer("thread/start");
    await sendNow("a secret question");
    await start.asked();
    picked = folderNamed("chosen");
    await press("o");
    await start.make();
    await until(() => sent.some((message) => message.type === "ask/forget" && message.thread === started[0].id), "the question is deleted");
    await settle();
    expect(told()).toEqual([]);
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  describe.skipIf(process.platform === "win32").each(["Local", "Worktree"] as const)("a folder whose name ends with a space, beside one without it, in %s (#3874)", (mode) => {
    /** `task` and `task `, two repositories told apart by their file. */
    function siblings(): { plain: string; spaced: string } {
      const plain = folderNamed("task");
      const spaced = `${plain} `;
      fs.mkdirSync(spaced);
      for (const [folder, words] of [[plain, "plain\n"], [spaced, "spaced\n"]]) {
        run(folder, "init", "-q");
        fs.writeFileSync(path.join(folder, "a.txt"), words);
        run(folder, "add", ".");
        run(folder, "commit", "-q", "-m", "first");
      }
      return { plain, spaced };
    }
    const ways: Record<string, (folder: string) => Promise<void>> = {
      "its header": async (folder) => {
        appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), thread("thread-9", folder)], nextCursor: null });
        await open(4);
        await click(titled(".project h2", folder), "its header");
      },
      "Open folder": async (folder) => { await open(4); picked = folder; await press("o"); },
      "a link": async (folder) => { await open(4); await follow({ cwd: folder }); await settle(); },
      "its named project": async (folder) => {
        projects = [{ id: "p1", name: "Named", roots: [{ path: folder }], metadata: {}, position: 0 }];
        await open(4);
        await chooseNamedProject();
      },
    };
    it.each(Object.keys(ways))("chosen by %s is the one that is worked in", async (way) => {
      const { plain, spaced } = siblings();
      await ways[way](spaced);
      await placeIs(mode);
      const { cwd } = await goesTo("the first message");
      if (mode === "Local") expect(cwd).toBe(spaced);
      expect(fs.readFileSync(path.join(cwd, "a.txt"), "utf8")).toBe("spaced\n");
      // Nothing at all was asked about the other folder: branches, skills, files, environments.
      const named = (value: unknown): boolean => value === plain || (typeof value === "object" && value !== null && Object.values(value).some(named));
      expect([...requests.map((request) => request.params), ...sent.filter((message) => message.type !== "work/send")].filter(named)).toEqual([]);
    });
  });

  it("a side chat kept late does not take the place of a folder chosen meanwhile (#3874)", async () => {
    await open(4);
    await openChat();
    await sendNow("/side");
    const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
    await act(async () => type(box, "beside it"));
    await click(host.querySelector('button[aria-label="Send to the side chat"]'));
    const side = started[0].id;
    await act(async () => say({ method: "item/started", params: { threadId: side, turnId: "turn-1", item: { type: "userMessage", id: "u1", content: [{ type: "text", text: "beside it", text_elements: [] }] } } }));
    const start = heldAnswer("thread/start");
    await click(button("Keep as a chat"), "Keep as a chat");
    await start.asked();
    picked = folderNamed("chosen");
    await press("o");
    await start.make();
    await until(() => requests.some((request) => request.method === "thread/name/set"), "the side chat is kept");
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("an undo that is answered late does not take the place of a folder chosen meanwhile (#3874)", async () => {
    appServer["thread/read"] = () => ({ thread: { ...thread("thread-0", repo), turns: [userTurn] } });
    vi.stubGlobal("confirm", () => true);
    window.confirm = () => true;
    await open(4);
    await openChat();
    const undo = heldAnswer("thread/revert");
    await click(await vi.waitFor(() => { const found = host.querySelector("button.revert"); expect(found).not.toBeNull(); return found; }), "Undo");
    await undo.asked();
    picked = folderNamed("chosen");
    await press("o");
    await undo.make();
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("a project made late leaves the chat that was opened meanwhile in front, and is where the next new chat starts (#3874)", async () => {
    await open(4);
    const making = holdCreate("project/folder-create");
    await createProject();
    await follow({ thread: "thread-0" });
    await act(async () => making.make());
    await until(() => requests.some((request) => request.method === "project/create"), "the project is made");
    await settle();
    expect((await goesTo("in the open chat")).id).toBe("thread-0");
    await click(host.querySelector(".new-thread-button"));
    await goesTo("in the project");
    expect(startedWith()).toEqual([{ cwd: path.join(dir, "made"), projectId: "made-1" }]);
  });

  /** A run of an automation that the app is launched for (a notification clicked with every window closed). */
  function launchedForRun(): void {
    appServer["config/read"] = () => ({ config: { features: { scheduled_view: true }, desktop: { "ragon-worktree-mode": "local" } } });
    mainAnswers["work/target"] = () => ({ cwd: null, page: "night", automationRun: "run-1" });
    mainAnswers["automations/request"] = (message) => (String(message.path).includes("runs") ? { runs: [{ run_id: "run-1", automation_id: "auto-1", thread_id: "thread-0", state: "done", read: true }] } : { automations: [] });
  }
  describe("the automation's run the app was launched for (#3874)", () => {
    it.each(["the launch target", "the runs"] as const)("does not take the place of a folder chosen while %s was read", async (what) => {
      launchedForRun();
      const chosen = folderNamed("chosen");
      await open(4, () => {
        const target = holdCreate("work/target");
        const runs = holdCreate("automations/request");
        return async () => {
          await until(composer, "the window is ready");
          if (what === "the launch target") await follow({ cwd: chosen });
          await act(async () => target.make());
          await until(() => sent.some((message) => message.type === "work/target"), "the target is read");
          await settle();
          if (what === "the runs") await follow({ cwd: chosen });
          await settle();
          await act(async () => runs.make());
        };
      });
      await settle();
      expect(await goesTo("for the folder")).toMatchObject({ cwd: chosen, id: "thread-1", files: [] });
    });
    it("is in front when nothing else was chosen", async () => {
      launchedForRun();
      await open(4);
      await until(() => requests.some((request) => request.method === "thread/read"), "the run's chat is read");
      await settle();
      expect((await goesTo("in the run's chat")).id).toBe("thread-0");
    });
  });

  describe("the address a browser window was opened with (#3874)", () => {
    const opened = async (target: unknown, meanwhile: () => Promise<void>, inAsk = false) => {
      inBrowser = true;
      const profiles = later();
      slow["permissionProfile/list"] = profiles.promise;
      await open(4, () => {
        window.electronBridge!.openTarget = () => target as never;
        return async () => {
          await until(composer, "the window is ready");
          await meanwhile();
          await settle();
          await profiles.make();
        };
      }, inAsk);
      await settle();
    };
    it("does not close the chat that was opened while the window connected, for the repositories", async () => {
      await opened({ kind: "repos", approval: false }, () => follow({ thread: "thread-0" }));
      expect((await goesTo("in the open chat")).id).toBe("thread-0");
    });
    it("does not take the place of a question begun while the window connected, for a chat", async () => {
      await opened({ kind: "thread", threadId: "thread-0", approval: false }, async () => { await follow({ cwd: folderNamed("chosen") }); await settle(); await follow({ page: "ask" }); }, true);
      expect(path.dirname((await goesTo("a question")).cwd)).toBe(path.join(dir, "ask"));
    });
    it("is followed when nothing else was chosen", async () => {
      await opened({ kind: "thread", threadId: "thread-0", approval: false }, async () => {});
      expect((await goesTo("in the chat it names")).id).toBe("thread-0");
    });
  });

  /** The ways to the system's folder picker. */
  const pickers: Record<string, () => Promise<void>> = {
    "Open folder": () => press("o"),
    "New task in a folder, Choose folder": async () => {
      await click(host.querySelector(".new-thread-button"));
      await click(host.querySelector(".project-chip"));
      await click([...host.querySelectorAll('[role="menuitem"]')].find((element) => element.textContent?.startsWith("New task in a folder")), "New task in a folder");
      await click([...host.querySelectorAll(".task-folder-dialog button")].find((element) => element.textContent?.includes("Choose folder")), "Choose folder");
    },
  };
  describe.each(Object.keys(pickers))("the folder picker opened by %s (#3874)", (way) => {
    async function picking() {
      await open(4);
      picked = folderNamed("picked");
      const picker = holdCreate("dialog/open-folder");
      await pickers[way]();
      return picker;
    }
    it("does not replace a link's folder that was found while it was open", async () => {
      const picker = await picking();
      await follow({ cwd: folderNamed("linked") });
      await settle();
      await act(async () => picker.make());
      await settle();
      expect(await goesTo("for the link's folder")).toMatchObject({ cwd: folderNamed("linked"), files: [] });
    });
    it("does not leave a chat that was opened by a link while it was open", async () => {
      const picker = await picking();
      await follow({ thread: "thread-0" });
      await settle();
      await act(async () => picker.make());
      await settle();
      expect((await goesTo("in the linked chat")).id).toBe("thread-0");
    });
    it("is where the next message goes when nothing else was chosen, also when an earlier chat starts while it is open", async () => {
      await open(4);
      await click(folderHeader());
      const start = heldAnswer("thread/start");
      await sendNow("to the old place");
      await start.asked();
      picked = folderNamed("picked");
      const picker = holdCreate("dialog/open-folder");
      await pickers[way]();
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      await settle();
      await act(async () => picker.make());
      await settle();
      expect((await goesTo("for the folder")).cwd).toBe(picked);
    });
  });
  it("a folder picker that is closed again leaves the chat that was being started in front (#3874)", async () => {
    await open(4);
    await click(folderHeader());
    const start = heldAnswer("thread/start");
    await sendNow("to the old place");
    await start.asked();
    mainAnswers["dialog/open-folder"] = () => null;
    await press("o");
    await settle();
    await start.make();
    await until(() => told().length === 1, "the first message is sent");
    await settle();
    expect((await goesTo("one more")).id).toBe(told()[0].id);
  });

  describe("the pictures of a message (#3795)", () => {
    /** Pastes a picture, which has no path of its own: the main process writes it when it is sent. */
    async function paste(name: string): Promise<void> {
      const before = attached();
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", { value: { files: [new File(["x"], name, { type: "image/png" })], getData: () => "" } });
      await act(async () => { composer().dispatchEvent(event); });
      expect(attached()).toEqual([...before, name]);
    }
    const listed = async () => { await click(titled(".project.permanent button", folderNamed("listed")), "the permanent worktree"); };
    const prepared = async () => {
      storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
      await open(4);
      await click(folderHeader());
    };

    it.each(["Local", "Worktree"] as const)("go with it alone, in %s, when another is sent elsewhere while its chat is being started", async (mode) => {
      await prepared();
      await placeIs(mode);
      await attach("secret.png");
      const start = heldAnswer("thread/start");
      await sendNow("look at this");
      await start.asked();
      await listed();
      expect(await goesTo("in the worktree")).toMatchObject({ cwd: folderNamed("listed"), files: [] });
      await start.make();
      await until(() => told().length === 2, "the first message is sent too");
      const first = told().find((entry) => entry.text === "look at this")!;
      expect(first.files).toEqual(["/pictures/secret.png"]);
      if (mode === "Local") expect(first.cwd).toBe(repo);
      else expect(path.dirname(path.dirname(first.cwd))).toBe(checkouts);
      expect(attached()).toEqual([]);
    });

    it.each(["a new chat", "an open chat"])("go with it alone from %s when another is sent elsewhere while they are written", async (from) => {
      mainAnswers["work/attach"] = (message) => ({ path: `/written/${String(message.name)}` });
      await prepared();
      if (from === "an open chat") { await openChat(); await settle(); }
      window.electronBridge!.pathForFile = () => "";
      await paste("secret.png");
      const writing = holdCreate("work/attach");
      await sendNow("look at this");
      await settle();
      await listed();
      expect(await goesTo("in the worktree")).toMatchObject({ cwd: folderNamed("listed"), files: [] });
      await act(async () => writing.make());
      await until(() => told().length === 2, "the first message is sent too");
      const first = told().find((entry) => entry.text === "look at this")!;
      expect(first).toMatchObject({ cwd: repo, files: ["/written/secret.png"] });
      if (from === "an open chat") expect(first.id).toBe("thread-0");
    });

    it("added since are not sent with it, and wait where they were added", async () => {
      await prepared();
      await attach("first.png");
      const start = heldAnswer("thread/start");
      await sendNow("look at this");
      await start.asked();
      await attach("second.png");
      await start.make();
      await until(() => told().length === 1, "the message is sent");
      expect(told()[0].files).toEqual(["/pictures/first.png"]);
      expect(attached()).toEqual([]);
      await click(folderHeader());
      expect(attached()).toEqual(["second.png"]);
      expect((await goesTo("and this")).files).toEqual(["/pictures/second.png"]);
    });

    it("are there again when its chat cannot be started", async () => {
      await prepared();
      await attach("secret.png");
      const start = heldAnswer("thread/start");
      await sendNow("look at this");
      await start.asked();
      await start.fail("no chat today");
      await until(() => host.textContent?.includes("no chat today"), "the failure is said");
      expect(attached()).toEqual(["secret.png"]);
      expect(composer().value).toBe("look at this");
      expect((await goesTo("look at this")).files).toEqual(["/pictures/secret.png"]);
    });

    it("are not in the message for a folder chosen meanwhile when its chat cannot be started", async () => {
      await prepared();
      await attach("secret.png");
      const start = heldAnswer("thread/start");
      await sendNow("look at this");
      await start.asked();
      await listed();
      await start.fail("no chat today");
      await until(() => host.textContent?.includes("no chat today"), "the failure is said");
      expect(attached()).toEqual([]);
      expect(await goesTo("in the worktree")).toMatchObject({ cwd: folderNamed("listed"), files: [] });
    });

    it("are there again when they cannot be written", async () => {
      mainAnswers["work/attach"] = () => { throw new Error("the disk is full"); };
      await prepared();
      window.electronBridge!.pathForFile = () => "";
      await paste("secret.png");
      await sendNow("look at this");
      await until(() => host.textContent?.includes("the disk is full"), "the failure is said");
      expect(attached()).toEqual(["secret.png"]);
      expect(told()).toEqual([]);
    });

    it("of a second message that is refused while the first one's chat is being started stay", async () => {
      await prepared();
      const start = heldAnswer("thread/start");
      await sendNow("the first");
      await start.asked();
      await attach("second.png");
      await sendNow("the second");
      await settle();
      expect(attached()).toEqual(["second.png"]);
      await start.make();
      await until(() => told().length === 1, "the first message is sent");
      expect(told()[0]).toMatchObject({ text: "the first", files: [] });
    });

    it("wait with its words in its own chat when it fails after another place was chosen", async () => {
      await prepared();
      await attach("secret.png");
      const turn = heldAnswer("turn/start");
      await sendNow("look at this");
      await turn.asked();
      await listed();
      await turn.fail("the model is not there");
      await until(() => host.textContent?.includes("the model is not there"), "the failure is said");
      expect(attached()).toEqual([]);
      await follow({ thread: "thread-1" });
      await settle();
      expect(attached()).toEqual(["secret.png"]);
      expect(composer().value).toBe("look at this");
    });

    it("added in a new chat are not sent from a chat that is opened instead", async () => {
      await prepared();
      await attach("secret.png");
      await openChat();
      await settle();
      expect(attached()).toEqual([]);
      expect(await goesTo("in the open chat")).toMatchObject({ id: "thread-0", files: [] });
      await click(host.querySelector(".new-thread-button"));
      expect(attached()).toEqual(["secret.png"]);
    });

    it("of a question go with it alone when another message is sent elsewhere while they are written", async () => {
      mainAnswers["ask/upload"] = (message) => ({ path: `/written/${String(message.name)}` });
      await open(4);
      await follow({ page: "ask" });
      await attach("secret.png");
      const writing = holdCreate("ask/upload");
      await sendNow("a question");
      await until(() => started.length === 1, "the question is started");
      await settle();
      picked = folderNamed("chosen");
      await press("o");
      await settle();
      await act(async () => writing.make());
      await until(() => told().length === 1, "the question is sent");
      expect(told()[0].files).toEqual(["/written/secret.png"]);
      expect(await goesTo("for the folder")).toMatchObject({ cwd: picked, files: [] });
    });
  });

  describe("a message that is not sent, with the new chat's composer in use for another by then (#3795)", () => {
    const words = "look at this";
    /** A long paste is an attachment: its text is nowhere else. */
    const long = Array.from({ length: 60 }, (_, line) => `pasted line ${line}`).join("\n");
    const rows = () => [...host.querySelectorAll('[aria-label="Messages that were not sent"] .queued')];
    const putBack = (text: string) => click([...(rows().find((row) => row.textContent?.includes(text))?.querySelectorAll("button") ?? [])].find((button) => button.textContent === "Put back"), `"${text}" that was not sent`);
    const listed = async () => { await click(titled(".project.permanent button", folderNamed("listed")), "the permanent worktree"); };
    const inFolder = (cwd: string, mode: "Local" | "Worktree") => (mode === "Local" ? expect(cwd).toBe(repo) : expect(path.dirname(path.dirname(cwd))).toBe(checkouts));
    async function pasteLong(): Promise<void> {
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", { value: { files: [], getData: () => long } });
      await act(async () => { composer().dispatchEvent(event); });
      expect(attached().at(-1)).toBe("Pasted text · 60 lines");
    }
    const prepared = async (mode: "Local" | "Worktree" = "Local") => {
      storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
      await open(4);
      await modeInRepo(mode);
    };
    /** Sends the message with a picture and a long paste; its chat is still being started. */
    async function sendAll() {
      await attach("secret.png");
      await pasteLong();
      const start = heldAnswer("thread/start");
      await sendNow(words);
      await start.asked();
      return start;
    }
    const failed = async (answer: ReturnType<typeof later>, why = "no chat today") => {
      await answer.fail(why);
      await until(() => host.textContent?.includes(why), "the failure is said");
    };
    /** Sends what the composer holds, and answers with where it went. */
    async function sendAgain(text: string) {
      const before = told().length;
      await pressSend();
      await until(() => told().length === before + 1, "it is sent again");
      expect(told()[before].text.startsWith(text)).toBe(true);
      return told()[before];
    }

    it.each(["Local", "Worktree"] as const)("is found again whole after another was sent elsewhere, and goes to its own place in %s", async (mode) => {
      await prepared(mode);
      const start = await sendAll();
      await listed();
      const other = await goesTo("in the worktree");
      expect(other).toMatchObject({ cwd: folderNamed("listed"), files: [] });
      await failed(start);
      expect(rows()).toHaveLength(1);
      expect(rows()[0].textContent).toContain("secret.png");
      expect(told()).toHaveLength(1);
      await putBack(words);
      expect(rows()).toEqual([]);
      expect(composer().value).toBe(words);
      expect(attached()).toEqual(["secret.png", "Pasted text · 60 lines"]);
      const again = await sendAgain(words);
      expect(again.text).toContain(long);
      expect(again.files).toEqual(["/pictures/secret.png"]);
      expect(again.id).not.toBe(other.id);
      inFolder(again.cwd, mode);
      expect(attached()).toEqual([]);
    });

    it.each(["Local", "Worktree"] as const)("leaves the other's words and files alone, and changes places with them, in %s", async (mode) => {
      await prepared(mode);
      const start = await sendAll();
      await listed();
      await attach("other.png");
      await act(async () => type(composer(), "for the worktree"));
      await failed(start);
      expect(composer().value).toBe("for the worktree");
      expect(attached()).toEqual(["other.png"]);
      await putBack(words);
      expect(composer().value).toBe(words);
      expect(rows()).toHaveLength(1);
      expect(rows()[0].textContent).toContain("other.png");
      const again = await sendAgain(words);
      inFolder(again.cwd, mode);
      expect(again.text).toContain(long);
      expect(again.files).toEqual(["/pictures/secret.png"]);
      await putBack("for the worktree");
      expect(rows()).toEqual([]);
      expect(await sendAgain("for the worktree")).toMatchObject({ text: "for the worktree", cwd: folderNamed("listed"), files: ["/pictures/other.png"] });
    });

    it("is not put into a second message for the same place", async () => {
      await prepared();
      const start = await sendAll();
      await click(host.querySelector(".new-thread-button"));
      await act(async () => type(composer(), "a second one"));
      await failed(start);
      expect(composer().value).toBe("a second one");
      expect(attached()).toEqual([]);
      await putBack(words);
      expect((await sendAgain(words)).text).toContain(long);
    });

    it("is listed over the chat that was opened meanwhile, and not hidden in the new chat's empty composer", async () => {
      await prepared();
      const start = await sendAll();
      await openChat();
      await failed(start);
      expect(rows()).toHaveLength(1);
      expect(composer().value).toBe("");
      await click(host.querySelector(".new-thread-button"));
      expect(composer().value).toBe("");
      expect(attached()).toEqual([]);
      await putBack(words);
      expect(composer().value).toBe(words);
      expect(attached()).toHaveLength(2);
      inFolder((await sendAgain(words)).cwd, "Local");
    });

    it("is not sent in the mode that was picked for the next chat meanwhile", async () => {
      await prepared("Worktree");
      const start = await sendAll();
      await placeIs("Local");
      await failed(start);
      expect(composer().value).toBe("");
      await putBack(words);
      expect(chip()).toContain("Worktree");
      inFolder((await sendAgain(words)).cwd, "Worktree");
    });

    it("can be deleted", async () => {
      await prepared();
      const start = await sendAll();
      await listed();
      await failed(start);
      await click(rows()[0].querySelector('button[aria-label="Delete this message"]'));
      expect(rows()).toEqual([]);
      expect(await goesTo("in the worktree")).toMatchObject({ cwd: folderNamed("listed"), files: [] });
    });

    it.each(["!make test", "/init in short words"])("is found again when it is the command %s", async (command) => {
      await prepared();
      const start = heldAnswer("thread/start");
      await sendNow(command);
      await start.asked();
      await listed();
      await act(async () => type(composer(), "for the worktree"));
      await failed(start);
      expect(composer().value).toBe("for the worktree");
      await putBack(command);
      expect(composer().value).toBe(command);
      await pressSend();
      await until(() => toldIn().length === 1, "it is run");
      expect(toldIn()).toEqual([repo]);
    });

    it.each(["!make test", "/init in short words"])("is back in its open chat when it is the command %s", async (command) => {
      await prepared();
      await openChat();
      const method = command.startsWith("!") ? "thread/shellCommand" : "turn/start";
      const answer = heldAnswer(method);
      await sendNow(command);
      await answer.asked();
      await failed(answer, "not now");
      expect(composer().value).toBe(command);
    });

    it("is found again when it is a cloud task, and goes to its own environment", async () => {
      cloud = [{ id: "env-1", label: "Spark" }];
      storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
      await open(4);
      await click(folderHeader());
      await click(host.querySelector(".location-chip"));
      await click(await vi.waitFor(() => {
        const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
        expect(found).toBeDefined();
        return found!;
      }));
      await pasteLong();
      const create = holdCreate("cloud/create");
      await sendNow(words);
      await listed();
      await act(async () => type(composer(), "for the worktree"));
      await act(async () => create.fail("no room in the cloud"));
      await until(() => host.textContent?.includes("no room in the cloud"), "the failure is said");
      expect(composer().value).toBe("for the worktree");
      expect(attached()).toEqual([]);
      const tasks: Record<string, unknown>[] = [];
      window.electronBridge!.sendMessageFromView = ((send) => async (message: unknown) => {
        if ((message as { type: string }).type === "cloud/create") tasks.push(message as Record<string, unknown>);
        return send(message);
      })(window.electronBridge!.sendMessageFromView.bind(window.electronBridge!));
      mainAnswers["cloud/create"] = () => ({ id: "task-1", title: words, prompt: words, status: "pending", environmentId: "env-1", environmentLabel: "Spark", branch: "main", assistantMessages: [], diff: "", error: null, url: null, updatedAt: null });
      await putBack(words);
      expect(chip()).toContain("Spark");
      await pressSend();
      await settle();
      expect(JSON.stringify(tasks)).toContain("pasted line 59");
      expect(JSON.stringify(tasks)).toContain("env-1");
      expect(started).toEqual([]);
    });

    it("is found again when it is a question, and another was written since", async () => {
      await open(4);
      await follow({ page: "ask" });
      await attach("secret.png");
      const start = heldAnswer("thread/start");
      await sendNow("a question");
      await start.asked();
      await press("n");
      await act(async () => type(composer(), "another question"));
      await failed(start);
      expect(composer().value).toBe("another question");
      expect(attached()).toEqual([]);
      mainAnswers["ask/upload"] = (message) => ({ path: `/written/${String(message.name)}` });
      await putBack("a question");
      expect(attached()).toEqual(["secret.png"]);
      expect((await sendAgain("a question")).files).toEqual(["/written/secret.png"]);
      await press("n");
      await putBack("another question");
      expect(await sendAgain("another question")).toMatchObject({ files: [] });
    });

    it.each(["and a new question was begun", "in the same composer"])("stays an incognito question when incognito is switched off since, %s", async (since) => {
      await open(4);
      const incognito = async () => {
        await click(host.querySelector('.composer button[aria-haspopup="menu"]'), "the add menu");
        await click([...host.querySelectorAll('[role="menuitemcheckbox"]')].find((entry) => /temporary|incognito/i.test(entry.textContent ?? "")), "the incognito switch");
      };
      await follow({ page: "ask" });
      await incognito();
      expect(host.querySelector(".incognito-banner")).not.toBeNull();
      const start = heldAnswer("thread/start");
      await sendNow("between us");
      await start.asked();
      if (since !== "in the same composer") await press("n");
      await incognito();
      expect(host.querySelector(".incognito-banner")).toBeNull();
      await failed(start);
      expect(composer().value).toBe("");
      await putBack("between us");
      expect(host.querySelector(".incognito-banner")).not.toBeNull();
      await sendAgain("between us");
      expect(requests.filter((request) => request.method === "thread/start").at(-1)!.params.ephemeral).toBe(true);
    });

    // One test for each thing that can happen while such a message waits. The place is the message's own: the window's next chat never gets it.
    describe.each(["Local", "Worktree"] as const)("keeps its one place in %s", (mode) => {
      const other = () => folderNamed("other");
      const otherHeader = () => click(titled(".project h2", other()), "the other folder");
      const named = (id: string, name: string, ...roots: string[]) => ({ id, name, roots: roots.map((root) => ({ path: root })), metadata: {} as Record<string, unknown>, position: 0 });
      const projectHeader = (name: string) => click([...host.querySelectorAll(".server-project h2")].find((header) => header.textContent?.includes(name)), `the project ${name}`);
      /** The window on the repository, with a chat in another folder and two named projects, whose changes the server keeps. */
      async function ready() {
        run(repo, "worktree", "add", "-q", folderNamed("listed"));
        projects = [named("p1", "Named", repo, folderNamed("second")), named("p2", "Second one", other())];
        storedPrefs = { permanentWorktrees: [folderNamed("listed")], welcomed: true };
        appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), thread("thread-8", other())], nextCursor: null });
        appServer["project/update"] = (params) => {
          projects = projects.map((project) => ((project as { id: string }).id === params.projectId ? { ...(project as object), ...(params.metadata ? { metadata: params.metadata } : {}), ...(params.name ? { name: params.name } : {}) } : project));
          return { project: projects.find((project) => (project as { id: string }).id === params.projectId) };
        };
        await open(9);
        await modeInRepo(mode);
      }
      /** The same for the named project: the message is written for it. */
      const readyInProject = async () => { await ready(); await projectHeader("Named"); await placeIs(mode); };
      /** The server's list of projects changed somewhere else. */
      const changedElsewhere = async (change: (project: Record<string, unknown>) => object) => {
        projects = projects.map((project) => ((project as { id: string }).id === "p1" ? change(project as Record<string, unknown>) : project));
        await act(async () => say({ method: "project/changed", params: {} }));
        await settle();
      };
      /** Not sent, and listed: a chat was opened before the answer came. */
      const listedNow = async () => { const start = await sendAll(); await openChat(); await failed(start); };
      /** Not sent, and in the composer: nothing was chosen before the answer came. */
      const openedNow = async () => { const start = await sendAll(); await failed(start); expect(composer().value).toBe(words); };
      const waiting = { "that is listed": listedNow, "that is in the composer again": openedNow };
      const phases = Object.keys(waiting) as (keyof typeof waiting)[];
      const whole = (sentOne: { text: string; files: unknown[] }) => { expect(sentOne.text).toContain(long); expect(sentOne.files).toEqual(["/pictures/secret.png"]); };
      /** It is listed, and nothing of it is in the composer. */
      const onlyListed = () => {
        expect(rows().filter((row) => row.textContent?.includes(words))).toHaveLength(1);
        expect(composer().value).toBe("");
        expect(attached()).toEqual([]);
      };
      /** Presses Send, and nothing is started or sent. */
      async function sendsNothing() {
        const before = [startedWith().length, told().length];
        await pressSend();
        await settle();
        expect([startedWith().length, told().length]).toEqual(before);
      }
      const lastStart = () => requests.filter((request) => request.method === "thread/start").at(-1)!.params;
      const home = (folder: string) => (mode === "Local" ? expect(lastStart().cwd).toBe(folder) : expect(path.dirname(path.dirname(String(lastStart().cwd)))).toBe(checkouts));

      // The two orders the last review found, told by what the server is asked alone.
      it("and none of it goes to a folder whose header is clicked with a chat still open", async () => {
        await ready();
        await listedNow();
        await otherHeader();
        await placeIs("Local");
        await sendNow("for the other folder");
        await until(() => told().length === 1, "the other message is sent");
        expect(told()[0]).toMatchObject({ text: "for the other folder", cwd: other(), files: [] });
        expect(JSON.stringify(requests.filter((request) => request.method === "turn/start"))).not.toContain("pasted line");
      });

      it("and starts no chat without the project it was written for", async () => {
        await readyInProject();
        const start = await sendAll();
        await otherHeader();
        await act(async () => type(composer(), "for the other folder"));
        await failed(start);
        const before = startedWith().length;
        const checkoutsAsked = () => sent.filter((message) => (message as { type?: string }).type === "worktree/create" && (message as { sourceCwd?: string }).sourceCwd === repo).length;
        const made = checkoutsAsked();
        await changedElsewhere((project) => ({ ...project, metadata: { "ragon.removed": "1" } }));
        await putBack(words);
        await act(async () => type(composer(), ""));
        await sendNow(words);
        await settle();
        const since = startedWith().slice(before);
        expect(checkoutsAsked()).toBe(made);
        expect(since.filter((asked) => asked.cwd === repo || path.dirname(path.dirname(String(asked.cwd))) === checkouts)).toEqual([]);
      });

      it.each(phases)("when another folder is chosen: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        await otherHeader();
        onlyListed();
        const there = await (async () => { await placeIs("Local"); return goesTo("for the other folder"); })();
        expect(there).toMatchObject({ cwd: other(), files: [] });
        await putBack(words);
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, mode);
      });

      it.each(phases)("when a chat is opened and left again: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        await openChat();
        onlyListed();
        expect(await goesTo("in the open chat")).toMatchObject({ id: "thread-0", files: [] });
        await click(host.querySelector(".new-thread-button"));
        onlyListed();
        await putBack(words);
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, mode);
      });

      it.each(phases)("when Ask is opened and left again: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        await follow({ page: "ask" });
        onlyListed();
        await click(host.querySelector(".mode-button"), "the switch between Ask and Work");
        await click(host.querySelectorAll('.mode-switch [role="menuitemradio"]')[1], "Work");
        await click(host.querySelector(".new-thread-button"));
        onlyListed();
        // From Ask as well: it goes to Work, where it was written.
        await follow({ page: "ask" });
        await putBack(words);
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, mode);
      });

      it("when a cloud task is put in front of it", async () => {
        cloud = [{ id: "env-1", label: "Spark" }];
        mainAnswers["cloud/tasks"] = () => ({ enabled: true, tasks: [{ id: "task-1", title: "in the cloud", status: "ready", environmentLabel: "Spark", updatedAt: null, url: null }], cursor: null, error: null });
        // The view reads it again by itself: only the click is answered.
        let reads = 0;
        mainAnswers["cloud/task"] = () => (reads++ ? new Promise(() => {}) : { id: "task-1", title: "in the cloud", prompt: "in the cloud", status: "pending", environmentId: "env-1", environmentLabel: "Spark", branch: "main", assistantMessages: [], diff: "", error: null, url: null, updatedAt: null });
        await ready();
        await openedNow();
        await click(host.querySelector(".location-chip"));
        await click(await vi.waitFor(() => { const found = host.querySelector('[role="menuitem"][title="in the cloud"]'); expect(found).not.toBeNull(); return found!; }), "the cloud task");
        await until(() => host.querySelector(".cloud-task-view"), "the task is shown");
        await settle();
        expect(rows().filter((row) => row.textContent?.includes(words))).toHaveLength(1);
        await click(host.querySelector(".new-thread-button"));
        onlyListed();
        await putBack(words);
        whole(await sendAgain(words));
      });

      it.each(phases)("when a project is chosen: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        await projectHeader("Second one");
        onlyListed();
        await placeIs("Local");
        await goesTo("for the project");
        expect(lastStart()).toMatchObject({ cwd: other(), projectId: "p2" });
        await putBack(words);
        whole(await sendAgain(words));
        home(repo);
        expect(lastStart().projectId).toBeUndefined();
      });

      it.each(phases)("when its project is removed from the sidebar: one %s", async (phase) => {
        await readyInProject();
        await waiting[phase]();
        await click(host.querySelector('button[aria-label="Project Named"]'));
        await click(button("Remove from the sidebar"));
        await until(() => ![...host.querySelectorAll(".server-project h2")].some((header) => header.textContent?.includes("Named")), "the project is gone");
        await click(host.querySelector(".new-thread-button"));
        await putBack(words);
        onlyListed();
        await sendsNothing();
        // Another project is chosen for it by the user.
        await projectHeader("Second one");
        await placeIs("Local");
        onlyListed();
        await click(button("Use here"));
        expect(composer().value).toBe(words);
        whole(await sendAgain(words));
        expect(lastStart()).toMatchObject({ cwd: other(), projectId: "p2" });
      });

      it.each(phases)("when its project is removed in another window, and is there again: one %s", async (phase) => {
        await readyInProject();
        await waiting[phase]();
        await changedElsewhere((project) => ({ ...project, metadata: { "ragon.removed": "1" } }));
        await click(host.querySelector(".new-thread-button"));
        onlyListed();
        await sendsNothing();
        await sendNow("typed since");
        await settle();
        expect(told()).toEqual([]);
        expect(composer().value).toBe("typed since");
        await changedElsewhere((project) => ({ ...project, metadata: {} }));
        // What was typed is still there: the message does not come back over it by itself.
        expect(composer().value).toBe("typed since");
        await putBack(words);
        whole(await sendAgain(words));
        home(repo);
        expect(lastStart()).toMatchObject({ projectId: "p1", runtimeWorkspaceRoots: [folderNamed("second")] });
      });

      it.each(phases)("when its project is renamed: one %s", async (phase) => {
        await readyInProject();
        await waiting[phase]();
        await changedElsewhere((project) => ({ ...project, name: "Another name" }));
        if (phase === "that is listed") {
          expect(rows()[0].textContent).toContain("Another name");
          await putBack(words);
        }
        whole(await sendAgain(words));
        home(repo);
        expect(lastStart().projectId).toBe("p1");
      });

      it.each(phases)("when its project gets another folder: one %s", async (phase) => {
        await readyInProject();
        await waiting[phase]();
        await changedElsewhere((project) => ({ ...project, roots: [{ path: folderNamed("listed") }] }));
        if (phase === "that is listed") await putBack(words);
        whole(await sendAgain(words));
        expect(lastStart().projectId).toBe("p1");
        if (mode === "Local") expect(lastStart().cwd).toBe(folderNamed("listed"));
      });

      it.each(phases)("when its folder is gone: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        fs.renameSync(repo, path.join(dir, "moved"));
        if (phase === "that is listed") await putBack(words);
        await sendsNothing();
        onlyListed();
        expect(rows()[0].textContent).toContain("not there");
        await sendsNothing();
        fs.renameSync(path.join(dir, "moved"), repo);
        await putBack(words);
        whole(await sendAgain(words));
        home(repo);
      });

      it.each(phases)("when its worktree is gone: one %s", async (phase) => {
        await ready();
        await listed();
        await waiting[phase]();
        run(repo, "worktree", "remove", "--force", folderNamed("listed"));
        if (phase === "that is listed") await putBack(words);
        await sendsNothing();
        onlyListed();
        await otherHeader();
        await placeIs("Local");
        onlyListed();
        await click(button("Use here"));
        whole(await sendAgain(words));
        expect(lastStart().cwd).toBe(other());
      });

      it("when the mode of the next chat is switched", async () => {
        await ready();
        await listedNow();
        await click(host.querySelector(".new-thread-button"));
        const switched = mode === "Local" ? "Worktree" : "Local";
        await placeIs(switched);
        onlyListed();
        inFolder((await goesTo("in the other mode")).cwd, switched);
        await putBack(words);
        await until(() => chip().includes(mode), "the message's own mode is shown");
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, mode);
        // The next chat's own mode is as the user left it.
        await click(host.querySelector(".new-thread-button"));
        await until(() => chip().includes(switched), "the mode the user picked is shown");
      });

      it("when the mode is switched under it in the composer, which is the user's word on this message", async () => {
        await ready();
        await openedNow();
        const switched = mode === "Local" ? "Worktree" : "Local";
        await placeIs(switched);
        expect(composer().value).toBe(words);
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, switched);
      });

      it("when a second one is not sent either", async () => {
        await ready();
        const start = await sendAll();
        await otherHeader();
        await placeIs("Local");
        const second = heldAnswer("thread/start");
        await sendNow("the second");
        await second.asked();
        await failed(start, "no first chat");
        await failed(second, "no second chat");
        await openChat();
        expect(rows()).toHaveLength(2);
        await putBack(words);
        const first = await sendAgain(words);
        whole(first);
        inFolder(first.cwd, mode);
        await putBack("the second");
        expect(await sendAgain("the second")).toMatchObject({ cwd: other(), files: [] });
        expect(rows()).toEqual([]);
      });

      it("when a second one is typed while it is sent again from the list, for the place the window shows then", async () => {
        await ready();
        await listedNow();
        await otherHeader();
        await placeIs("Local");
        await putBack(words);
        const start = heldAnswer("thread/start");
        await pressSend();
        await start.asked();
        await act(async () => type(composer(), "for the other folder"));
        await failed(start, "not this time either");
        expect(composer().value).toBe("for the other folder");
        expect(await sendAgain("for the other folder")).toMatchObject({ cwd: other(), files: [] });
        await putBack(words);
        const again = await sendAgain(words);
        whole(again);
        inFolder(again.cwd, mode);
      });

      it("when a link brings a prompt while it is in the composer", async () => {
        await ready();
        await openedNow();
        await follow({ prompt: "from the link" });
        expect(composer().value).toBe("from the link");
        expect(rows()).toHaveLength(1);
        expect((await goesTo("from the link")).files).toEqual([]);
        await putBack(words);
        whole(await sendAgain(words));
      });

      it.each(phases)("when the window is hidden and shown, and not when it is closed: one %s", async (phase) => {
        await ready();
        await waiting[phase]();
        await act(async () => { document.dispatchEvent(new Event("visibilitychange")); window.dispatchEvent(new Event("focus")); });
        await settle();
        if (phase === "that is listed") expect(rows()).toHaveLength(1);
        else expect(composer().value).toBe(words);
        act(() => root.unmount());
        root = createRoot(host);
        await open(9);
        await click(folderHeader());
        expect(rows()).toEqual([]);
        expect(composer().value).toBe("");
        expect(told()).toEqual([]);
        await placeIs("Local");
        expect(await goesTo("in the new window")).toMatchObject({ cwd: repo, files: [] });
      });
    });

    describe.each(["an ordinary", "an incognito"] as const)("keeps its one place as %s question", (kind) => {
      const incognito = kind === "an incognito";
      const banner = () => host.querySelector(".incognito-banner") !== null;
      const toggle = async () => {
        await click(host.querySelector('.composer button[aria-haspopup="menu"]'), "the add menu");
        await click([...host.querySelectorAll('[role="menuitemcheckbox"]')].find((entry) => /temporary|incognito/i.test(entry.textContent ?? "")), "the incognito switch");
      };
      const lastStart = () => requests.filter((request) => request.method === "thread/start").at(-1)!.params;
      const projectHeader = (name: string) => click([...host.querySelectorAll(".server-project h2")].find((header) => header.textContent?.includes(name)), `the project ${name}`);
      /** The window in Ask, on the project Named, with a saved question to open. */
      async function ready() {
        mainAnswers["ask/upload"] = (message) => ({ path: `/written/${String(message.name)}` });
        projects = [{ id: "p1", name: "Named", roots: [{ path: repo }], metadata: {}, position: 0 }, { id: "p2", name: "Second one", roots: [], metadata: {}, position: 1 }];
        await openQuestion();
        await press("n");
        await projectHeader("Named");
        if (incognito) await toggle();
        expect(banner()).toBe(incognito);
      }
      /** Not sent, with a saved question in front by then. */
      async function listedNow() {
        await attach("secret.png");
        const start = heldAnswer("thread/start");
        await sendNow(words);
        await start.asked();
        await follow({ thread: "question-0" });
        await failed(start);
        expect(rows()).toHaveLength(1);
      }
      /** Not sent, and in the composer: nothing was chosen before the answer came. */
      async function openedNow() {
        await attach("secret.png");
        const start = heldAnswer("thread/start");
        await sendNow(words);
        await start.asked();
        await failed(start);
        expect(rows()).toEqual([]);
        expect(composer().value).toBe(words);
        expect(banner()).toBe(incognito);
      }
      const asItWas = async () => {
        expect(await sendAgain(words)).toMatchObject({ files: ["/written/secret.png"] });
        if (incognito) expect(lastStart().ephemeral).toBe(true);
        else expect(lastStart().ephemeral).toBeUndefined();
        expect(lastStart().projectId).toBe(incognito ? undefined : "p1");
      };

      it("when incognito is switched after it was not sent", async () => {
        await ready();
        await listedNow();
        await press("n");
        await toggle();
        expect(banner()).toBe(!incognito);
        expect(composer().value).toBe("");
        expect(attached()).toEqual([]);
        await sendNow("the other kind");
        await until(() => told().length === 1, "the other question is asked");
        expect(lastStart().ephemeral ?? false).toBe(!incognito);
        expect(told()[0]).toMatchObject({ text: "the other kind", files: [] });
        await putBack(words);
        expect(banner()).toBe(incognito);
        await asItWas();
      });

      it("when incognito is switched under it in the composer, which is the user's word on this question", async () => {
        await ready();
        await openedNow();
        await toggle();
        expect(banner()).toBe(!incognito);
        expect(composer().value).toBe(words);
        expect((await sendAgain(words)).files).toEqual(["/written/secret.png"]);
        expect(lastStart().ephemeral ?? false).toBe(!incognito);
        expect(lastStart().projectId).toBe(incognito ? "p1" : undefined);
        // The next question's own setting is as it was.
        await press("n");
        expect(banner()).toBe(incognito);
      });

      it("when another question is opened and left again, with it in the composer", async () => {
        await ready();
        await openedNow();
        await follow({ thread: "question-0" });
        await settle();
        expect(composer().value).toBe("");
        expect(attached()).toEqual([]);
        await press("n");
        expect(composer().value).toBe("");
        expect(rows()).toHaveLength(1);
        await putBack(words);
        await asItWas();
      });

      it.each(["that is listed", "that is in the composer again"])("when another project is chosen: one %s", async (phase) => {
        await ready();
        await (phase === "that is listed" ? listedNow() : openedNow());
        await projectHeader("Second one");
        expect(composer().value).toBe("");
        if (banner()) await toggle();
        await goesTo("for the second");
        expect(lastStart().projectId).toBe("p2");
        await putBack(words);
        await asItWas();
      });

      it("when its project is removed in another window", async () => {
        await ready();
        await listedNow();
        await press("n");
        const before = startedWith().length;
        projects = projects.slice(1);
        await act(async () => say({ method: "project/changed", params: {} }));
        await settle();
        await putBack(words);
        if (incognito) return void (await asItWas()); // It joins no project, so it misses none.
        expect(composer().value).toBe("");
        await sendNow("typed since");
        await settle();
        expect(startedWith()).toHaveLength(before);
        await projectHeader("Second one");
        await click(button("Use here"));
        expect(rows().map((row) => row.textContent).join()).toContain("typed since");
        await sendAgain(words);
        expect(lastStart().projectId).toBe("p2");
      });

      it("and is not asked for Work's next chat, whose place stays", async () => {
        await ready();
        await listedNow();
        await follow({ cwd: folderNamed("linked") });
        await settle();
        expect(composer().value).toBe("");
        await putBack(words);
        await asItWas();
        await click(host.querySelector(".mode-button"), "the switch between Ask and Work");
        await click(host.querySelectorAll('.mode-switch [role="menuitemradio"]')[1], "Work");
        await click(host.querySelector(".new-thread-button"));
        expect((await goesTo("in the link's folder")).cwd).toBe(folderNamed("linked"));
      });
    });

    it("is listed when it comes from Quick Entry and a question is being written", async () => {
      await open(4);
      await follow({ page: "ask" });
      await act(async () => type(composer(), "being written"));
      const start = heldAnswer("thread/start");
      await follow({ page: "ask", prompt: "asked quickly", send: true });
      await start.asked();
      await failed(start);
      expect(composer().value).toBe("being written");
      await putBack("asked quickly");
      expect(composer().value).toBe("asked quickly");
      expect(rows()[0].textContent).toContain("being written");
    });

    it("is back in the side chat's own box", async () => {
      await open(4);
      await openChat();
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      const turn = heldAnswer("turn/start");
      await act(async () => type(box, "beside it"));
      await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      await turn.asked();
      await act(async () => type(box, "typed since"));
      await failed(turn, "the model is not there");
      expect(box.value).toBe("beside it\n\ntyped since");
    });

    it.each([true, false])("goes after the side chat's message before it, which was taken: %s (#6311)", async (taken) => {
      await open(4);
      await openChat();
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      const send = async (words: string) => {
        await act(async () => type(box, words));
        await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      };
      const sends = () => requests.filter(({ method }) => ["turn/start", "turn/steer", "thread/queue/add"].includes(method));
      const turn = heldAnswer("turn/start");
      await send("first beside");
      await send("second beside");
      await turn.asked();
      await settle();
      expect(sends()).toHaveLength(1);
      if (taken) await turn.make();
      else await failed(turn, "the model is not there");
      await settle();
      // Each is there once: the second one with the turn of the first, or as the first message when that did not go.
      expect(sends()).toHaveLength(2);
      expect(JSON.stringify(sends()[1].params)).toContain("second beside");
      expect(box.value).toBe(taken ? "" : "first beside");
    });
  });

  describe("a kept message belongs to one account and one incognito question (#3795)", () => {
    const words = "for this account only";
    const picture = "own.png";
    const signedOut = { lang: "en", text: {}, reachable: true, accounts: true, passwordLogin: true, setup: false, local: true, node: "node-1", primary: "node-1", primaryId: "node-1-id", signedIn: false, user: null, role: null, apiKey: false, error: null, replaced: null };
    const as = (user: string) => ({ ...signedOut, signedIn: true, user, role: "user" });
    const noAccounts = { ...signedOut, accounts: false };
    /** What `ragon login status --json` says; an error when it cannot be read. */
    let state: unknown;
    const account = (first: unknown) => {
      state = first;
      storedPrefs = { welcomed: true };
      mainAnswers["account/state"] = () => { if (state instanceof Error) throw state; return state; };
      mainAnswers["account/signOut"] = () => { state = signedOut; return { ok: true, message: null }; };
      mainAnswers["account/signIn"] = (message) => { state = as(String(message.username)); return { ok: true, username: message.username, role: "user", mustChangePassword: false }; };
      mainAnswers["ask/upload"] = (message) => ({ path: `/written/${String(message.name)}` });
    };
    /** The same, but the window's first reading of it waits: what is written until then is written before anybody is known. */
    const firstReading = (next: unknown) => {
      const answer = later();
      account(next);
      mainAnswers["account/state"] = async () => { await answer.promise; if (state instanceof Error) throw state; return state; };
      return answer;
    };
    /** The account is another one by now, as the agent's server tells every window. */
    const accountIs = async (next: unknown) => {
      state = next;
      await act(async () => say({ method: "account/updated", params: { authMode: null, planType: null } }));
      await settle();
    };
    /** The entry also names the account it signs out, so its text is more than its label. */
    const logOutEntry = () => [...host.querySelectorAll(".avatar-menu button")].find((item) => item.textContent?.startsWith("Log out"));
    const logOut = async () => {
      await click(host.querySelector(".avatar-button"), "the account menu");
      const entry = logOutEntry();
      expect(entry?.querySelector(".menu-key")?.textContent).toBe("Signed in as ann (user)");
      await click(entry, "Log out");
      await until(() => host.querySelector(".account-gate"), "the sign-in is shown");
      await settle();
    };
    const signIn = async (user: string) => {
      const field = host.querySelector<HTMLInputElement>('.account-gate input[name="username"]')!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, user);
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await click(host.querySelector('.account-gate button[type="submit"]'), "Sign in");
      await until(() => !host.querySelector(".account-gate"), "the account is signed in");
      await settle();
    };
    /** Every way from one account to another. */
    const changes: Record<string, () => Promise<void>> = {
      "signs in after Log out": async () => { await logOut(); await signIn("bob"); },
      "signs in from somewhere else": () => accountIs(as("bob")),
      "is replaced by a node without accounts": () => accountIs(noAccounts),
    };
    it("discards a side chat that opens after an account change", async () => {
      account(as("ann"));
      await open(4);
      await openChat();
      await settle();
      const start = heldAnswer("thread/start");
      await sendNow("/side");
      await start.asked();
      await accountIs(as("bob"));
      await start.make();
      await until(() => started.length === 1, "the side chat is started");
      await settle();
      expect(host.querySelector(".side-chat")).toBeNull();
      expect(requests.filter((request) => request.method === "thread/unsubscribe").map((request) => request.params.threadId)).toEqual([started[0].id]);
    });

    const rows = () => [...host.querySelectorAll('[aria-label="Messages that were not sent"] .queued')];
    const newChat = () => click(host.querySelector(".new-thread-button"), "New chat");
    const newQuestion = async () => { await follow({ page: "ask" }); await press("n"); };
    const send = pressSend;
    const recall = () => act(async () => { composer().focus(); composer().setSelectionRange(0, 0); composer().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true, cancelable: true })); });
    const empty = (where: string) => {
      expect(rows().map((row) => row.textContent), where).toEqual([]);
      expect(composer().value, where).toBe("");
      expect(attached(), where).toEqual([]);
      expect(host.textContent, where).not.toContain(words);
      expect(host.innerHTML, where).not.toContain(picture);
    };
    const openChatNamed = async (id: string) => { await follow({ thread: id }); await settle(); };
    /** Looks everywhere a kept message is shown, recall included, and sends one of the user's own from each place. */
    async function onlyOwn(chats: string[] = ["thread-0"]) {
      const before = told().length;
      // A saved chat's own messages may come back in it.
      const look = async (where: string) => {
        empty(where);
        await recall();
        expect(composer().value, `${where}, recalled`).not.toContain(words);
        await act(async () => type(composer(), ""));
      };
      await newQuestion();
      await look("a new question");
      for (const id of chats) { await openChatNamed(id); await look(id); }
      await openChatNamed("thread-0");
      await click(folderHeader());
      await look("a new chat");
      expect((await goesTo("my own")).files).toEqual([]);
      expect(told().slice(before).map((entry) => entry.text)).toEqual(["my own"]);
    }
    const write = async () => { await attach(picture); await act(async () => type(composer(), words)); };
    const failed = async (answer: ReturnType<typeof later>) => { await answer.fail("not today"); await settle(); };

    /** Where a message is kept: how it comes there, and how it is found again. `late` settles what is still asked for. */
    const kept: Record<string, () => Promise<{ late?: (how: "fails" | "succeeds") => Promise<void>; found: () => Promise<void>; foundAfterReading?: () => Promise<void> }>> = {
      "written in a new chat": async () => { await click(folderHeader()); await write(); return { found: newChat }; },
      "written in an open chat": async () => { await openChatNamed("thread-0"); await write(); return { found: () => openChatNamed("thread-0") }; },
      "written as a new question": async () => { await newQuestion(); await write(); return { found: newQuestion }; },
      "listed as not sent": async () => {
        await click(folderHeader());
        await write();
        const start = heldAnswer("thread/start");
        await send();
        await start.asked();
        await openChatNamed("thread-0");
        await failed(start);
        expect(rows()).toHaveLength(1);
        return { found: async () => { await click(button("Put back"), "Put back"); } };
      },
      "in the composer again after it was not sent": async () => {
        await click(folderHeader());
        await write();
        const start = heldAnswer("thread/start");
        await send();
        await start.asked();
        await failed(start);
        expect(composer().value).toBe(words);
        return {
          found: async () => { await click(button("Put back"), "Put back"); },
          // It stays opened while the account only cannot be read.
          foundAfterReading: async () => { expect(button("Put back")).toBeFalsy(); expect(composer().value).toBe(words); },
        };
      },
    };
    describe.each(Object.keys(kept))("a message %s", (where) => {
      it.each(Object.keys(changes))("is not another account's, who %s", async (change) => {
        account(as("ann"));
        await open(4);
        await settle();
        await kept[where]();
        await changes[change]();
        const said = host.textContent;
        await onlyOwn();
        expect(said).toContain("were thrown away");
        // It was thrown away, not only put out of sight.
        await accountIs(as("ann"));
        await newChat();
        empty("the first account again");
      });

      it("is there again, whole, when the same account signs in again", async () => {
        account(as("ann"));
        await open(4);
        await settle();
        const { found } = await kept[where]();
        await logOut();
        empty("signed out");
        await signIn("ann");
        await found();
        expect(composer().value).toBe(words);
        expect(attached()).toEqual([picture]);
        await send();
        await until(() => told().length === 1, "it is sent");
        expect(told()[0].text).toBe(words);
        expect(told()[0].files).toHaveLength(1);
      });

      it("stays while the account is read again, and waits when it cannot be read", async () => {
        account(as("ann"));
        await open(4);
        await settle();
        const { found, foundAfterReading = found } = await kept[where]();
        await accountIs(as("ann"));
        expect(host.textContent).not.toContain("were thrown away");
        await accountIs(new Error("no answer"));
        empty("not known who is signed in");
        await accountIs(as("ann"));
        await foundAfterReading();
        expect(composer().value).toBe(words);
        expect(attached()).toEqual([picture]);
      });
    });

    /** What a message waits for on its way, per request; each is answered only after the account is another one. */
    const onTheWay: Record<string, { ask: boolean; open: boolean; hold: () => { asked: () => Promise<void>; make: () => Promise<void>; fail: () => Promise<void> } }> = (() => {
      const server = (method: string) => () => { const answer = heldAnswer(method); return { asked: answer.asked, make: () => answer.make(), fail: () => answer.fail("not today") }; };
      const main = (type: string) => () => {
        const answer = holdCreate(type);
        return { asked: () => settle(), make: () => act(async () => answer.make()), fail: () => act(async () => answer.fail("not today")) };
      };
      return {
        "the start of its chat": { ask: false, open: false, hold: server("thread/start") },
        "the start of its question": { ask: true, open: false, hold: server("thread/start") },
        "the picture of its question": { ask: true, open: true, hold: main("ask/upload") },
        "the turn of its open chat": { ask: false, open: true, hold: server("turn/start") },
        "the turn of its question": { ask: true, open: true, hold: server("turn/start") },
      };
    })();
    describe.each(Object.keys(onTheWay))("a message that waits for %s", (what) => {
      const { ask, open: inOpen, hold } = onTheWay[what];
      const begun = async () => {
        account(as("ann"));
        if (ask && inOpen) { await openQuestion(); } else { await open(4); }
        await settle();
        if (ask && !inOpen) await newQuestion();
        if (!ask && inOpen) await openChatNamed("thread-0");
        if (!ask && !inOpen) await click(folderHeader());
        await write();
        const held = hold();
        await send();
        await held.asked();
        return held;
      };
      describe.each(["fails", "is answered"] as const)("which %s", (how) => {
        const settled = async (held: Awaited<ReturnType<typeof begun>>) => { await (how === "fails" ? held.fail() : held.make()); await settle(); };
        const before = what.startsWith("the turn") ? 1 : 0;

        it.each(Object.keys(changes))("after another account %s, is not that one's and is not sent", async (change) => {
          const held = await begun();
          await changes[change]();
          await settled(held);
          expect(told()).toHaveLength(before);
          await onlyOwn(ask && inOpen ? ["thread-0", "question-0"] : ["thread-0", ...started.map((chat) => chat.id)]);
        });

        it("while nobody is signed in, waits for its own account", async () => {
          const held = await begun();
          await logOut();
          await settled(held);
          empty("signed out");
          expect(told()).toHaveLength(before);
          await signIn("ann");
          if (what.startsWith("the turn") && how === "is answered") return;
          const again = button("Put back");
          if (again) await click(again);
          else await openChatNamed(ask && inOpen ? "question-0" : inOpen ? "thread-0" : started[0].id);
          expect(composer().value).toBe(words);
          expect(attached()).toEqual([picture]);
        });
      });
    });

    it.each(["fails", "is answered"] as const)("a picture that is written for a chat when another account signs in, which %s, is not sent", async (how) => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await write();
      window.electronBridge!.pathForFile = () => "";
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", { value: { files: [new File(["x"], "pasted.png", { type: "image/png" })], getData: () => "" } });
      await act(async () => { composer().dispatchEvent(event); });
      mainAnswers["work/attach"] = () => "/written/pasted.png";
      const written = holdCreate("work/attach");
      await send();
      await settle();
      expect(sent.some((message) => message.type === "work/attach")).toBe(false);
      await accountIs(as("bob"));
      await act(async () => (how === "fails" ? written.fail("the disk is full") : written.make()));
      await settle();
      expect(told()).toEqual([]);
      await onlyOwn(["thread-0", "thread-1"]);
    });

    /** The other ways to send, each held until the account is another one: what is asked for, and what must not follow it. */
    const otherSends: Record<string, { go: () => Promise<void>; waits: string; carries: string }> = {
      "a command": { go: async () => { await click(folderHeader()); await sendNow(`!${words}`); }, waits: "thread/start", carries: "thread/shellCommand" },
      "/init": { go: async () => { await click(folderHeader()); await sendNow(`/init ${words}`); }, waits: "thread/start", carries: "turn/start" },
      "a question from Quick Entry": { go: () => follow({ page: "ask", prompt: words, send: true }), waits: "thread/start", carries: "turn/start" },
      "an edit in a new chat": {
        go: async () => {
          appServer["thread/read"] = () => ({ thread: { ...thread("thread-0", repo), turns: [{ ...userTurn, items: [{ type: "userMessage", id: "item-1", content: [{ type: "text", text: words, text_elements: [] }] }] }] } });
          appServer["thread/fork"] = () => ({ thread: thread("fork-0", repo) });
          await openChatNamed("thread-0");
          await sendNow("/edit");
          appServer["thread/read"] = (params) => ({ thread: thread(String(params.threadId), repo) });
        },
        waits: "thread/fork", carries: "turn/start",
      },
    };
    describe.each(Object.keys(otherSends))("%s that waits", (what) => {
      it.each(["fails", "is answered"] as const)("and then %s is not another account's", async (how) => {
        account(as("ann"));
        await open(4);
        await settle();
        const { go, waits, carries } = otherSends[what];
        const held = heldAnswer(waits);
        await go();
        await held.asked();
        await accountIs(as("bob"));
        await (how === "fails" ? held.fail("not today") : held.make());
        await settle();
        expect(requests.filter((request) => request.method === carries)).toEqual([]);
        if (what !== "an edit in a new chat") return onlyOwn();
        // The first chat's own messages are the server's; the new one's composer is the window's.
        await openChatNamed("fork-0");
        expect(composer().value).toBe("");
      });
    });

    it("a cloud task that cannot be made is not another account's", async () => {
      cloud = [{ id: "env-1", label: "Spark" }];
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await click(host.querySelector(".location-chip"));
      await click(await vi.waitFor(() => {
        const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
        expect(found).toBeDefined();
        return found!;
      }));
      const create = holdCreate("cloud/create");
      await sendNow(words);
      await settle();
      await accountIs(as("bob"));
      await act(async () => create.fail("no room in the cloud"));
      await settle();
      const said = host.textContent;
      await click(folderHeader());
      empty("a new chat");
      await newQuestion();
      empty("a new question");
      expect(said).toContain("were thrown away");
    });

    it("what the side chat holds is not another account's", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      await act(async () => type(box, words));
      await accountIs(as("bob"));
      expect(host.querySelector(".side-chat")).toBeNull();
      await sendNow("/side");
      await until(() => host.querySelector(".side-chat textarea"), "a side chat is open");
      expect(host.querySelector<HTMLTextAreaElement>(".side-chat textarea")!.value).toBe("");
    });

    it("a side chat that is being kept when another account signs in is not sent", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      await act(async () => type(box, words));
      await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      await until(() => told().length === 1, "it is sent to the side chat");
      const turn = { id: "turn-1", items: [], status: "inProgress", error: null };
      await act(async () => say({ method: "turn/started", params: { threadId: "thread-1", turn } }));
      await act(async () => say({ method: "item/completed", params: { threadId: "thread-1", turnId: "turn-1", item: { type: "userMessage", id: "item-1", content: [{ type: "text", text: words, text_elements: [] }] } } }));
      const start = heldAnswer("thread/start");
      await click([...host.querySelectorAll(".side-chat button")].find((entry) => /keep/i.test(`${entry.textContent} ${entry.getAttribute("title")}`)), "Keep as a chat");
      await start.asked();
      await accountIs(as("bob"));
      await start.make();
      await settle();
      expect(told()).toHaveLength(1);
      await onlyOwn();
    });

    it("what was sent is recalled by its own account only", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await goesTo(words);
      await newChat();
      await recall();
      expect(composer().value).toBe(words);
      await act(async () => type(composer(), ""));
      await changes["signs in after Log out"]();
      await onlyOwn(["thread-0"]);
    });

    it("what is dictated while another account signs in is not that one's", async () => {
      vi.stubGlobal("isSecureContext", true);
      Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: { getUserMedia: async () => ({ getTracks: () => [] }) } });
      vi.stubGlobal("MediaRecorder", class {
        mimeType = "audio/webm";
        ondataavailable: ((event: { data: Blob }) => void) | null = null;
        onstop: (() => void) | null = null;
        start() {}
        stop() { this.ondataavailable?.({ data: new Blob(["x"]) }); this.onstop?.(); }
      });
      account(as("ann"));
      mainAnswers["voice/transcribe"] = () => ({ text: words });
      try {
        await open(4);
        await settle();
        await click(folderHeader());
        const heard = holdCreate("voice/transcribe");
        const dictate = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "V", ctrlKey: true, shiftKey: true, bubbles: true })); });
        await dictate();
        await settle();
        await dictate();
        await accountIs(as("bob"));
        await act(async () => heard.make());
        await settle();
        await onlyOwn();
      } finally {
        Reflect.deleteProperty(navigator, "mediaDevices");
      }
    });

    /** The account is read again by itself, with no word of a change, as every half a minute. */
    const readAgain = async (next: unknown) => {
      state = next;
      await act(async () => { window.dispatchEvent(new Event("storage")); });
      await settle();
    };
    /** What such a reading can be that does not tell who is signed in. */
    const unknown: Record<string, unknown> = {
      "fails": new Error("no answer"),
      "finds the node away": { ...signedOut, reachable: false, accounts: false, error: "no route to the node" },
    };
    /** Whether `entry` is in sight: in the page, and under nothing that is not displayed. */
    const inSight = (entry: Element | null) => {
      if (!entry?.isConnected) return false;
      for (let at: Element | null = entry; at; at = at.parentElement) if (getComputedStyle(at).display === "none") return false;
      return true;
    };
    const notKnown = "It is not known right now which account is signed in";
    const content = ["turn/start", "turn/steer", "thread/shellCommand", "thread/queue/add"];
    const carried = () => requests.filter((request) => content.includes(request.method)).length + sent.filter((message) => ["ask/upload", "work/attach", "cloud/create"].includes(String(message.type))).length;

    // This was "stays in sight" once: a reading that fails says nothing of who is there, so what is kept is not shown to whoever it is.
    it("a listed message is hidden while the account cannot be read, and nothing is sent", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await kept["listed as not sent"]();
      const before = requests.length;
      await readAgain(new Error("no answer"));
      empty("not known who is signed in");
      expect(button("Put back")).toBeFalsy();
      expect(host.textContent).toContain(notKnown);
      expect(host.textContent).not.toContain("were thrown away");
      expect(requests).toHaveLength(before);
      await readAgain(as("ann"));
      expect(host.textContent).not.toContain(notKnown);
      await click(button("Put back"));
      expect(composer().value).toBe(words);
      expect(attached()).toEqual([picture]);
    });

    describe.each(Object.keys(unknown))("while an ordinary reading of the account %s", (why) => {
      it.each(Object.keys(kept))("a message %s is hidden, not recalled and not sent, and then there again, whole", async (where) => {
        account(as("ann"));
        await open(4);
        await settle();
        const { found, foundAfterReading = found } = await kept[where]();
        const before = carried();
        await readAgain(unknown[why]);
        empty("not known who is signed in");
        expect(inSight(composer())).toBe(false);
        await recall();
        expect(composer().value).toBe("");
        // Whatever still reaches the composer sends nothing and loses nothing.
        await act(async () => type(composer(), "typed by whoever it is"));
        await send();
        await settle();
        expect(carried()).toBe(before);
        await readAgain(unknown[why]);
        empty("still not known");
        await readAgain(as("ann"));
        await foundAfterReading();
        expect(inSight(composer())).toBe(true);
        expect(composer().value).toBe(words);
        expect(attached()).toEqual([picture]);
        await send();
        await until(() => told().length === 1, "it is sent");
        expect(told()[0]).toMatchObject({ text: words });
        expect(told()[0].files).toHaveLength(1);
      });

      it.each(Object.keys(kept))("a message %s is thrown away when another account is found after it", async (where) => {
        account(as("ann"));
        await open(4);
        await settle();
        await kept[where]();
        await readAgain(unknown[why]);
        await readAgain(as("bob"));
        const said = host.textContent;
        await onlyOwn();
        expect(said).toContain("were thrown away");
      });
    });

    describe.each(Object.keys(onTheWay))("a message that waits for %s while the account cannot be read", (what) => {
      it.each(["fails", "is answered"] as const)("which %s, is not sent and is kept for its own account", async (how) => {
        const { ask, open: inOpen, hold } = onTheWay[what];
        account(as("ann"));
        if (ask && inOpen) await openQuestion(); else await open(4);
        await settle();
        if (ask && !inOpen) await newQuestion();
        if (!ask && inOpen) await openChatNamed("thread-0");
        if (!ask && !inOpen) await click(folderHeader());
        await write();
        const held = hold();
        await send();
        await held.asked();
        // What was asked for before is not counted: only what follows it.
        const asked = () => requests.filter((request) => content.includes(request.method)).length;
        const before = asked();
        await readAgain(new Error("no answer"));
        await (how === "fails" ? held.fail() : held.make());
        await settle();
        expect(asked()).toBe(before);
        empty("not known who is signed in");
        await readAgain(as("ann"));
        if (what.startsWith("the turn") && how === "is answered") return expect(composer().value).toBe("");
        const again = button("Put back");
        if (again) await click(again);
        else await openChatNamed(ask && inOpen ? "question-0" : inOpen ? "thread-0" : started[0].id);
        expect(composer().value).toBe(words);
        expect(attached()).toEqual([picture]);
        expect(asked()).toBe(before);
      });
    });

    it("a picture that is written for a chat while the account cannot be read is not sent, and is kept", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await write();
      window.electronBridge!.pathForFile = () => "";
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", { value: { files: [new File(["x"], "pasted.png", { type: "image/png" })], getData: () => "" } });
      await act(async () => { composer().dispatchEvent(event); });
      mainAnswers["work/attach"] = () => "/written/pasted.png";
      const written = holdCreate("work/attach");
      await send();
      await settle();
      await readAgain(new Error("no answer"));
      await act(async () => written.make());
      await settle();
      expect(told()).toEqual([]);
      empty("not known who is signed in");
      await readAgain(as("ann"));
      expect(composer().value).toBe(words);
      expect(attached()).toEqual([picture, "pasted.png"]);
    });

    it.each(Object.keys(otherSends))("%s that waits while the account cannot be read is not sent, and is kept", async (what) => {
      account(as("ann"));
      await open(4);
      await settle();
      const { go, waits, carries } = otherSends[what];
      const held = heldAnswer(waits);
      await go();
      await held.asked();
      await readAgain(new Error("no answer"));
      await held.make();
      await settle();
      expect(requests.filter((request) => request.method === carries)).toEqual([]);
      expect(composer().value).toBe("");
      expect(rows()).toEqual([]);
      await readAgain(as("ann"));
      const again = button("Put back");
      if (again) await click(again);
      else await openChatNamed(what === "an edit in a new chat" ? "fork-0" : started[0].id);
      expect(composer().value).toContain(words);
    });

    it("a cloud task that cannot be made while the account cannot be read is kept, and hidden", async () => {
      cloud = [{ id: "env-1", label: "Spark" }];
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await click(host.querySelector(".location-chip"));
      await click(await vi.waitFor(() => {
        const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
        expect(found).toBeDefined();
        return found!;
      }));
      const create = holdCreate("cloud/create");
      await sendNow(words);
      await settle();
      await readAgain(new Error("no answer"));
      await act(async () => create.fail("no room in the cloud"));
      await settle();
      empty("not known who is signed in");
      await readAgain(as("ann"));
      await click(button("Put back"));
      expect(composer().value).toBe(words);
    });

    it("the side chat is out of sight while the account cannot be read, with its words kept", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      await act(async () => type(box, words));
      await readAgain(new Error("no answer"));
      expect(inSight(box)).toBe(false);
      await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      await settle();
      expect(told()).toEqual([]);
      expect(requests.filter((request) => request.method === "thread/unsubscribe")).toEqual([]);
      await readAgain(as("ann"));
      expect(inSight(box)).toBe(true);
      expect(box.value).toBe(words);
      await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      await until(() => told().length === 1, "it is sent");
    });

    it("a side chat that is being kept while the account cannot be read is not sent, and stays", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await sendNow("/side");
      const box = await vi.waitFor(() => { const found = host.querySelector<HTMLTextAreaElement>(".side-chat textarea"); expect(found).not.toBeNull(); return found!; });
      await act(async () => type(box, words));
      await click(host.querySelector('button[aria-label="Send to the side chat"]'));
      await until(() => told().length === 1, "it is sent to the side chat");
      await act(async () => say({ method: "turn/started", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
      await act(async () => say({ method: "item/completed", params: { threadId: "thread-1", turnId: "turn-1", item: { type: "userMessage", id: "item-1", content: [{ type: "text", text: words, text_elements: [] }] } } }));
      const start = heldAnswer("thread/start");
      await click([...host.querySelectorAll(".side-chat button")].find((entry) => /keep/i.test(`${entry.textContent} ${entry.getAttribute("title")}`)), "Keep as a chat");
      await start.asked();
      await readAgain(new Error("no answer"));
      await start.make();
      await settle();
      expect(told()).toHaveLength(1);
      expect(inSight(host.querySelector(".side-chat"))).toBe(false);
      await readAgain(as("ann"));
      expect(inSight(host.querySelector(".side-chat"))).toBe(true);
      expect(host.querySelector(".side-chat")!.textContent).toContain(words);
    });

    it("what was sent is not recalled while the account cannot be read, and then is", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await goesTo(words);
      await newChat();
      await readAgain(new Error("no answer"));
      await recall();
      expect(composer().value).toBe("");
      await readAgain(as("ann"));
      await recall();
      expect(composer().value).toBe(words);
    });

    it("an open incognito question is out of sight while the account cannot be read, and is not deleted", async () => {
      await incognito(as("ann"));
      const { id } = told()[0];
      await act(async () => say({ method: "turn/started", params: { threadId: id, turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
      await act(async () => say({ method: "item/completed", params: { threadId: id, turnId: "turn-1", item: { type: "userMessage", id: "item-1", content: [{ type: "text", text: "between us", text_elements: [] }] } } }));
      await write();
      expect(host.textContent).toContain("between us");
      await readAgain(new Error("no answer"));
      empty("not known who is signed in");
      expect(host.textContent).not.toContain("between us");
      expect(sent.some((message) => message.type === "ask/forget")).toBe(false);
      await readAgain(as("ann"));
      expect(host.textContent).toContain("between us");
      expect(composer().value).toBe(words);
      expect(attached()).toEqual([picture]);
      expect(sent.some((message) => message.type === "ask/forget")).toBe(false);
    });

    it("who is typing when the account cannot be read for a moment goes on where they were", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await act(async () => { composer().focus(); type(composer(), words); });
      act(() => composer().setSelectionRange(3, 7));
      const box = composer();
      await readAgain(new Error("no answer"));
      // A browser takes the focus from what is not displayed; this page does not.
      act(() => box.blur());
      await readAgain(as("ann"));
      expect(composer()).toBe(box);
      expect(document.activeElement).toBe(box);
      expect([box.value, box.selectionStart, box.selectionEnd]).toEqual([words, 3, 7]);
    });

    it("a link followed while the account cannot be read is refused, and puts nothing in the place of the words that are kept", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await newChat();
      await act(async () => type(composer(), words));
      await readAgain(new Error("no answer"));
      await follow({ prompt: "from the link" });
      expect(composer().value).toBe("");
      await readAgain(as("ann"));
      expect([composer().value, ...rows().map((row) => row.textContent)]).toEqual([words]);
      expect(startedWith()).toEqual([]);
    });

    it("what was written while nobody is signed in is hidden too when that cannot be read any more", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await accountIs(signedOut);
      await act(async () => type(composer(), words));
      expect(composer().value).toBe(words);
      await readAgain(new Error("no answer"));
      empty("not known who is signed in");
      await readAgain(signedOut);
      expect(composer().value).toBe(words);
      await readAgain(as("ann"));
      await onlyOwn();
    });

    // This went on once: a window that never knew who is there does not know that nobody else is.
    it("a window that never knew an account keeps its words out of sight and sends nothing until one is confirmed", async () => {
      const first = firstReading(new Error("no answer"));
      await open(4);
      await click(folderHeader());
      await act(async () => type(composer(), words));
      await first.make();
      await settle();
      empty("not known who is signed in");
      expect(inSight(composer())).toBe(false);
      await readAgain(new Error("no answer"));
      empty("still not known who is signed in");
      await settle();
      expect(told()).toEqual([]);
      await readAgain(as("ann"));
      expect(inSight(composer())).toBe(true);
      expect(composer().value).toBe(words);
      expect(told()).toEqual([]);
      await send();
      await until(() => told().length === 1, "it is sent");
    });

    it("what was written before anybody was known goes to the first account that is", async () => {
      const first = firstReading(signedOut);
      await open(4);
      await act(async () => type(composer(), words));
      await first.make();
      await until(() => host.querySelector(".account-gate"), "the sign-in is shown");
      await signIn("ann");
      expect(composer().value).toBe(words);
      await logOut();
      await signIn("bob");
      await onlyOwn();
    });

    it("what was written while the account could not be read is nobody's after a change", async () => {
      const first = firstReading(new Error("no answer"));
      await open(4);
      await click(folderHeader());
      await write();
      await first.make();
      await settle();
      empty("not known who is signed in");
      await accountIs(as("bob"));
      await onlyOwn();
    });

    for (const publicPage of [false, true]) {
      it(`shows the signed-in ${publicPage ? "public" : "LAN"} browser profile and logout (bug #5921)`, async () => {
        inBrowser = true;
        const user = "test-account";
        if (publicPage) {
          document.documentElement.dataset.publicSession = "1";
          document.documentElement.dataset.publicAccount = user;
        } else {
          localStorage.setItem("ragon.account.token", "test-token");
          vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/users/me")
            ? new Response(JSON.stringify({ username: user, role: "user" })) : new Response("{}", { status: 404 })));
        }
        try {
          const navigate = vi.spyOn(window.location, "assign").mockImplementation(() => {});
          await open(4);
          await settle();
          await click(host.querySelector(".avatar-button"));
          expect(host.querySelector(".avatar-menu .account-name")?.textContent).toBe(user);
          expect(host.querySelector(".avatar-button .avatar")?.textContent).toBe("T");
          const logout = () => [...host.querySelectorAll(".avatar-menu button")].find((item) => item.textContent?.startsWith("Log out"));
          expect(logout()).toBeDefined();
          await click([...host.querySelectorAll(".avatar-menu button")].find((item) => item.textContent?.startsWith("Settings")));
          await click([...host.querySelectorAll(".settings-nav button")].find((item) => item.textContent === "Profile"));
          expect(host.querySelector(".profile-head h3")?.textContent).toBe(user);
          await click(host.querySelector(".settings-home"));
          await click(host.querySelector(".avatar-button"));
          await click(logout());
          expect(navigate).toHaveBeenCalledWith(publicPage ? "/auth/signout" : "/account#signout");
        } finally {
          delete document.documentElement.dataset.publicSession;
          delete document.documentElement.dataset.publicAccount;
        }
      });
    }

    it("keeps browser Workspace preferences with the confirmed account (bug #5922)", async () => {
      inBrowser = true;
      let user = "first-account";
      vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/users/me")
        ? new Response(JSON.stringify({ username: user, role: "user" })) : new Response("{}", { status: 404 })));
      const switchTo = async (account: string) => {
        user = account;
        localStorage.setItem("ragon.account.token", `token-for-${account}`);
        await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "ragon.account.token" })); });
        await settle();
      };
      await switchTo(user);
      await open(4);
      await settle();
      await click(host.querySelector(".avatar-button"));
      await click([...host.querySelectorAll(".avatar-menu button")].find((item) => item.textContent?.startsWith("Settings")));
      const followUp = () => host.querySelector<HTMLSelectElement>('select[aria-label="Follow-up behaviour"]')!;
      expect(followUp().value).toBe("steer");
      await act(async () => {
        followUp().value = "queue";
        followUp().dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(followUp().value).toBe("queue");
      await switchTo("second-account");
      const second = followUp().value;
      await switchTo("first-account");
      expect([second, followUp().value]).toEqual(["steer", "queue"]);
    });

    async function followUpSetting() {
      await open(4);
      await settle();
      await click(host.querySelector(".avatar-button"));
      await click([...host.querySelectorAll(".avatar-menu button")].find((item) => item.textContent?.startsWith("Settings")));
      return () => host.querySelector<HTMLSelectElement>('select[aria-label="Follow-up behaviour"]')!;
    }
    const chooseFollowUp = (select: HTMLSelectElement, value: string) => act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });

    it.each([
      ["signed in with an API key", "sk-ragon-own", {}],
      ["on a node without accounts, reached over the network", null, { accounts: false, local: false }],
    ])("keeps browser Workspace preferences of a browser %s (bug #5922)", async (_name, token, setup) => {
      inBrowser = true;
      vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/setup")
        ? new Response(JSON.stringify(setup)) : new Response("{}", { status: 404 })));
      if (token) localStorage.setItem("ragon.account.token", token);
      localStorage.setItem("ragon.prefs", JSON.stringify({ followUp: "queue" }));
      const followUp = await followUpSetting();
      expect(followUp().value).toBe("queue");
      await chooseFollowUp(followUp(), "steer");
      expect(JSON.parse(localStorage.getItem("ragon.prefs.browser")!).followUp).toBe("steer");
    });

    it.each([
      ["account-free", "throws", false],
      ["account-free", "returns 503", false],
      ["signed-in", "throws", true],
      ["signed-in", "returns 503", true],
    ] as const)("keeps %s browser Workspace preferences when refresh %s (bug #5922)", async (_name, failure, signedIn) => {
      inBrowser = true;
      let unavailable = false;
      vi.stubGlobal("fetch", async (url: unknown) => {
        if (unavailable) {
          if (failure === "throws") throw new Error("offline");
          return new Response("{}", { status: 503 });
        }
        if (String(url).endsWith("/users/me")) {
          return new Response(JSON.stringify({ username: "test-account", role: "user" }));
        }
        if (String(url).endsWith("/setup")) {
          return new Response(JSON.stringify({ accounts: false, local: false }));
        }
        return new Response("{}", { status: 404 });
      });
      if (signedIn) localStorage.setItem("ragon.account.token", "test-token");
      const key = signedIn ? "ragon.prefs.account.test-account" : "ragon.prefs.browser";
      localStorage.setItem(key, JSON.stringify({ followUp: "queue" }));
      const followUp = await followUpSetting();
      expect(followUp().value).toBe("queue");

      unavailable = true;
      await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "unrelated-setting" })); });
      await settle();
      expect(followUp().value).toBe("queue");
      await chooseFollowUp(followUp(), "steer");
      expect(JSON.parse(localStorage.getItem(key)!).followUp).toBe("steer");
    });

    it("drops browser Workspace preferences when a refresh with another credential fails (bug #5922)", async () => {
      inBrowser = true;
      let unavailable = false;
      vi.stubGlobal("fetch", async (url: unknown) => {
        if (unavailable) return new Response("{}", { status: 503 });
        if (String(url).endsWith("/users/me")) {
          return new Response(JSON.stringify({ username: "test-account", role: "user" }));
        }
        return new Response("{}", { status: 404 });
      });
      localStorage.setItem("ragon.account.token", "test-token");
      localStorage.setItem("ragon.prefs.account.test-account", JSON.stringify({ followUp: "queue" }));
      const followUp = await followUpSetting();
      expect(followUp().value).toBe("queue");

      unavailable = true;
      // Changed without a storage event, as a write by this tab is.
      localStorage.setItem("ragon.account.token", "other-token");
      await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "unrelated-setting" })); });
      await settle();
      expect(followUp().value).toBe("steer");
    });

    it.each(["loads the migration", "keeps a local edit", "keeps a later account"])(
      "%s when browser Workspace preferences migrate during an ordinary account refresh (bug #5922)",
      async (outcome) => {
        inBrowser = true;
        let user = "first-account";
        vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/users/me")
          ? new Response(JSON.stringify({ username: user, role: "user" })) : new Response("{}", { status: 404 })));
        localStorage.setItem("ragon.account.token", "test-token");
        const firstKey = "ragon.prefs.account.first-account";
        const original = JSON.stringify({ followUp: "queue" });
        localStorage.setItem(firstKey, original);
        localStorage.setItem("ragon.prefs", original);
        const followUp = await followUpSetting();
        expect(followUp().value).toBe("queue");

        const opens: (() => void)[] = [];
        vi.stubGlobal("indexedDB", fakeIndexedDb((open) => { opens.push(open); }));
        const refreshAs = async (account: string) => {
          user = account;
          await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "unrelated-setting" })); });
        };
        await refreshAs("second-account");
        expect(opens).toHaveLength(1);
        expect(followUp().value).toBe("steer");
        if (outcome === "keeps a local edit") {
          await chooseFollowUp(followUp(), "queue");
          await chooseFollowUp(followUp(), "steer");
          const secondKey = "ragon.prefs.account.second-account";
          expect(JSON.parse(localStorage.getItem(secondKey)!).followUp).toBe("steer");
          expect(localStorage.getItem(firstKey)).toBe(original);
          // A later save in another tab must not make this migration replace the page's edit.
          localStorage.setItem(secondKey, original);
        } else if (outcome === "keeps a later account") {
          await refreshAs("third-account");
          expect(opens).toHaveLength(2);
        }

        await act(async () => { opens.shift()!(); });
        if (outcome !== "keeps a later account") {
          await until(() => localStorage.getItem("ragon.prefs.handed-over") === "second-account", "migration committed");
        }
        await settle();
        expect(followUp().value).toBe(outcome === "loads the migration" ? "queue" : "steer");
        if (outcome === "keeps a later account") {
          await act(async () => { opens.shift()!(); });
          await settle();
          expect(followUp().value).toBe("queue");
          expect(localStorage.getItem("ragon.prefs.handed-over")).toBe("third-account");
        }
      },
    );

    it("hands browser Workspace preferences from before accounts to the first account only (bug #5922)", async () => {
      inBrowser = true;
      vi.stubGlobal("indexedDB", fakeIndexedDb());
      let user = "first-account";
      vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/users/me")
        ? new Response(JSON.stringify({ username: user, role: "user" })) : new Response("{}", { status: 404 })));
      const switchTo = async (account: string, token = `token-for-${account}`) => {
        user = account;
        localStorage.setItem("ragon.account.token", token);
        await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "ragon.account.token" })); });
        await settle();
      };
      localStorage.setItem("ragon.prefs", JSON.stringify({ followUp: "queue" }));
      await switchTo(user);
      const followUp = await followUpSetting();
      const first = followUp().value;
      await switchTo("second-account");
      const second = followUp().value;
      await switchTo("first-account");
      await chooseFollowUp(followUp(), "steer");
      await switchTo("", "sk-ragon-own");
      expect([first, second, followUp().value]).toEqual(["queue", "steer", "queue"]);
    });

    it("in the browser a message is not another account's either", async () => {
      inBrowser = true;
      let user = "ann";
      await (async () => {
        localStorage.setItem("ragon.account.token", "token-1");
        vi.stubGlobal("fetch", async (url: unknown) => (String(url).includes("/users/me") ? new Response(JSON.stringify({ username: user, role: "user" })) : new Response("{}", { status: 404 })));
        await open(4);
      })();
      await settle();
      await click(folderHeader());
      await act(async () => type(composer(), words));
      user = "bob";
      localStorage.setItem("ragon.account.token", "token-2");
      await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "ragon.account.token" })); });
      await settle();
      empty("the other account's new chat");
    });

    it("in the browser a message is hidden while the account cannot be read, and then there again", async () => {
      inBrowser = true;
      let answers = true;
      localStorage.setItem("ragon.account.token", "token-1");
      vi.stubGlobal("fetch", async (url: unknown) => (!String(url).includes("/users/me") ? new Response("{}", { status: 404 })
        : answers ? new Response(JSON.stringify({ username: "ann", role: "user" })) : new Response(JSON.stringify({ error: { code: "accounts_unavailable" } }), { status: 403 })));
      await open(4);
      await settle();
      await click(folderHeader());
      await act(async () => type(composer(), words));
      const again = async () => { await act(async () => { window.dispatchEvent(new Event("storage")); }); await settle(); };
      answers = false;
      await again();
      empty("not known who is signed in");
      expect(inSight(composer())).toBe(false);
      answers = true;
      await again();
      expect(composer().value).toBe(words);
    });

    // An incognito question that is open, and left.
    const incognito = async (first: unknown = ACCOUNT_FREE_NODE) => {
      account(first);
      mainAnswers["ask/forget"] = () => true;
      await open(4);
      await follow({ page: "ask" });
      await click(host.querySelector('.composer button[aria-haspopup="menu"]'), "the add menu");
      await click([...host.querySelectorAll('[role="menuitemcheckbox"]')].find((entry) => /temporary|incognito/i.test(entry.textContent ?? "")), "the incognito switch");
      await goesTo("between us");
      expect(host.querySelector(".incognito-banner")).not.toBeNull();
      await settle();
    };
    const leaves: Record<string, () => Promise<void>> = {
      "a new question": () => press("n"),
      "a saved chat": () => openChatNamed("thread-0"),
      "Work": async () => {
        await click(host.querySelector(".mode-button"), "the switch between Ask and Work");
        await click(host.querySelectorAll('.mode-switch [role="menuitemradio"]')[1], "Work");
      },
    };
    const forgotten = () => until(() => sent.some((message) => message.type === "ask/forget"), "the question is deleted");

    describe.each(Object.keys(leaves))("an incognito question that is left for %s", (way) => {
      it.each([["ask/upload", "fails"], ["ask/upload", "is answered"], ["turn/start", "fails"], ["turn/start", "is answered"]] as const)("takes along the message whose %s %s after that", async (type, how) => {
        await incognito();
        await write();
        const held = type === "ask/upload" ? holdCreate(type) : null;
        const turn = type === "turn/start" ? heldAnswer(type) : null;
        await send();
        await (turn ? turn.asked() : settle());
        const before = told().length;
        await leaves[way]();
        await forgotten();
        if (turn) await (how === "fails" ? turn.fail("not today") : turn.make());
        else await act(async () => (how === "fails" ? held!.fail("not today") : held!.make()));
        await settle();
        expect(told()).toHaveLength(before);
        const said = host.textContent;
        await onlyOwn();
        if (!(turn && how === "is answered")) expect(said).toContain("was thrown away with it");
      });

      it("takes along what was written in it", async () => {
        await incognito();
        await write();
        await leaves[way]();
        await forgotten();
        await act(async () => { window.dispatchEvent(new MouseEvent("mouseup", { button: 3 })); });
        await settle();
        expect(host.querySelector(".incognito-banner")).toBeNull();
        expect(host.textContent).not.toContain(words);
        expect(composer().value).toBe("");
        await onlyOwn();
      });

      it("leaves nothing for recall, while ordinary messages are recalled", async () => {
        await incognito();
        await goesTo(words);
        await leaves[way]();
        await forgotten();
        await onlyOwn();
        await newChat();
        await recall();
        expect(composer().value).toBe("my own");
        await recall();
        expect(composer().value).toBe("my own");
        await act(async () => type(composer(), ""));
        await newQuestion();
        await goesTo("an ordinary question");
        await newQuestion();
        await recall();
        expect(composer().value).toBe("an ordinary question");
      });
    });

    it("an incognito question that was sent again from the list is not recalled", async () => {
      account(ACCOUNT_FREE_NODE);
      await open(4);
      await follow({ page: "ask" });
      await click(host.querySelector('.composer button[aria-haspopup="menu"]'), "the add menu");
      await click([...host.querySelectorAll('[role="menuitemcheckbox"]')].find((entry) => /temporary|incognito/i.test(entry.textContent ?? "")), "the incognito switch");
      const start = heldAnswer("thread/start");
      await sendNow(words);
      await start.asked();
      await press("n");
      await failed(start);
      await click(button("Put back"));
      await send();
      await until(() => told().length === 1, "it is sent");
      await press("n");
      await onlyOwn();
    });

    it("an incognito question that is still open has its message back when it is not sent", async () => {
      await incognito();
      await write();
      const turn = heldAnswer("turn/start");
      await send();
      await turn.asked();
      // A newer choice that leaves the question open.
      await follow({ page: "night", automationRun: "run-1" });
      await failed(turn);
      expect(composer().value).toBe(words);
      expect(attached()).toEqual([picture]);
      expect(rows()).toEqual([]);
    });

    /** Words for the agent that are typed outside the composer: how their field is opened, and the field. */
    const fields: Record<string, { show: () => Promise<void>; field: string }> = {
      "a goal": { show: async () => { await openChatNamed("thread-0"); await sendNow("/goal"); }, field: 'input[aria-label="Goal objective"]' },
      "an answer to a question": {
        show: async () => {
          await openChatNamed("thread-0");
          await act(async () => say({ id: 77, method: "item/tool/requestUserInput", params: { threadId: "thread-0", turnId: "turn-1", itemId: "item-1", questions: [{ id: "q1", header: "Which one", question: "Which one?", isOther: false, isSecret: false, options: null }] } }));
        },
        field: ".approval.questions input",
      },
      "a scheduled task": {
        show: async () => {
          await follow({ page: "night" });
          await until(() => host.querySelector(".template-card"), "the scheduled tasks are shown");
          await click([...host.querySelectorAll("button")].find((entry) => entry.textContent?.trim() === "New task"), "New task");
        },
        field: ".schedule-instructions",
      },
      "a project's instructions": { show: () => click(button("Add new project"), "Add new project"), field: ".project-instructions" },
    };
    it.each(Object.keys(fields))("%s that is being written is not another account's", async (what) => {
      const { show, field } = fields[what];
      account(as("ann"));
      await open(4);
      await settle();
      await show();
      await until(() => host.querySelector(field), "the field is shown");
      const box = host.querySelector<HTMLInputElement | HTMLTextAreaElement>(field)!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), "value")!.set!.call(box, words);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
      const written = () => [...host.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")].filter((entry) => entry.value.includes(words));
      expect(written()).toHaveLength(1);
      // The same account, read again, goes on writing.
      await accountIs(as("ann"));
      expect(written()).toHaveLength(1);
      await accountIs(as("bob"));
      expect(written()).toEqual([]);
      expect(host.textContent).not.toContain(words);
    });

    it.each(Object.keys(fields))("%s that is being written is out of sight while the account cannot be read, and then goes on", async (what) => {
      const { show, field } = fields[what];
      account(as("ann"));
      await open(4);
      await settle();
      await show();
      await until(() => host.querySelector(field), "the field is shown");
      const box = host.querySelector<HTMLInputElement | HTMLTextAreaElement>(field)!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), "value")!.set!.call(box, words);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(inSight(box)).toBe(true);
      await readAgain(new Error("no answer"));
      expect(inSight(box)).toBe(false);
      await readAgain(as("ann"));
      expect(inSight(box)).toBe(true);
      expect(box.value).toBe(words);
      await readAgain(new Error("no answer"));
      await readAgain(as("bob"));
      expect(box.isConnected).toBe(false);
      expect(host.textContent).not.toContain(words);
    });

    it("a queued message that is being edited goes on after the account could not be read", async () => {
      account(as("ann"));
      appServer["thread/queue/list"] = () => ({ data: [{ id: "queued-1", input: [{ type: "text", text: "as it was", text_elements: [] }] }] });
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await until(() => host.querySelector('button[aria-label^="Edit"].icon, .queued button.icon'), "the queued message is shown");
      await click(host.querySelector(".queued button.icon"), "Edit");
      const box = host.querySelector<HTMLTextAreaElement>(".queued-edit")!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, words);
        box.dispatchEvent(new Event("input", { bubbles: true }));
        box.focus();
      });
      await readAgain(new Error("no answer"));
      expect(inSight(box)).toBe(false);
      act(() => box.blur());
      await readAgain(as("ann"));
      expect(host.querySelector<HTMLTextAreaElement>(".queued-edit")?.value).toBe(words);
      expect(inSight(box)).toBe(true);
      expect(document.activeElement).toBe(box);
    });

    it("a request that is out of sight while the account cannot be read is not answered by a key", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await openChatNamed("thread-0");
      await act(async () => say({ id: 78, method: "item/commandExecution/requestApproval", params: { threadId: "thread-0", turnId: "turn-1", itemId: "item-1", command: "make", cwd: repo } }));
      const card = await vi.waitFor(() => { const found = host.querySelector(".approval-host"); expect(found).not.toBeNull(); return found!; });
      const press = async () => {
        act(() => (document.activeElement as HTMLElement | null)?.blur());
        for (const key of ["y", "a", "Enter", "n", "d"]) await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
        await settle();
      };
      await readAgain(new Error("no answer"));
      expect(inSight(card)).toBe(false);
      await press();
      await readAgain(as("ann"));
      expect(card.isConnected).toBe(true);
      expect(inSight(card)).toBe(true);
      // The keys that answer it are among them.
      await press();
      expect(host.querySelector(".approval-host")).toBeNull();
    });

    it("a text of the settings that is being written goes on after the account could not be read", async () => {
      account(as("ann"));
      mainAnswers["personal/read"] = () => ({ text: "", path: "/written/AGENTS.md" });
      const { showModal, close } = HTMLDialogElement.prototype;
      // This page has no modal dialogs of its own.
      HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
      HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); this.dispatchEvent(new Event("close")); };
      try {
        await open(4);
        await settle();
        await follow({ page: "settings", settingsPage: "personalization" } as Parameters<typeof follow>[0]);
        const edit = await vi.waitFor(() => { const found = host.querySelector<HTMLButtonElement>('button[aria-label="Edit the personal instructions"]:not(:disabled)'); expect(found).not.toBeNull(); return found!; });
        await click(edit);
        const box = host.querySelector<HTMLTextAreaElement>("dialog.text-dialog textarea")!;
        await act(async () => type(box, words));
        await readAgain(new Error("no answer"));
        expect(inSight(box)).toBe(false);
        // Nothing modal is left over the rest of the window, and Escape does not close what is out of sight.
        expect(host.querySelector("dialog[open]")).toBeNull();
        await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
        await readAgain(as("ann"));
        expect(host.querySelector("dialog[open]")).not.toBeNull();
        expect(inSight(box)).toBe(true);
        expect(box.value).toBe(words);
      } finally {
        Object.assign(HTMLDialogElement.prototype, { showModal, close });
      }
    });

    // A window that is loaded again, or started again: what it kept was only its own memory.
    const loadedAgain = async () => {
      expect(JSON.stringify({ ...localStorage })).not.toContain(words);
      expect(JSON.stringify(sent.filter((message) => String(message.type).startsWith("prefs")))).not.toContain(words);
      act(() => root.unmount());
      root = createRoot(host);
      await open(4);
      await settle();
    };
    it.each(Object.keys(kept))("a message %s is nowhere after the window is loaded again", async (where) => {
      account(as("ann"));
      await open(4);
      await settle();
      await kept[where]();
      await loadedAgain();
      await onlyOwn();
    });

    it.each(Object.keys(onTheWay))("a message that waits for %s is not sent by the window that is loaded again", async (what) => {
      const { ask, open: inOpen, hold } = onTheWay[what];
      account(as("ann"));
      if (ask && inOpen) await openQuestion(); else await open(4);
      await settle();
      if (ask && !inOpen) await newQuestion();
      if (!ask && inOpen) await openChatNamed("thread-0");
      if (!ask && !inOpen) await click(folderHeader());
      await write();
      const held = hold();
      await send();
      await held.asked();
      const before = told().length;
      await loadedAgain();
      await held.fail();
      await settle();
      expect(told()).toHaveLength(before);
      await onlyOwn();
    });

    it("what was sent is not recalled after the window is loaded again", async () => {
      account(as("ann"));
      await open(4);
      await settle();
      await click(folderHeader());
      await goesTo(words);
      await loadedAgain();
      await onlyOwn();
    });

    it("what is kept for an incognito question is nowhere after the window is loaded again", async () => {
      await incognito();
      await write();
      await loadedAgain();
      expect(host.querySelector(".incognito-banner")).toBeNull();
      await onlyOwn();
    });

    it("an incognito question that is open when the account signs out is deleted", async () => {
      await incognito(as("ann"));
      await write();
      await logOut();
      await forgotten();
      expect(host.querySelector(".incognito-banner")).toBeNull();
      await signIn("bob");
      await onlyOwn();
    });
  });

  it("a side chat that opens late is not shown beside a folder chosen meanwhile, and is let go (#3874)", async () => {
    await open(4);
    await openChat();
    const start = heldAnswer("thread/start");
    await sendNow("/side");
    await start.asked();
    picked = folderNamed("chosen");
    await press("o");
    await start.make();
    await until(() => started.length === 1, "the side chat is started");
    await settle();
    expect(host.querySelector(".side-chat")).toBeNull();
    expect(requests.filter((request) => request.method === "thread/unsubscribe").map((request) => request.params.threadId)).toEqual([started[0].id]);
    expect((await goesTo("for the folder")).cwd).toBe(picked);
  });

  it("a side chat that opens late is not shown beside another chat opened meanwhile, and is let go (#4036)", async () => {
    appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), thread("other-1", repo)], nextCursor: null });
    await open(4);
    await openChat();
    const start = heldAnswer("thread/start");
    await sendNow("/side");
    await start.asked();
    await follow({ thread: "other-1" });
    await until(() => requests.some((request) => /^thread\/(resume|read)$/.test(request.method) && request.params.threadId === "other-1"), "the other chat is opened");
    await start.make();
    await until(() => started.length === 1, "the side chat is started");
    await settle();
    expect(host.querySelector(".side-chat")).toBeNull();
    expect(requests.filter((request) => request.method === "thread/unsubscribe").map((request) => request.params.threadId)).toEqual([started[0].id]);
    expect((await goesTo("for the other chat")).id).toBe("other-1");
  });

  it("New chat in this project, then Open folder: the message goes to the folder on screen, not to the project (#3949)", async () => {
    const chosen = folderNamed("chosen");
    projects = [{ id: "p1", name: "Named", roots: [{ path: folderNamed("third") }], metadata: {}, position: 0 }];
    await open(4);
    await until(() => host.querySelector('button[aria-label="Project Named"]'), "the project is listed");
    await click(host.querySelector('button[aria-label="Project Named"]'));
    await click(button("New chat in this project"));
    picked = chosen;
    await press("o");
    await settle();
    expect((await goesTo("for the folder")).cwd).toBe(chosen);
    const start = requests.find((request) => request.method === "thread/start")!;
    expect(start.params.cwd).toBe(chosen);
    expect(start.params.projectId).toBeUndefined();
  });

  describe("a folder chosen a moment ago whose branches are read slowly (#4122)", () => {
    const words = "from this folder's branch";
    /** A second repository, on a branch of another name. */
    function secondRepo(): string {
      const second = folderNamed("second-repo");
      run(second, "init", "-q");
      fs.writeFileSync(path.join(second, "a.txt"), "beta\n");
      run(second, "add", ".");
      run(second, "commit", "-q", "-m", "first");
      run(second, "branch", "-M", "trunk");
      return second;
    }
    async function heldFor(what: string): Promise<void> {
      await act(async () => type(composer(), words));
      await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
      await settle();
      expect(sent.filter((message) => message.type === "cloud/create" || message.type === "worktree/create"), what).toEqual([]);
      expect(started, what).toEqual([]);
      expect(composer().value, what).toBe(words);
      expect(host.textContent, what).toContain("are still being read. Your message is kept");
    }

    it("a cloud task waits for them with its words kept, and then starts from this folder's branch", async () => {
      cloud = [{ id: "env-1", label: "Spark" }];
      picked = secondRepo();
      await open(4);
      await click(folderHeader());
      await press("o");
      const reading = holdCreate("git/branches");
      await click(host.querySelector(".location-chip"));
      await click(await vi.waitFor(() => {
        const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
        expect(found).toBeDefined();
        return found!;
      }));
      await heldFor("the branches are not read yet");
      await new Promise((resolve) => setTimeout(resolve, 400));
      await heldFor("the branches are asked for, not answered");
      await act(async () => reading.make());
      await settle();
      await pressSend();
      await until(() => sent.some((message) => message.type === "cloud/create"), "the task is asked for");
      expect(sent.filter((message) => message.type === "cloud/create").map((message) => [message.branch, message.prompt])).toEqual([["trunk", words]]);
    });

    it("a worktree waits for the folder's environments with its words kept, and then is made there", async () => {
      picked = secondRepo();
      defaultMode = "worktree";
      const reading = later();
      await open(4);
      await click(folderHeader());
      await new Promise((resolve) => setTimeout(resolve, 400));
      mainAnswers["env/list"] = async () => { await reading.promise; return { found: [], problems: [] }; };
      await press("o");
      await new Promise((resolve) => setTimeout(resolve, 600));
      await placeIs("Worktree");
      await heldFor("the environments are not read yet");
      await reading.make();
      await settle();
      await pressSend();
      await until(() => started.length === 1, "the chat is started");
      expect(sent.filter((message) => message.type === "worktree/create").map((message) => message.sourceCwd)).toEqual([picked]);
    });
  });

  it.each(["/advisor is this safe?", "/goal ship the release"])("the words of %s that is refused late are back in the chat they were for, not in the new one on screen (#3795)", async (command) => {
    await open(4);
    await openChat();
    const refusal = later();
    slow["thread/goal/set"] = refusal.promise;
    mainAnswers["work/advise"] = () => refusal.promise;
    await sendNow(command);
    await settle();
    expect(composer().value).toBe("");
    await click(host.querySelector(".new-thread-button"));
    await refusal.fail("not today");
    await settle();
    expect(composer().value).toBe("");
    await openChat();
    expect(composer().value).toBe(command);
  });

  it("words dictated for one chat are not put into the message of the chat opened meanwhile (#3874)", async () => {
    vi.stubGlobal("isSecureContext", true);
    Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: { getUserMedia: async () => ({ getTracks: () => [] }) } });
    vi.stubGlobal("MediaRecorder", class {
      mimeType = "audio/webm";
      ondataavailable: ((event: { data: Blob }) => void) | null = null;
      onstop: (() => void) | null = null;
      start() {}
      stop() { this.ondataavailable?.({ data: new Blob(["x"]) }); this.onstop?.(); }
    });
    mainAnswers["voice/transcribe"] = () => ({ text: "spoken for the first" });
    try {
      await open(4);
      await click(folderHeader());
      const heard = holdCreate("voice/transcribe");
      const dictate = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "V", ctrlKey: true, shiftKey: true, bubbles: true })); });
      await dictate();
      await settle();
      await dictate();
      await openChat();
      await act(async () => heard.make());
      await settle();
      expect(composer().value).toBe("");
      await click(host.querySelector(".new-thread-button"));
      expect(composer().value).toBe("spoken for the first");
    } finally {
      Reflect.deleteProperty(navigator, "mediaDevices");
    }
  });

  it("a worktree brought back late leaves the note of the chat opened meanwhile (#3874)", async () => {
    const link = (name: string) => ({ checkout: path.join(checkouts, name), cwd: path.join(checkouts, name), source: repo, sourceCwd: repo, location: "worktree", snapshot: null });
    storedPrefs = { welcomed: true, worktreeThreads: { "thread-0": link("gone-0"), "thread-9": link("gone-9") } };
    appServer["thread/list"] = () => ({ data: [thread("thread-0", repo), thread("thread-9", repo)], nextCursor: null });
    await open(4);
    await openChat();
    await until(() => button("Restore"), "Restore is offered");
    const creation = holdCreate();
    await click(button("Restore"));
    await follow({ thread: "thread-9" });
    await until(() => button("Restore"), "Restore is offered for the other chat");
    await act(async () => creation.make());
    await until(() => grown().length === 1, "the worktree is there again");
    // On disk first, then the first chat's: its note goes only after that.
    await until(() => sent.some((message) => JSON.stringify(message).includes(JSON.stringify(grown()[0])) && JSON.stringify(message).includes('"worktreeThreads"')), "it is the first chat's again");
    await settle();
    expect(button("Restore")).toBeTruthy();
    expect(host.textContent).toContain("The original worktree revision is unavailable.");
    expect((await goesTo("in the other chat")).id).toBe("thread-9");
  });

  it.each(["direct", "linked"])("keeps a terminal worktree and its ignored files during automatic cleanup under a %s root (#4774)", async (kind) => {
    if (kind === "linked") {
      const alias = path.join(dir, "linked-checkouts");
      fs.symlinkSync(checkouts, alias, "junction");
      checkouts = alias;
    }
    const terminal = await create({ sourceCwd: repo, worktreeRoot: checkouts, base: null, withChanges: false });
    await bindThread(terminal.root, "terminal-thread");
    fs.appendFileSync(path.join(repo, ".git", "info", "exclude"), "\n.env\n");
    const ignored = path.join(terminal.root, ".env");
    fs.writeFileSync(ignored, "terminal fixture");
    longAgo(terminal.root, 2019);

    await open(1);
    const first = await chat("Worktree", "first managed", repo);
    await chat("Worktree", "second managed", repo);
    await until(() => !fs.existsSync(first), "cleanup removed the older desktop checkout");
    expect(checkedOut()).toContain(fs.realpathSync.native(terminal.root));
    expect(fs.readFileSync(ignored, "utf8")).toBe("terminal fixture");
  });

  it("does not offer Restore when reopening a worktree under a linked folder (bug #5005)", async () => {
    const linkedRoot = path.join(dir, "linked-checkouts");
    fs.symlinkSync(checkouts, linkedRoot, "junction");
    await open(3, undefined, false, linkedRoot);

    const checkout = await chat("Worktree", "worktree through a linked folder", repo);
    const id = started[0].id;
    const realCheckout = fs.realpathSync.native(checkout);
    expect(checkout).not.toBe(realCheckout);
    expect(checkedOut()).toContain(realCheckout);

    const row = (threadId: string) => host.querySelector(`.thread-row[data-thread-id="${threadId}"]`);
    await click(row("thread-0")?.querySelector("button.thread"), "the original chat");
    await until(() => row("thread-0")?.classList.contains("selected"), "the original chat is selected");
    const listCalls = sent.filter((message) => message.type === "worktree/list").length;
    await click(row(id)?.querySelector("button.thread"), "the worktree chat");
    await until(() => row(id)?.classList.contains("selected"), "the worktree chat is selected again");
    await until(() => sent.filter((message) => message.type === "worktree/list").length > listCalls, "the reopened chat checks its checkout");
    await act(async () => { await settled(); });

    expect(host.textContent).not.toContain("This thread's worktree was removed");
  });

  const keepActiveCheckout = async (method: "thread/list" | "thread/read") => {
    const make = async (id: string, year: number) => {
      const checkout = await create({ sourceCwd: repo, worktreeRoot: checkouts, base: null, withChanges: false });
      await bindThread(checkout.root, id);
      longAgo(checkout.root, year);
      return checkout;
    };
    const active = await make("other-window", 2019);
    const idle = await make("idle-chat", 2020);
    const link = (entry: typeof active) => ({
      checkout: entry.root, cwd: entry.cwd, source: repo, sourceCwd: repo, location: "worktree", snapshot: null,
    });
    storedPrefs = { welcomed: true, worktreeThreads: { "other-window": link(active), "idle-chat": link(idle) } };
    const other = thread("other-window", active.cwd);
    const working = { ...other, status: { type: "active", activeFlags: [] } };
    appServer["thread/read"] = ({ threadId }) => ({
      // Where the list is what protects the chat, a read would call it idle.
      thread: threadId === other.id && method === "thread/read" ? working : thread(String(threadId), repo),
    });
    appServer["thread/list"] = () => ({
      data: [
        thread("thread-0", repo),
        method === "thread/list" ? working : other,
        thread("idle-chat", idle.cwd),
      ],
      nextCursor: null,
    });

    await open(2);
    await until(() => host.querySelector('[data-thread-id="other-window"]'), "the other window's chat was listed");
    await chat("Worktree", "new work", repo);
    await until(() => [active.root, idle.root].some((checkout) => !fs.existsSync(checkout)), "cleanup removed an old checkout");
    expect(fs.existsSync(active.root)).toBe(true);
    expect(fs.existsSync(idle.root)).toBe(false);
    const read = requests.filter((request) => request.method === "thread/read" && request.params.includeTurns === false).map((request) => request.params.threadId);
    expect(read.includes(other.id)).toBe(method === "thread/read");
  };

  it("keeps a checkout active in another window according to thread/list (bug #6189)", () => keepActiveCheckout("thread/list"));
  it("keeps a checkout active in another window according to thread/read (bug #6189)", () => keepActiveCheckout("thread/read"));

  it.each([
    ["its turn starts", { method: "turn/started", params: { threadId: "oldest", turn: { id: "turn-9", items: [], status: "inProgress", error: null } } }],
    ["the server calls it active", { method: "thread/status/changed", params: { threadId: "oldest", status: { type: "active", activeFlags: [] } } }],
  ])("keeps a checkout when %s while the clean-up waits for its idle answer (#6189)", async (_what, news) => {
    const make = async (id: string, year: number) => {
      const checkout = await create({ sourceCwd: repo, worktreeRoot: checkouts, base: null, withChanges: false });
      await bindThread(checkout.root, id);
      longAgo(checkout.root, year);
      return checkout;
    };
    const oldest = await make("oldest", 2019);
    const newer = await make("newer", 2020);
    const link = (entry: typeof oldest) => ({
      checkout: entry.root, cwd: entry.cwd, source: repo, sourceCwd: repo, location: "worktree", snapshot: null,
    });
    storedPrefs = { welcomed: true, worktreeThreads: { oldest: link(oldest), newer: link(newer) } };
    let answer = () => {};
    const held = new Promise<void>((resolve) => { answer = resolve; });
    let asked = false;
    appServer["thread/read"] = ({ threadId, includeTurns }) => {
      const idle = { thread: thread(String(threadId), repo) };
      if (threadId !== "oldest" || includeTurns !== false) return idle;
      asked = true;
      return held.then(() => idle);
    };

    await open(2);
    const newest = await chat("Worktree", "new work", repo);
    await until(() => asked, "the clean-up asks for the oldest chat");
    await act(async () => { say(news); });
    await act(async () => answer());
    await until(() => [oldest.root, newer.root].some((checkout) => !fs.existsSync(checkout)), "cleanup removed an old checkout");
    await act(async () => { await settled(); });
    expect(checkedOut()).toContain(newest);
    expect(checkedOut()).toContain(oldest.root);
    expect(checkedOut()).not.toContain(newer.root);
  });

  it.each(["missing", "unavailable"])("keeps the newest checkouts when an old thread is %s (#6189)", async (status) => {
    const make = async (id: string, year: number) => {
      const checkout = await create({ sourceCwd: repo, worktreeRoot: checkouts, base: null, withChanges: false });
      await bindThread(checkout.root, id);
      longAgo(checkout.root, year);
      return checkout;
    };
    const oldest = await make("oldest", 2019);
    const newer = await make("newer", 2020);
    const link = (entry: typeof oldest) => ({
      checkout: entry.root, cwd: entry.cwd, source: repo, sourceCwd: repo, location: "worktree", snapshot: null,
    });
    storedPrefs = { welcomed: true, worktreeThreads: { oldest: link(oldest), newer: link(newer) } };
    appServer["thread/read"] = ({ threadId, includeTurns }) => {
      if (threadId === "oldest" && includeTurns === false) {
        throw status === "missing"
          ? Object.assign(new Error("thread not loaded: oldest"), { code: -32600 })
          : new Error("Cannot read rollout");
      }
      return { thread: thread(String(threadId), repo) };
    };

    await open(2);
    const newest = await chat("Worktree", "new work", repo);
    if (status === "missing") {
      await until(() => [oldest.root, newer.root].some((checkout) => !fs.existsSync(checkout)), "cleanup removed an old checkout");
    } else {
      await until(() => host.textContent?.includes("Cannot read rollout"), "the failed status read is shown");
    }
    await act(async () => { await settled(); });
    expect(checkedOut()).toContain(newest);
    expect(checkedOut()).toContain(newer.root);
    expect(checkedOut().includes(oldest.root)).toBe(status === "unavailable");
    expect(requests.some((request) => request.method === "thread/read" && request.params.threadId === "newer")).toBe(false);
  });

  it("includes a repository learned during worktree creation in cross-repository cleanup (#6189)", async () => {
    const other = path.join(dir, "other-repo");
    run(dir, "clone", "-q", repo, other);
    const old = await create({ sourceCwd: other, worktreeRoot: checkouts, base: null, withChanges: false });
    await bindThread(old.root, "late-chat");
    longAgo(old.root, 2019);
    storedPrefs = { welcomed: true, worktreeThreads: {
      "late-chat": { checkout: old.root, cwd: old.cwd, source: other, sourceCwd: other, location: "worktree", snapshot: null },
    } };
    appServer["config/read"] = () => ({ config: { desktop: {
      "git-worktree-root": checkouts, "worktree-keep-count": 1, "ragon-worktree-keep-across-repos": true,
    } } });
    mainAnswers["worktree/bind"] = async (message) => {
      await bindThread(String(message.checkout), String(message.thread));
      await act(async () => say({ method: "thread/started", params: { thread: thread("late-chat", old.cwd) } }));
    };

    await open(1);
    const newest = await chat("Worktree", "new work", repo);
    await until(() => !fs.existsSync(old.root), "cleanup removed the older checkout in the newly listed repository");
    expect(checkedOut()).toContain(newest);
  });

  it("keeps a recently used chat whose checkout directory is older (bug #6186)", async () => {
    const make = async (id: string, year: number) => {
      const checkout = await create({ sourceCwd: repo, worktreeRoot: checkouts, base: null, withChanges: false });
      await bindThread(checkout.root, id);
      longAgo(checkout.root, year);
      return checkout.root;
    };
    const recent = await make("recent", 2019);
    const idle = await make("idle", 2020);
    const link = (checkout: string) => ({ checkout, cwd: checkout, source: repo, sourceCwd: repo, location: "worktree", snapshot: null });
    storedPrefs = { welcomed: true, worktreeThreads: { recent: link(recent), idle: link(idle) } };
    appServer["thread/list"] = () => ({ data: [
      thread("thread-0", repo),
      { ...thread("recent", recent), updatedAt: Date.UTC(2025, 0, 2) / 1000 },
      { ...thread("idle", idle), updatedAt: Date.UTC(2025, 0, 1) / 1000 },
    ], nextCursor: null });

    await open(2);
    await chat("Worktree", "a new chat triggers cleanup", repo);
    await until(() => !fs.existsSync(recent) || !fs.existsSync(idle), "cleanup removes one checkout");
    expect(fs.existsSync(recent)).toBe(true);
    expect(fs.existsSync(idle)).toBe(false);
  });

  it("with the keep count at two, the third worktree chat removes the oldest checkout and keeps the two newest (#3243)", async () => {
    await open(2);
    const one = await chat("Worktree", "one", repo);
    await until(() => grown().length === 1, "the first checkout");
    const two = await chat("Worktree", "two", repo);
    await until(() => grown().length === 2, "the second checkout");
    // Which is older is said on disk, not left to the order of creation.
    longAgo(path.dirname(one), 2020);
    longAgo(one, 2020);
    longAgo(two, 2021);
    const three = await chat("Worktree", "three", repo);
    await until(() => !fs.existsSync(path.join(one, "a.txt")), "the oldest checkout is removed");
    expect(fs.existsSync(path.join(two, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
    // The folder is moved aside before Git forgets it.
    await until(() => !checkedOut().includes(one), "Git forgets the oldest checkout");
  });

  it("the clean-up keeps a checkout with a repository of its own, says so, and still removes the next (#4773)", async () => {
    await open(2);
    const own = await chat("Worktree", "one", repo);
    const lib = path.join(own, "lib");
    fs.mkdirSync(lib);
    run(lib, "init", "-q");
    run(lib, "commit", "-q", "--allow-empty", "-m", "n");
    fs.writeFileSync(path.join(lib, "work.py"), "print(1)\n");
    longAgo(own, 2020);
    const plain = await chat("Worktree", "two", repo);
    longAgo(plain, 2021);
    // The notice leaves by itself within 15 s, and the next removal alone took 22.1 and 46.4 s on a slow Windows machine
    // (#6978): it is noted when it comes, not looked for afterwards.
    const shows = () => Boolean(host.textContent?.includes("lib is a git repository of its own"));
    let said = false;
    const watch = new MutationObserver(() => { said ||= shows(); });
    watch.observe(host, { childList: true, subtree: true, characterData: true });
    const shown = await chat("Worktree", "three", repo);
    longAgo(shown, 2022);
    // The third checkout's clean-up is refused the same way: its notice has to be gone before the fourth's can count.
    await until(() => said, "the window says so at the third checkout");
    await until(() => !shows(), "the third checkout's notice has gone");
    said = false;
    // Four checkouts and two to keep: the two oldest are to go, and the first of them is refused.
    const last = await chat("Worktree", "four", repo);
    await until(() => !fs.existsSync(path.join(plain, "a.txt")), "the next oldest checkout is removed");
    await until(() => said, "the window says why the oldest stays");
    watch.disconnect();
    expect(fs.readFileSync(path.join(lib, "work.py"), "utf8")).toBe("print(1)\n");
    for (const kept of [shown, last]) expect(fs.existsSync(path.join(kept, "a.txt"))).toBe(true);
  });

  it.each(["Archive", "Delete"])("%s sends the departing chat to the main removal check (#6466)", async (action) => {
    await open(5);
    const checkout = await chat("Worktree", "one", repo);
    const id = started[0].id;
    const draft = path.join(checkout, "draft");
    fs.writeFileSync(draft, action);
    const prefs = new Prefs(path.join(dir, "removal-prefs"));
    prefs.write({ worktreeThreads: storedPrefs.worktreeThreads });
    expect(prefs.readWorktreeProtection()?.worktreeThreads[id]).toMatchObject({ checkout, location: "worktree" });
    const main = new WorktreeCleanup();
    const remove = vi.fn((message: Record<string, unknown>) => main.remove(
      message as unknown as Parameters<WorktreeCleanup["remove"]>[0], prefs,
      async (cwd) => fs.realpathSync(cwd), (root) => root ?? checkouts, path.join(dir, "no-agent-home"),
    ));
    mainAnswers["worktree/remove"] = remove;

    if (action === "Archive") await archived(id);
    else await deleted(id);
    await until(() => remove.mock.calls.length === 1, "the page asks main to remove the worktree");
    const snapshot = await remove.mock.results[0].value;
    expect(remove).toHaveBeenCalledWith(expect.objectContaining({ snapshot: id, leaving: id }));
    expect(fs.existsSync(checkout)).toBe(false);
    expect(run(repo, "show", `${snapshot}:draft`)).toBe(action);
  });

  it.each(["Archive", "Delete"])("%s leaves the chat's checkout when it holds a repository of its own (#4773)", async (action) => {
    await open(5);
    const own = await chat("Worktree", "one", repo);
    const lib = path.join(own, "lib");
    fs.mkdirSync(lib);
    run(lib, "init", "-q");
    run(lib, "commit", "-q", "--allow-empty", "-m", "n");
    fs.writeFileSync(path.join(lib, "work.py"), "print(1)\n");
    if (action === "Archive") await archived(started[0].id);
    else await deleted(started[0].id);
    await until(() => host.textContent?.includes("lib is a git repository of its own"), "the window says why it stays");
    expect(fs.readFileSync(path.join(lib, "work.py"), "utf8")).toBe("print(1)\n");
  });

  it.each(["Archive", "Delete"])("%s keeps a clean checkout with a commit of its own and says what to do (#4923)", async (action) => {
    await open(5);
    const own = await chat("Worktree", "one", repo);
    fs.writeFileSync(path.join(own, "work.py"), "print(1)\n");
    run(own, "add", "-A");
    run(own, "commit", "-q", "-m", "work");
    const oid = run(own, "rev-parse", "HEAD");
    if (action === "Archive") await archived(started[0].id);
    else await deleted(started[0].id);
    await until(() => host.textContent?.includes("Create a branch or tag first"), "the window says why it stays");
    expect(run(own, "rev-parse", "HEAD")).toBe(oid);
  });

  async function archiveAfterSourceChange(what: "root changed" | "source removed") {
    await open(5);
    const own = await chat("Worktree", "one", repo);
    const id = started[0].id;
    if (what === "root changed") {
      act(() => root.unmount());
      await settled();
      root = createRoot(host);
      const other = path.join(dir, "other-checkouts");
      fs.mkdirSync(other);
      await open(5, undefined, false, other);
    } else {
      // Hold a real Git process in the source directory to reproduce the Windows handle race.
      // Checking its exit also makes an early deletion fail deterministically on Unix.
      const git = spawn("git", ["cat-file", "--batch"], { cwd: repo, env: realGit.gitEnv(), stdio: ["pipe", "ignore", "ignore"] });
      sourceGit = once(git, "close");
      const reply = window.electronBridge!.sendMessageFromView({ type: "test/wait-for-source-git" });
      try {
        await once(git, "spawn");
        setTimeout(() => git.stdin.end(), 50);
        await settled(90_000);
        expect(git.exitCode, "source Git request must close before removing its cwd").toBe(0);
        fs.rmSync(repo, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
        expect(fs.existsSync(repo), "the source folder is gone").toBe(false);
      } finally {
        git.stdin.end();
        await reply;
      }
    }
    await archived(id);
    await until(() => sent.some((message) => message.type === "worktree/remove" && message.checkout === own), "Archive attempts removal of the linked checkout");
    await until(() => !host.querySelector(`[data-thread-id="${id}"]`), `${id} leaves the sidebar`);
    expect(fs.existsSync(path.join(own, "a.txt"))).toBe(true);
  }

  it("Archive still archives a worktree chat after the worktree root changed (#4773)", async () => {
    await archiveAfterSourceChange("root changed");
  });

  it("Archive still archives a worktree chat after the source folder is gone (#4773, #5677)", async () => {
    await archiveAfterSourceChange("source removed");
  });
});

describe("a cloud task being started from a new chat", { timeout: 120_000 }, () => {
  const creations = () => sent.filter((message) => message.type === "cloud/create").length;
  const reservations = () => sent.filter((message) => message.type === "worktree/reservation" && message.operation === "use").length;
  const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });

  /** A new chat with the cloud environment chosen and a message written: answers what presses Enter in it (`now`: without `act`, from inside one). */
  async function writtenInCloud() {
    cloud = [{ id: "env-1", label: "Spark" }];
    await open(4);
    await click(host.querySelector(".new-thread-button"));
    await click(host.querySelector(".location-chip"));
    await click(await vi.waitFor(() => {
      const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.includes("Cloud: Spark"));
      expect(found).toBeDefined();
      return found!;
    }));
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => type(area, "run the checks"));
    const now = () => area.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    return Object.assign(async () => { await act(async () => { now(); }); }, { now });
  }
  /** Enter, and again while the window still reads what the place offers (#4122): until `count()` grows. */
  async function enterUntil(enter: () => Promise<void>, count: () => number) {
    const before = count();
    for (let turn = 0; turn < 50 && count() === before; turn++) {
      await enter();
      if (count() === before) await settle();
    }
    expect(count(), host.textContent?.slice(0, 600)).toBe(before + 1);
  }

  it("a finished task is read once, when it is opened (bug #4189)", async () => {
    cloud = [{ id: "env-1", label: "Spark" }];
    mainAnswers["cloud/tasks"] = () => ({
      enabled: true,
      tasks: [{ id: "task-1", title: "in the cloud", status: "ready", environmentLabel: "Spark", updatedAt: null, url: null }],
      cursor: null,
      error: null,
    });
    let reads = 0;
    mainAnswers["cloud/task"] = () => {
      // Cap the replies so a regression stays a bounded assertion failure.
      if (++reads > 1) return new Promise(() => {});
      return {
        id: "task-1", title: "in the cloud", prompt: "in the cloud", status: "completed",
        environmentId: "env-1", environmentLabel: "Spark", branch: "main",
        assistantMessages: ["The answer"],
        diff: "", updatedAt: null, url: null,
      };
    };
    await open(4);
    await click(host.querySelector(".new-thread-button"));
    await click(host.querySelector(".location-chip"));
    await until(() => host.querySelector('[role="menuitem"][title="in the cloud"]'), "the earlier task");
    await click(host.querySelector('[role="menuitem"][title="in the cloud"]'));
    await until(() => host.querySelector(".cloud-task-view")?.textContent?.includes("The answer"), "the answer is shown");
    await settle();
    expect(reads).toBe(1);
  });

  it("is one task when Enter comes again before the window shows that it is being sent (bug #6702)", async () => {
    const enter = await writtenInCloud();
    mainAnswers["cloud/create"] = () => {
      // Pressed from inside the first creation: the page has not yet drawn that it is sending, as on a quick second Enter.
      if (creations() === 1) void enter.now();
      return new Promise(() => {});
    };
    await enterUntil(enter, reservations);
    await settle();
    expect(creations()).toBe(1);
  });

  it("does not hold the next send back after a reservation or a creation that failed", async () => {
    const enter = await writtenInCloud();
    let refuse = true;
    mainAnswers["worktree/reservation"] = (message) => {
      if (message.operation === "use" && refuse) throw new Error("the folder is being moved");
      return null;
    };
    mainAnswers["cloud/create"] = () => { throw new Error("no cloud here"); };
    await enterUntil(enter, reservations);
    await settle();
    expect(creations()).toBe(0);
    refuse = false;
    await enterUntil(enter, creations);
    await settle();
    await enterUntil(enter, creations);
  });
});
