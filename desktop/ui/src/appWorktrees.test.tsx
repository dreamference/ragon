// @vitest-environment happy-dom
// Worktrees through the whole window (tracker #3411, #3243): <App /> on a real repository, the project's "New permanent
// worktree" button, chats started in a managed worktree, the clean-up that keeps the newest, and archiving. The main
// process's `git/*` and `worktree/*` messages are answered by the real git and worktree code on folders under one temporary
// directory (desktopMain.testkit.ts); the app-server is the part that is somewhere else, a stand-in that records its requests.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import * as realGit from "../../electron/src/git";
import { installMain, sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-home-"));
const saved = { HOME: process.env.HOME, CODEX_HOME: process.env.CODEX_HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };
beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.CODEX_HOME = path.join(scratchHome, "codex");
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.writeFileSync(process.env.GIT_CONFIG_GLOBAL, "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n");
});
afterAll(() => {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  fs.rmSync(scratchHome, { recursive: true, force: true });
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

beforeEach(async () => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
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
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
  vi.unstubAllGlobals();
  fs.rmSync(dir, { recursive: true, force: true });
});

const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
const thread = (id: string, cwd: string) => ({ id, preview: id, cwd, createdAt: 1, updatedAt: 1, name: id, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });

/** The window on the repo, with the app-server stood in for; the worktree settings are what Settings writes into config.toml. */
async function open(keep: number) {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list": return { data: [thread("thread-0", repo)], nextCursor: null };
      case "thread/read": case "thread/resume": return { thread: thread(String(params.threadId), repo) };
      case "project/list": return { data: projects };
      case "thread/start": {
        const id = `thread-${started.length + 1}`;
        started.push({ id, cwd: String(params.cwd) });
        return { thread: thread(id, String(params.cwd)) };
      }
      case "turn/start": return { turn: { id: "turn-1", items: [], status: "inProgress", error: null } };
      case "config/read": return { config: { desktop: { "git-worktree-root": checkouts, "worktree-keep-count": keep, "worktree-auto-cleanup-enabled": true } } };
      case "permissionProfile/list": case "model/list": case "collaborationMode/list": return { data: [] };
      case "configRequirements/read": return { requirements: null };
      case "fs/readDirectory": return { entries: [] };
      default: return {};
    }
  };
  installMain(null, async (message) => {
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return { cwd: null };
    if (message.type === "env/list") return { found: [], problems: [] };
    if (message.type === "app/home" || message.type === "dialog/open-folder") return path.join(dir, "elsewhere");
    if (message.type === "folder/check") return true;
    if (message.type === "project/knowledge-list") return [];
    if (message.type.startsWith("cloud/")) return { enabled: false, environments: [], tasks: [] };
    if (message.type === "work/send") {
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      requests.push(request);
      queueMicrotask(() => say({ id: request.id, result: answers(request.method, request.params) }));
      return undefined;
    }
    return null;
  });
  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(titled(".project h2", repo), host.innerHTML.slice(0, 1500)).not.toBeNull(), { timeout: 10_000 });
}
const click = async (element: Element | null | undefined, what = "the control") => {
  expect(element, `${what} is on screen: ${host.textContent?.slice(0, 600)}`).toBeTruthy();
  await act(async () => { (element as HTMLElement).click(); });
};
const entries = () => fs.readdirSync(checkouts).filter((name) => fs.existsSync(path.join(checkouts, name))).sort();
/** The finished checkouts under the worktree root: `<root>/<id>/<project name>`, with the repository's file in it. */
const grown = () => entries().flatMap((name) => fs.readdirSync(path.join(checkouts, name)).map((inner) => path.join(checkouts, name, inner))).filter((entry) => fs.existsSync(path.join(entry, "a.txt")));

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}
const until = (check: () => unknown, what: string) => vi.waitFor(() => expect(check(), `${what}: ${JSON.stringify([entries(), grown(), started])}`).toBeTruthy(), { timeout: 20_000 });
/** Where the next chat works: the location chip's menu row. */
const placeIs = async (row: "Local" | "Worktree") => {
  await click(host.querySelector(".location-chip"));
  // The Worktree row is there once the window knows the folder is in a repository.
  const entry = await vi.waitFor(() => {
    const found = [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.trim() === row);
    expect(found, host.textContent?.slice(0, 500)).toBeDefined();
    return found!;
  });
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
  await click(host.querySelector('.composer button[aria-label="Send"]'));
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
const longAgo = (folder: string, year: number) => fs.utimesSync(folder, new Date(Date.UTC(year, 0, 1)), new Date(Date.UTC(year, 0, 1)));

describe("worktrees", { timeout: 120_000 }, () => {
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

  /** Holds the main process's `worktree/create` back until the test lets it go, or fails it. */
  function holdCreate(): { make: () => void; fail: (why: string) => void } {
    const main = window.electronBridge!;
    const send = main.sendMessageFromView.bind(main);
    let make = () => {};
    let fail = (_why: string) => {};
    const held = new Promise<void>((resolve, reject) => { make = resolve; fail = (why) => reject(new Error(why)); });
    main.sendMessageFromView = async (message: unknown) => {
      if ((message as { type: string }).type === "worktree/create") await held;
      return send(message);
    };
    return { make, fail };
  }
  /** Types `text` into the composer and sends it. */
  async function sendNow(text: string): Promise<HTMLTextAreaElement> {
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => type(area, text));
    await click(host.querySelector('.composer button[aria-label="Send"]'));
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
    await click(host.querySelector('.composer button[aria-label="Send"]'));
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
    expect(checkedOut()).not.toContain(one);
  });
});
