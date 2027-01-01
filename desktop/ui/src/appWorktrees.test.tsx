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

import { bindThread, create } from "../../electron/src/worktree";
import * as realGit from "../../electron/src/git";
import { installMain, settled, sent } from "./desktopMain.testkit";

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
let storedPrefs: Record<string, unknown>;
let started: { id: string; cwd: string }[];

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
  storedPrefs = {};
  started = [];
});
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

const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
const thread = (id: string, cwd: string) => ({ id, preview: id, cwd, createdAt: 1, updatedAt: 1, name: id, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });

/** The window on the repo, with the app-server stood in for; the worktree settings are what Settings writes into config.toml. */
async function open(keep: number, worktreeRoot = checkouts) {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list": return { data: [thread("thread-0", repo), ...started.map((entry) => thread(entry.id, entry.cwd))], nextCursor: null };
      case "thread/start": {
        const id = `thread-${started.length + 1}`;
        started.push({ id, cwd: String(params.cwd) });
        return { thread: thread(id, String(params.cwd)) };
      }
      case "turn/start": return { turn: { id: "turn-1", items: [], status: "inProgress", error: null } };
      case "config/read": return { config: { desktop: { "git-worktree-root": worktreeRoot, "worktree-keep-count": keep, "worktree-auto-cleanup-enabled": true } } };
      case "permissionProfile/list": case "model/list": case "collaborationMode/list": return { data: [] };
      case "configRequirements/read": return { requirements: null };
      case "fs/readDirectory": return { entries: [] };
      default: return {};
    }
  };
  installMain(null, async (message) => {
    if (message.type === "prefs/read") return { ...storedPrefs };
    if (message.type === "prefs/write") return Object.assign(storedPrefs, message.values);
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return { cwd: null };
    if (message.type === "env/list") return { found: [], problems: [] };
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

  it.each(["the worktree root changed", "the source folder is gone"] as const)(
    "Archive still archives a worktree chat after %s (#4773)",
    async (what) => {
      await open(5);
      const own = await chat("Worktree", "one", repo);
      const id = started[0].id;
      if (what === "the worktree root changed") {
        act(() => root.unmount());
        await settled();
        root = createRoot(host);
        const other = path.join(dir, "other-checkouts");
        fs.mkdirSync(other);
        await open(5, other);
      } else {
        // The page's own Git requests stand in this folder, and Windows refuses to remove it until they end (#5677).
        await settled(90_000);
        fs.rmSync(repo, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
        expect(fs.existsSync(repo), "the source folder is gone").toBe(false);
      }
      await archived(id);
      await until(() => sent.some((message) => message.type === "worktree/remove" && message.checkout === own), "Archive attempts removal of the linked checkout");
      await until(() => !host.querySelector(`[data-thread-id="${id}"]`), `${id} leaves the sidebar`);
      expect(fs.existsSync(path.join(own, "a.txt"))).toBe(true);
    },
  );
});
