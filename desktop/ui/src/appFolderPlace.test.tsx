// @vitest-environment happy-dom
// Which folder a chat of Work is in, through the whole window: the repository a turn is undone in (tracker #2804), the group
// of a chat started from a Windows link (#4393), the view saved for a folder (#2803, #2808) and a permanent
// worktree after a restart (#4000), and the branches and environments offered for a new chat (#4359). `git/*` and `worktree/*` are answered by the real code on real folders
// (desktopMain.testkit.ts); the app-server is somewhere else, so it is a stand-in that records what it is asked.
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
import { installMain, settled, sent, type Sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-place-home-"));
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
type Request = { id: number; method: string; params: Record<string, unknown> };
type Main = (message: Sent) => unknown;

let host: HTMLDivElement;
let root: Root;
let dir: string;
let requests: Request[];
let started: string[];
/** What the main process keeps in the preferences file. */
let stored: Record<string, unknown>;
let refuseWrites: boolean;

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-place-")));
  requests = [];
  started = [];
  stored = {};
  refuseWrites = false;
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

/** A repository with one committed file. */
function repository(folder: string, file = "a.txt"): string {
  fs.mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
  run(folder, "init", "-q");
  fs.writeFileSync(path.join(folder, file), "alpha\n");
  run(folder, "add", ".");
  run(folder, "commit", "-q", "-m", "first");
  return folder;
}

const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
const done = (id: string) => ({ id, items: [], status: "completed", error: null });
const thread = (id: string, cwd: string, turns: unknown[] = []) => ({ id, preview: id, cwd, createdAt: 1, updatedAt: 1, name: id, turns, status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });
type Chat = ReturnType<typeof thread>;

/** The window with these chats; `main` answers a message before the real code does. */
async function open({ chats, target = null, desktop = {}, main = () => undefined, kind }: { chats: Chat[]; target?: Chat | null; desktop?: Record<string, unknown>; main?: Main; kind?: "ide" }) {
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list": return { data: chats, nextCursor: null };
      case "thread/resume": return { thread: chats.find((chat) => chat.id === params.threadId) };
      case "thread/start": {
        // The app server spells a Windows folder with backslashes.
        const cwd = /^[A-Za-z]:/.test(String(params.cwd)) ? String(params.cwd).replaceAll("/", "\\") : String(params.cwd);
        started.push(cwd);
        return { thread: thread(`new-${started.length}`, cwd) };
      }
      // Over at once: nothing here says later that it ended, and while a turn runs the next message is not a new turn.
      case "turn/start": return { turn: { id: "turn-1", items: [], status: "completed", error: null } };
      case "config/read": return { config: { desktop } };
      case "permissionProfile/list": case "model/list": case "collaborationMode/list": return { data: [] };
      case "configRequirements/read": return { requirements: null };
      case "fs/readDirectory": return { entries: [] };
      default: return {};
    }
  };
  const cleanup = new WorktreeCleanup();
  const retention = new Prefs(path.join(dir, "retention-prefs"));
  const save = (values: unknown) => {
    if (refuseWrites) throw new Error("the preferences cannot be written");
    stored = { ...stored, ...(values as Record<string, unknown>) };
    return { ...stored };
  };
  installMain(path.join(dir, "home"), async (message) => {
    if (message.type === "prefs/read") return { ...stored };
    if (message.type === "prefs/write") return cleanup.serialize(() => save(message.values));
    if (message.type === "worktree/cleanup") {
      return cleanup.run(message as unknown as CleanupRequest, {
        readWorktreeProtection: () => {
          retention.write({
            pinnedThreads: stored.pinnedThreads ?? [],
            permanentWorktrees: stored.permanentWorktrees ?? [],
            worktreeThreads: stored.worktreeThreads ?? {},
          });
          return retention.readWorktreeProtection();
        },
        write: (values) => {
          save(values);
          return retention.write(values);
        },
      }, async () => answers("config/read", {}), (root) => root ?? path.join(dir, "checkouts"),
        async () => ({ result: { thread: { status: { type: "idle" } } } }), () => () => undefined, path.join(dir, "no-agent-home"));
    }
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return target ? { cwd: target.cwd, thread: target.id } : { cwd: null };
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
  }, main);
  if (kind) window.ragonWindowType = kind;
  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
  await until(() => requests.some((request) => request.method === (target ? "thread/resume" : "thread/list")), "the window is connected");
}
/** The app quit and started again: only what was stored is left. */
async function quit() {
  await act(async () => root.unmount());
  root = createRoot(host);
  requests = [];
}
const until = (check: () => unknown, what: string) => vi.waitFor(() => expect(check(), `${what}: ${host.textContent?.slice(0, 600)}`).toBeTruthy(), { timeout: 20_000 });
const click = async (element: Element | null | undefined, what: string) => {
  expect(element, `${what} is on screen: ${host.textContent?.slice(0, 600)}`).toBeTruthy();
  await act(async () => { (element as HTMLElement).click(); });
};
const buttonNamed = (text: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find((entry) => entry.textContent === text);
const titled = (selector: string, title: string) => [...host.querySelectorAll(selector)].find((element) => element.getAttribute("title") === title) ?? null;
/** The folders of the sidebar's groups. */
const groups = () => [...host.querySelectorAll(".project h2[title]")].map((element) => element.getAttribute("title")!).filter((title) => /[\\/]/.test(title));

/** A new chat of `project` in `place` that sends `text`; the folder the server was told to work in. */
async function chat(place: "Local" | "Worktree", text: string, project: string): Promise<string> {
  const before = started.length;
  await click(host.querySelector(".new-thread-button"), "New chat");
  await click(titled(".project h2", project), "the project");
  await click(host.querySelector(".location-chip"), "the location chip");
  const row = () => [...host.querySelectorAll('[role="menuitemradio"]')].find((candidate) => candidate.textContent?.trim() === place);
  await until(row, `${place} can be chosen`);
  await click(row(), place);
  const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
  await until(() => requests.filter((request) => request.method === "turn/start").some((request) => request.params.threadId === `new-${before + 1}`), `${text} is sent`);
  return started[before];
}

describe("Revert the turn, in the repository the chat's folder is in (#2804)", { timeout: 60_000 }, () => {
  /** The review pane's Revert the turn pressed for a turn with this diff. */
  async function revert(cwd: string, diff: string): Promise<void> {
    const only = thread("thread-1", cwd, [done("turn-1")]);
    await open({ chats: [only], target: only });
    await act(async () => { say({ method: "turn/diff/updated", params: { threadId: "thread-1", turnId: "turn-1", diff } }); });
    await click(host.querySelector('button.bar-action[aria-label^="Review"]'), "Review");
    await until(() => buttonNamed("Last turn"), "the scopes");
    await click(buttonNamed("Last turn"), "Last turn");
    window.confirm = () => true;
    await until(() => buttonNamed("Revert the turn"), "the revert button");
    await click(buttonNamed("Revert the turn"), "Revert the turn");
  }
  const edited = (folder: string, file: string) => {
    fs.writeFileSync(path.join(folder, file), "alpha, edited\n");
    return run(folder, "diff");
  };

  it("#5881 keeps turn history when the reverted change is staged", async () => {
    const repo = repository(path.join(dir, "repo"));
    const diff = edited(repo, "a.txt");
    run(repo, "add", "a.txt");
    await revert(repo, diff);
    await until(() => host.textContent?.includes("Unstage") && host.textContent?.includes("try Revert again")
      || requests.some((request) => request.method === "thread/revert"), "the revert result");
    expect(requests.map((request) => request.method)).not.toContain("thread/revert");
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha, edited\n");
    expect(run(repo, "show", ":a.txt")).toBe("alpha, edited\n");
    expect(host.textContent).toContain("Unstage the related changes");
  });

  it("#5881 names the staged change of a chat in a subfolder", async () => {
    const repo = repository(path.join(dir, "repo"), "web/a.txt");
    const diff = edited(repo, "web/a.txt");
    run(repo, "add", ".");
    await revert(path.join(repo, "web"), diff);
    await until(() => host.textContent?.includes("try Revert again"), "the refusal");
    expect(requests.map((request) => request.method)).not.toContain("thread/revert");
    expect(fs.readFileSync(path.join(repo, "web", "a.txt"), "utf8")).toBe("alpha, edited\n");
  });

  it("changes nothing in a repository below a folder that is in none", async () => {
    const child = repository(path.join(dir, "folder", "child"));
    const diff = edited(child, "a.txt");
    await revert(path.join(dir, "folder"), diff);
    await until(() => host.textContent?.includes("needs its folder in a git repository") || requests.some((request) => request.method === "thread/revert"), "an answer");
    expect(fs.readFileSync(path.join(child, "a.txt"), "utf8")).toBe("alpha, edited\n");
    expect(host.textContent).toContain("needs its folder in a git repository");
    expect(requests.map((request) => request.method)).not.toContain("thread/revert");
  });

  it.skipIf(process.platform === "win32")("finds the chat's subfolder when the folder is spelled another way than git spells it", async () => {
    const repo = repository(path.join(dir, "repo"), "web/a.txt");
    fs.symlinkSync(repo, path.join(dir, "link"));
    // The agent names the file from the chat's folder.
    const diff = edited(repo, "web/a.txt").replaceAll("web/a.txt", "a.txt");
    await revert(path.join(dir, "link", "web"), diff);
    await until(() => requests.some((request) => request.method === "thread/revert"), "the turn is undone");
    expect(fs.readFileSync(path.join(repo, "web", "a.txt"), "utf8")).toBe("alpha\n");
  });
});

describe("the folder a new chat sends the app server (#4393)", { timeout: 60_000 }, () => {
  const main: Main = (message) => {
    if (message.type === "folder/check") return true;
    if (message.type === "git/repos") return [];
    if (message.type === "git/status") return null;
    if (message.type === "worktree/list") return [];
    return undefined;
  };
  /** The message typed is sent; the folders the app server was asked to start a chat in, as the requests name them. */
  async function asked(): Promise<unknown[]> {
    await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
    await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
    // The requests, not `started`: that holds the folder as the stand-in server spells it.
    return requests.filter((request) => request.method === "thread/start").map((request) => request.params.cwd);
  }
  const typed = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;

  it("keeps the verbatim prefix of the sidebar's folder", async () => {
    const cwd = "\\\\?\\C:\\work\\sample.";
    await open({ chats: [thread("thread-0", cwd)], main });
    await until(() => host.querySelector(".project h2[title]"), "the folder's group");
    await click(host.querySelector(".new-thread-button"), "New chat");
    await click(host.querySelector(".project h2[title]"), "the folder");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(typed(), "go");
      typed().dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(await asked()).toEqual([cwd]);
  });

  it("keeps the slashes a link names it with", async () => {
    await open({ chats: [], main });
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: "D:/p/app", prompt: "from the link", thread: null, page: null } } })); });
    await until(() => typed()?.value === "from the link", "the link's prompt");
    expect(await asked()).toEqual(["D:/p/app"]);
  });
});

describe("a chat started from a Windows link (#2944)", { timeout: 60_000 }, () => {
  const checkout = "D:\\w\\1a2b\\app";
  /** The window with one Local chat in `listed`, which the disk names `source`. */
  async function openWith(listed: string, source: string) {
    await open({
      chats: [thread("thread-0", listed)], desktop: { "ragon-worktree-mode": "worktree" },
      main: (message) => {
        if (message.type === "folder/check") return true;
        if (message.type === "git/repos") return [source];
        if (message.type === "git/enclosing") return { root: source, inside: "" };
        if (message.type === "git/branches") return { current: "main", branches: ["main"] };
        if (message.type === "worktree/create") return { root: checkout, cwd: checkout, sourceRoot: source, sourceCwd: source, headSha: "", branch: null, included: [] };
        if (message.type === "worktree/bind" || message.type === "git/status") return null;
        if (message.type === "worktree/list") return [];
        return undefined;
      },
    });
    await until(() => groups().includes(listed), "the local chat's folder");
  }
  /** Then a Worktree chat from a link that names the folder `linked`. */
  async function worktreeFrom(linked: string, listed: string, source: string) {
    await openWith(listed, source);
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: linked, prompt: "from the link", thread: null, page: null } } })); });
    await until(() => host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value === "from the link", "the link's prompt");
    await until(() => sent.some((message) => message.type === "git/branches"), "the link's folder is chosen");
    await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
    await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
    expect(started).toEqual([checkout]);
  }

  it("groups a Worktree chat from a forward-slash link with its Local chats (bug #2944)", async () => {
    await worktreeFrom("D:/p/app", "D:\\p\\app", "D:\\p\\app");
    expect(groups()).toEqual(["D:\\p\\app"]);
  });

  it.fails.each([
    ["ends in a slash", "D:/p/app/", "D:\\p\\app", "D:\\p\\app"],
    ["has the drive in lower case", "d:/p/app", "D:\\p\\app", "D:\\p\\app"],
    ["has the drive in lower case, as its Local chats do", "d:/p/app", "d:\\p\\app", "D:\\p\\app"],
    ["goes through a junction", "D:/p/app", "D:\\p\\app", "E:\\real\\app"],
  ])("groups them when the link %s (bug #2944)", async (_what, linked, listed, source) => {
    await worktreeFrom(linked, listed, source);
    expect(groups()).toEqual([listed]);
  });

  it.each([
    ["a verbatim name, which can mean another folder without its prefix (#4393)", "\\\\?\\C:\\work\\sample."],
    ["a lower-case drive its Local chats have", "d:\\p\\app"],
  ])("keeps %s, when the chat starts from the sidebar (bug #2944)", async (_what, named) => {
    await openWith(named, named.replace("\\\\?\\", "").replace(/^d:/, "D:"));
    expect(await chat("Worktree", "from the sidebar", named)).toBe(checkout);
    expect(groups()).toEqual([named]);
    expect(Object.values(stored.worktreeThreads as Record<string, { sourceCwd: string }>).map((link) => link.sourceCwd)).toEqual([named]);
  });
});

describe("the branches and environments of the folder a new chat starts in (#4359)", { timeout: 60_000 }, () => {
  const file = ".ragon/environment.toml";
  const environment = (name: string) => ({ found: [{ file, folder: ".ragon", name, setup: `echo ${name}`, actions: [{ name: `Run ${name}`, icon: "play", script: `echo ${name}` }] }], problems: [] });
  const asked = (type: string, key: string, folder: string) => sent.some((message) => message.type === type && message[key] === folder);
  const environments = () => host.querySelector<HTMLSelectElement>('select[aria-label="Local environment"]');
  const send = async (text: string) => {
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
    await until(() => requests.some((request) => request.method === "turn/start"), "the message is sent");
  };

  /** Two projects; the first one's environment is chosen for a new worktree chat, then the second project is. */
  async function switched(second: Main): Promise<{ first: string; other: string }> {
    const first = repository(path.join(dir, "first"));
    const other = repository(path.join(dir, "other"));
    await open({
      chats: [thread("thread-0", first), thread("thread-1", other)],
      desktop: { "ragon-worktree-mode": "worktree", "git-worktree-root": path.join(dir, "checkouts") },
      main: (message) => {
        if (message.type === "task/run") return null;
        if (message.type === "env/list" && message.project === first) return environment("First");
        return message.cwd === other || message.project === other ? second(message) : undefined;
      },
    });
    await until(() => groups().length === 2, "both projects");
    await click(host.querySelector(".new-thread-button"), "New chat");
    await click(titled(".project h2", first), "the first project");
    await until(environments, "the first project's environments");
    await act(async () => {
      environments()!.value = file;
      environments()!.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(environments()!.value).toBe(file);
    await click(titled(".project h2", other), "the second project");
    return { first, other };
  }

  it("are not the previous folder's while the new one is asked", async () => {
    const { other } = await switched((message) => (message.type === "git/enclosing" ? new Promise(() => {}) : undefined));
    await until(() => asked("git/enclosing", "cwd", other), "the second project is asked for its repository");
    expect(environments()).toBeNull();
    expect(host.querySelector('select[aria-label="Base branch"]')).toBeNull();
  });

  it("are not the previous folder's when the new one's repository cannot be looked up, and its own environments are still read", async () => {
    let refused = false;
    const { other } = await switched((message) => {
      if (message.type !== "git/enclosing") return undefined;
      refused = true;
      throw new Error("the folder did not answer within 10 s");
    });
    await until(() => refused, "the look-up is refused");
    await until(() => asked("env/list", "project", other), "the second project's environments are read");
    await send("in the second project");
    expect(sent.filter((message) => message.type === "worktree/create").map((message) => message.sourceCwd)).toEqual([other]);
    expect(sent.filter((message) => message.type === "task/run")).toEqual([]);
  });

  it("start unchosen in the new folder, also when it has an environment of the same file name", async () => {
    await switched((message) => (message.type === "env/list" ? environment("Other") : undefined));
    await until(() => environments()?.textContent?.includes("Other"), "the second project's environments");
    expect(environments()!.value).toBe("");
    await send("in the second project");
    expect(sent.filter((message) => message.type === "task/run")).toEqual([]);
  });

  it("stay chosen while the folder stays the same", async () => {
    const { first } = await switched(() => undefined);
    await click(titled(".project h2", first), "the first project");
    await until(environments, "the first project's environments");
    await act(async () => {
      environments()!.value = file;
      environments()!.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click(titled(".project h2", first), "the first project again");
    expect(environments()!.value).toBe(file);
    await send("in the first project");
    await until(() => sent.some((message) => message.type === "task/run"), "its setup runs");
    expect(sent.filter((message) => message.type === "task/run").map((message) => [message.project, message.file])).toEqual([[first, file]]);
  });

  it("offers no action of the previous chat's project while the shown one's environments are read", async () => {
    const first = repository(path.join(dir, "first"));
    const other = repository(path.join(dir, "other"));
    await open({
      chats: [thread("thread-0", first), thread("thread-1", other)], target: thread("thread-0", first),
      main: (message) => (message.type !== "env/list" ? undefined : message.project === first ? environment("First") : new Promise(() => {})),
    });
    const action = () => [...host.querySelectorAll("button[title]")].find((button) => button.getAttribute("title")!.startsWith("Run First"));
    await until(action, "the first project's action");
    await click([...host.querySelectorAll(".project .thread")].find((row) => row.textContent?.includes("thread-1")), "the other project's chat");
    await until(() => asked("env/list", "project", other), "the other project's environments are asked for");
    expect(action()).toBeUndefined();
  });
});

describe("a permanent worktree whose preference was never saved (#4000)", { timeout: 120_000 }, () => {
  it("is still permanent after a restart: the clean-up leaves it alone", async () => {
    const repo = repository(path.join(dir, "project"));
    const checkouts = path.join(dir, "checkouts");
    const window_ = { chats: [thread("thread-0", repo)], desktop: { "git-worktree-root": checkouts, "worktree-keep-count": 1, "worktree-auto-cleanup-enabled": true } };
    const grown = () => (fs.existsSync(checkouts) ? fs.readdirSync(checkouts) : []).map((name) => path.join(checkouts, name, "project")).filter((entry) => fs.existsSync(path.join(entry, "a.txt")));
    await open(window_);
    await until(() => groups().includes(repo), "the project");
    refuseWrites = true;
    await click(host.querySelector('button[aria-label="New permanent worktree"]'), "New permanent worktree");
    await until(() => host.textContent?.includes("the preferences cannot be written"), "the failure is said");
    const [permanent] = grown();
    expect(permanent).toBeTruthy();

    await quit();
    refuseWrites = false;
    expect(stored.permanentWorktrees ?? []).toEqual([]);
    await open(window_);
    await until(() => groups().includes(repo), "the project");
    // The oldest on disk, so the first the clean-up would take.
    fs.utimesSync(permanent, new Date(Date.UTC(2019, 0, 1)), new Date(Date.UTC(2019, 0, 1)));
    const first = await chat("Worktree", "first", repo);
    await chat("Worktree", "second", repo);
    await until(() => !fs.existsSync(path.join(first, "a.txt")), "the older managed worktree is cleaned up");
    expect(fs.existsSync(path.join(permanent, "a.txt"))).toBe(true);
  });
});

describe("the view saved for a Windows folder (#2803, #2808)", { timeout: 60_000 }, () => {
  /** Whether a chat in `cwd` shows the files view, saved for `named`; `same` is whether the two are one folder on the disk. */
  async function shown(cwd: string, named: string, same: boolean): Promise<boolean> {
    stored = { folderViews: { [named]: "files" } };
    const only = thread("thread-1", cwd, [done("turn-1")]);
    await open({
      chats: [only], target: only,
      main: (message) => {
        if (message.type === "folder/same") return same ? message.others : [];
        if (message.type === "git/repos") return [];
        if (message.type === "git/enclosing") return null;
        return undefined;
      },
    });
    await until(() => host.querySelector(".desk-view-switch"), "the view switch");
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 100)); });
    return host.querySelector(".desk-view-switch")!.getAttribute("aria-label") === "Show as code";
  }

  it("is another folder's when only the case differs and the disk tells them apart", async () => {
    expect(await shown("C:\\w\\app", "C:\\w\\App", false)).toBe(false);
  });

  it("is this folder's when the disk says both names are one folder", async () => {
    expect(await shown("C:\\w\\app", "C:\\w\\App", true)).toBe(true);
  });

  it("is this folder's when it is named with the verbatim prefix", async () => {
    expect(await shown("\\\\?\\C:\\w\\App", "C:\\w\\App", false)).toBe(true);
  });
});

describe("The editor panel's new chat, in the folder of the active file (#6076)", { timeout: 60_000 }, () => {
  /** A panel opened while the active file is in `alpha`; `move` focuses a file of another folder. */
  async function panel() {
    const alpha = path.join(dir, "alpha");
    const beta = path.join(dir, "beta");
    fs.mkdirSync(alpha);
    fs.mkdirSync(beta);
    let active = alpha;
    let late: Array<() => void> | null = null;
    const asked: string[] = [];
    await open({
      chats: [thread("thread-1", alpha)], kind: "ide",
      main: (message) => {
        if (message.type === "work/target") {
          if (!late) return { cwd: active, thread: null };
          return new Promise((resolve) => late!.push(() => resolve({ cwd: active, thread: null })));
        }
        if (message.type !== "work/editor-context") return undefined;
        // As the extension answers: the context is the active file's, and only for its own folder.
        const own = message.cwd === active;
        if (typeof message.text === "string") {
          asked.push(String(message.cwd));
          return { text: own ? `context of ${path.basename(active)}\n${message.text}` : message.text, file: null, revision: null };
        }
        return own ? { activeFile: "a.txt", selectionLines: 0, selectionRanges: 0, openTabs: 1, diagnostics: 0, file: null } : null;
      },
    });
    return {
      alpha, beta, asked, move: (folder: string) => { active = folder; },
      /** From here the editor answers "which folder?" only when `answer` is called. */
      hold: () => { late = []; return () => { const waiting = late!; late = null; waiting.forEach((answer) => answer()); }; },
    };
  }
  /** What the message of the turn started last says. */
  const turnText = async () => {
    const id = `new-${started.length}`;
    const turn = () => requests.find((request) => request.method === "turn/start" && request.params.threadId === id);
    await until(turn, "the turn is started");
    return (turn()!.params.input as { text: string }[])[0].text;
  };
  async function press(text: string) {
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
  }
  const chip = () => host.querySelector(".editor-context-chip");
  async function send(text: string) {
    const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const before = started.length;
    await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
    await until(() => started.length > before, "a thread is started");
    return started[before];
  }

  it("starts there after New chat in the panel that is already open", async () => {
    const { alpha, beta, move } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    expect(await send("first")).toBe(alpha);
    move(beta);
    await click(host.querySelector(".new-thread-button"), "New chat");
    expect(await send("second")).toBe(beta);
  });

  it("starts there when the file is focused after New chat", async () => {
    const { beta, move } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    move(beta);
    expect(await send("first")).toBe(beta);
  });

  it("sends the context of the folder it starts in when the file is focused after New chat (#6076)", async () => {
    const { beta, asked, move } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    await until(chip, "the context of the first folder is offered");
    move(beta);
    expect(await send("first")).toBe(beta);
    expect(await turnText()).toBe("context of beta\nfirst");
    expect(asked).toEqual([beta]);
  });

  it("sends that context when the old folder had none left to offer (#6076)", async () => {
    const { beta, asked, move } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    await until(chip, "the context of the first folder is offered");
    move(beta);
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://editor-context", payload: {} } })); });
    await until(() => !chip(), "nothing is offered for the first folder");
    expect(await send("first")).toBe(beta);
    expect(await turnText()).toBe("context of beta\nfirst");
    expect(asked).toEqual([beta]);
  });

  it("asks for the context only once the editor has said which folder (#6076)", async () => {
    const { beta, asked, move, hold } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    await until(chip, "the context of the first folder is offered");
    move(beta);
    const answer = hold();
    await press("first");
    await settled();
    expect([asked, started]).toEqual([[], []]);
    await act(async () => answer());
    await until(() => started.length > 0, "a thread is started");
    expect(started).toEqual([beta]);
    expect(await turnText()).toBe("context of beta\nfirst");
    expect(asked).toEqual([beta]);
  });

  it("does not move a sent message to a folder that was declined while the editor was asked (#6076)", async () => {
    const { alpha, beta, asked, move, hold } = await panel();
    await click(host.querySelector(".new-thread-button"), "New chat");
    await until(chip, "the context of the first folder is offered");
    await until(() => titled(".project h2", alpha), "the folder is listed");
    move(beta);
    const answer = hold();
    await press("first");
    await click(titled(".project h2", alpha), "the folder, chosen by hand meanwhile");
    await act(async () => answer());
    await until(() => started.length > 0, "a thread is started");
    expect(started).toEqual([alpha]);
    expect(await turnText()).toBe("first");
    expect(asked).toEqual([alpha]);
  });

  it("keeps a folder that was chosen by hand", async () => {
    const { alpha, beta, move } = await panel();
    await until(() => titled(".project h2", alpha), "the folder is listed");
    await click(titled(".project h2", alpha), "the folder");
    move(beta);
    expect(await send("first")).toBe(alpha);
  });
});
