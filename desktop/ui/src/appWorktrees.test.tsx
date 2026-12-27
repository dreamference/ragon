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
import { installMain, settled, sent } from "./desktopMain.testkit";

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
});
afterEach(async () => {
  act(() => root.unmount());
  await settled();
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

  it("refuses Archive and Delete when a worktree holds a nested repository, leaves the chat as it was, and cleans up past it (#4773)", async () => {
    window.confirm = () => true;
    await open(2);
    const one = await chat("Worktree", "nested-owner", repo);
    await until(() => grown().length === 1, "the first checkout");
    const nested = path.join(one, "lib");
    fs.mkdirSync(nested);
    run(nested, "init", "-q");
    run(nested, "commit", "-q", "--allow-empty", "-m", "n");
    fs.writeFileSync(path.join(nested, "work.py"), "print(1)\n");

    const two = await chat("Worktree", "clean-victim", repo);
    await until(() => grown().length === 2, "the second checkout");
    longAgo(path.dirname(one), 2019);
    longAgo(one, 2019);
    longAgo(path.dirname(two), 2020);
    longAgo(two, 2020);

    // Archive is refused before thread/archive: the chat stays in the sidebar and lib/work.py stays on disk.
    const rowOne = () => host.querySelector('.sidebar .thread-row[data-thread-id="thread-1"]');
    await click(rowOne()?.querySelector('button[aria-label="Archive"]'), "Archive thread-1");
    await until(() => [...host.querySelectorAll(".toast.notice")].some((toast) => toast.textContent?.includes("holds another git repository")), "Archive refusal notice");
    expect(requests.filter((request) => request.method === "thread/archive")).toEqual([]);
    expect(rowOne()).not.toBeNull();
    expect(fs.readFileSync(path.join(nested, "work.py"), "utf8")).toBe("print(1)\n");

    // Dismiss the first toast, then verify Delete for good is also refused before thread/delete and leaves thread-1 intact.
    for (const toast of host.querySelectorAll<HTMLElement>(".toast.notice")) await click(toast, "dismiss notice");
    await act(async () => {
      rowOne()!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    const deleteItem = [...host.querySelectorAll('[role="menuitem"]')].find((item) => item.textContent?.includes("Delete for good"));
    await click(deleteItem, "Delete for good");
    await until(() => [...host.querySelectorAll(".toast.notice")].some((toast) => toast.textContent?.includes("holds another git repository")), "Delete refusal notice");
    expect(requests.filter((request) => request.method === "thread/delete")).toEqual([]);
    expect(rowOne()).not.toBeNull();
    expect(fs.readFileSync(path.join(nested, "work.py"), "utf8")).toBe("print(1)\n");

    // Automatic clean-up (keep=2): when two newer chats arrive, thread-1's refusal does not stop thread-2 from being cleaned up.
    const three = await chat("Worktree", "three", repo);
    await until(() => fs.existsSync(path.join(three, "a.txt")), "the third checkout");
    longAgo(path.dirname(three), 2021);
    longAgo(three, 2021);
    const four = await chat("Worktree", "four", repo);
    await until(() => !fs.existsSync(path.join(two, "a.txt")), "clean-up continues past the refused worktree to remove thread-2's checkout");
    expect(fs.readFileSync(path.join(nested, "work.py"), "utf8")).toBe("print(1)\n");
    expect(fs.existsSync(path.join(three, "a.txt"))).toBe(true);
    expect(fs.existsSync(path.join(four, "a.txt"))).toBe(true);

    // Archiving a chat whose checkout was already cleaned up still archives the chat cleanly.
    await archived("thread-2");
    // Once the nested repository is moved out, archiving thread-1 removes its checkout and archives the chat.
    fs.rmSync(nested, { recursive: true, force: true });
    await archived("thread-1");
    await until(() => !fs.existsSync(path.join(one, "a.txt")), "thread-1's checkout is removed once nested work is gone");
  });
});
