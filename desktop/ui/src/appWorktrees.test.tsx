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
/** What the folder picker and the home folder answer, the folder the app was launched for, and the cloud's environments. */
let picked: string;
let launchedFor: string | null;
let cloud: { id: string; label: string }[];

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
  picked = path.join(dir, "elsewhere");
  launchedFor = null;
  cloud = [];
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
async function open(keep: number, beforeStart: () => () => Promise<void> = () => async () => {}) {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list": return { data: [thread("thread-0", repo)], nextCursor: null };
      case "thread/read": case "thread/resume": return { thread: thread(String(params.threadId), repo) };
      case "project/list": return { data: projects };
      case "project/read": case "project/update": return { project: projects[0] };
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
    if (message.type === "work/target") return { cwd: launchedFor };
    if (message.type === "env/list") return { found: [], problems: [] };
    if (message.type === "app/home" || message.type === "dialog/open-folder") return picked;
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
      queueMicrotask(() => say({ id: request.id, result: answers(request.method, request.params) }));
      return undefined;
    }
    return null;
  });
  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  const whileConnecting = beforeStart();
  await act(async () => root.render(<App />));
  await whileConnecting();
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

  const follow = (link: { cwd?: string; origin?: string; prompt?: string }) =>
    act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: null, thread: null, page: null, ...link } } })); });
  const startedWith = () => requests.filter((request) => request.method === "thread/start").map((request) => ({ cwd: request.params.cwd, projectId: request.params.projectId ?? null }));
  const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  const pressSend = () => click(host.querySelector('.composer button[aria-label="Send"]'));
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
