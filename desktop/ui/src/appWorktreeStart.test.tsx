// @vitest-environment happy-dom
// A new chat in a new worktree whose start fails, or is cut off by a quit, before its link is saved (tracker #6463):
// <App /> on a disposable Git repository with the real git, worktree and preferences code behind it.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Tasks } from "../../electron/src/tasks";
import * as realGit from "../../electron/src/git";
import { Prefs } from "../../electron/src/prefs";
import { bindThread, owner } from "../../electron/src/worktree";
import { WorktreeStarts } from "../../electron/src/worktree-start";
import { installMain, settled, sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
type Chat = { id: string; cwd: string };
type Link = { checkout: string; cwd: string; source: string; sourceCwd: string; location: string };

let host: HTMLDivElement;
let root: Root;
let dir: string;
let repo: string;
let checkouts: string;
let prefsStore: Prefs;
/** The chats the server has, and what it does when asked for a new one. */
let chats: Chat[];
let starting: "answers" | "fails" | "hangs";
/** The message of the page that is never answered: the app is closed while it waits. */
let heldBack: string | null;
let startedIn: string[];
let withSetup: boolean;
const setupFile = ".ragon/environments/default.toml";
const setupScript = "echo setup>>setup.log";

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: realGit.gitEnv() });
const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
const thread = ({ id, cwd }: Chat) =>
  ({ id, preview: id, cwd, createdAt: 1, updatedAt: 1, name: id, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });
const links = () => prefsStore.read().worktreeThreads as unknown as Record<string, Link>;

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: unknown) => String(url).endsWith("/ragon/v1/setup")
    ? new Response(JSON.stringify({ accounts: false, local: true })) : new Response("{}", { status: 404 }));
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-start-")));
  repo = path.join(dir, "project");
  checkouts = path.join(dir, "checkouts");
  vi.stubEnv("HOME", dir);
  vi.stubEnv("CODEX_HOME", path.join(dir, "codex-home"));
  vi.stubEnv("GIT_CONFIG_GLOBAL", path.join(dir, ".gitconfig"));
  vi.stubEnv("GIT_CONFIG_NOSYSTEM", "1");
  fs.writeFileSync(path.join(dir, ".gitconfig"), "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n");
  fs.mkdirSync(repo);
  fs.mkdirSync(checkouts);
  run(repo, "init", "-q");
  fs.writeFileSync(path.join(repo, "a.txt"), "alpha\n");
  run(repo, "add", ".");
  run(repo, "commit", "-q", "-m", "first");
  prefsStore = new Prefs(path.join(dir, "prefs"));
  prefsStore.write({ welcomed: true });
  chats = [];
  starting = "answers";
  heldBack = null;
  startedIn = [];
  withSetup = false;
  host = document.body.appendChild(document.createElement("div"));
}, 60_000);

/** The window closes and with it the app; what it waited for never comes. */
async function quit(): Promise<void> {
  act(() => root.unmount());
  await settled();
}

afterEach(async () => {
  await quit();
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
  fs.rmSync(dir, { recursive: true, force: true });
}, 60_000);

function answers({ method, params }: Request): unknown {
  switch (method) {
    case "thread/list":
      return { data: params.archived ? [] : chats.filter((chat) => !params.cwd || params.cwd === chat.cwd).map(thread), nextCursor: null };
    case "thread/read":
    case "thread/resume": {
      const found = chats.find((chat) => chat.id === params.threadId);
      if (!found) throw new Error(`thread not loaded: ${String(params.threadId)}`);
      return { thread: thread(found) };
    }
    case "thread/start": {
      startedIn.push(String(params.cwd));
      if (starting === "fails") throw new Error("the model server is away");
      const chat = { id: `chat-${startedIn.length}`, cwd: String(params.cwd) };
      chats.push(chat);
      return { thread: thread(chat) };
    }
    case "turn/start": return { turn: { id: "turn-1", items: [], status: "completed", error: null } };
    case "project/list":
    case "permissionProfile/list":
    case "model/list":
    case "collaborationMode/list": return { data: [] };
    case "config/read": return { config: { desktop: { "git-worktree-root": checkouts, "ragon-worktree-mode": "worktree" } } };
    case "configRequirements/read": return { requirements: null };
    case "fs/readDirectory": return { entries: [] };
    default: return {};
  }
}

/** The app is started: a new main process and a new window. */
async function open(beforeBind?: (checkout: string) => Promise<void>): Promise<void> {
  const tasks = new Tasks(() => {}, process.platform === "win32" ? null : "/bin/sh");
  installMain(checkouts, async (message) => {
    if (message.type === "prefs/read") return prefsStore.read();
    if (message.type === "prefs/write") return prefsStore.write(message.values);
    if (message.type === "worktree/cleanup") return { removed: [], errors: [] };
    if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    if (message.type === "work/target") return { cwd: repo };
    if (message.type === "env/list") return {
      found: withSetup ? [{ file: setupFile, name: "Fixture", setup: setupScript, actions: [] }] : [],
      problems: [],
    };
    if (message.type === "task/run") {
      expect(message).toMatchObject({ project: repo, file: setupFile, action: "setup" });
      return tasks.run("Setup", setupScript, message.cwd);
    }
    if (message.type === "app/home") return path.join(dir, "elsewhere");
    if (message.type === "terminal/list") return [];
    if (message.type === "folder/check") return fs.existsSync(String(message.dir));
    if (message.type === "project/knowledge-list") return [];
    if (message.type.startsWith("cloud/")) return { enabled: false, environments: [], tasks: [], cursor: null };
    if (message.type === "work/send") {
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      if (request.method === "thread/start" && starting === "hangs") {
        startedIn.push(String(request.params.cwd));
        return undefined;
      }
      let reply: object;
      try {
        reply = { result: answers(request) };
      } catch (error) {
        reply = { error: { code: -32600, message: (error as Error).message } };
      }
      queueMicrotask(() => say({ id: request.id, ...reply }));
      return undefined;
    }
    return null;
  }, async (message) => {
    if (message.type === heldBack) return new Promise(() => {});
    if (message.type === "worktree/bind") await beforeBind?.(String(message.checkout));
    return undefined;
  }, prefsStore);
  window.location.hash = "#work";
  vi.resetModules();
  const { App } = await import("./App");
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector(".location-chip")?.textContent).toContain("Worktree"), { timeout: 15_000 });
}

const click = async (element: Element) => act(async () => { (element as HTMLElement).click(); });

/** Sends the first message of a new chat, and waits until the app has asked for that chat. */
async function firstMessage(): Promise<void> {
  const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, "hello");
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await vi.waitFor(async () => {
    if (!sent.some((message) => message.type === "worktree/create")) await click(host.querySelector('.composer button[aria-label="Send"]')!);
    expect(startedIn).toHaveLength(1);
  }, { timeout: 20_000, interval: 300 });
}

/** The Recover action of a checkout without a chat, under the project the chat was started for. */
const recover = () => vi.waitFor(() => {
  const project = [...host.querySelectorAll(".project h2")].find((heading) => heading.getAttribute("title") === repo)?.parentElement;
  const found = [...(project?.querySelectorAll("button") ?? [])].find((button) => button.textContent?.includes("Recover"));
  expect(found, "a Recover action under the source project").toBeTruthy();
  return found!;
}, { timeout: 5_000 });

/** The chat's link is saved and the checkout is its own: what Archive, Restore and the clean-up go by. */
const linked = (id: string, checkout: string) => vi.waitFor(async () => {
  expect(links()[id]).toMatchObject({ checkout, cwd: checkout, source: repo, sourceCwd: repo, location: "worktree" });
  expect(await owner(checkout)).toBe(id);
}, { timeout: 5_000 });

async function interruptedCheckout() {
  const starts = new WorktreeStarts();
  const made = await starts.create({ sourceCwd: repo, base: null, withChanges: false, worktreeRoot: checkouts }, repo,
    { isDestroyed: () => false });
  await starts.end(made.root, false);
  return made.root;
}

describe("a new chat in a new worktree that is cut off before its link is saved", { timeout: 60_000 }, () => {
  it("#6463: a failed start leaves the checkout under its project, and Recover starts the chat there", async () => {
    starting = "fails";
    await open();
    await firstMessage();
    const [checkout] = startedIn;
    const button = await recover();
    fs.writeFileSync(path.join(checkout, "kept.txt"), "work\n");
    starting = "answers";
    await click(button);
    await linked("chat-2", checkout);
    expect(startedIn).toEqual([checkout, checkout]);
    expect(fs.readFileSync(path.join(checkout, "kept.txt"), "utf8")).toBe("work\n");
    await vi.waitFor(() => expect(host.textContent).not.toContain("Recover"));
  });

  it("#6463: a quit before the chat is made leaves the checkout under its project at the next start", async () => {
    starting = "hangs";
    await open();
    await firstMessage();
    await quit();
    starting = "answers";
    await open();
    await click(await recover());
    await linked("chat-2", startedIn[0]);
  });

  it("#7263: Recover finds a cut-off start after the worktree root changes", async () => {
    starting = "hangs";
    await open();
    await firstMessage();
    const [checkout] = startedIn;
    await quit();
    checkouts = path.join(dir, "new-checkouts");
    fs.mkdirSync(checkouts);
    starting = "answers";
    await open();
    await click(await recover());
    await linked("chat-2", checkout);
  });

  it("#7263: Recover offers to run the selected setup once", async () => {
    withSetup = true;
    starting = "hangs";
    await open();
    const environment = await vi.waitFor(() => {
      const select = host.querySelector<HTMLSelectElement>('select[aria-label="Local environment"]');
      expect(select?.options.length).toBe(2);
      return select!;
    });
    await act(async () => {
      environment.value = setupFile;
      environment.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await firstMessage();
    const [checkout] = startedIn;
    const output = path.join(checkout, "setup.log");
    await quit();

    starting = "answers";
    await open();
    await click(await recover());
    await linked("chat-2", checkout);
    expect(fs.existsSync(output)).toBe(false);
    const setup = await vi.waitFor(() => {
      const button = [...host.querySelectorAll("button")].find((item) => item.textContent?.includes("Run setup"));
      expect(button, "a Run setup action after recovery").toBeTruthy();
      return button!;
    }, { timeout: 5_000 });
    expect(host.textContent).toContain("Setup has not run");
    await click(setup);
    await vi.waitFor(() => expect(fs.readFileSync(output, "utf8").trim()).toBe("setup"));
    await vi.waitFor(() => expect(host.textContent).not.toContain("Run setup"));
    await quit();
    const scans = sent.filter(({ type }) => type === "worktree/starts").length;
    await open();
    await vi.waitFor(() => expect(sent.filter(({ type }) => type === "worktree/starts").length).toBeGreaterThan(scans));
    await settled();
    expect(sent.filter(({ type }) => type === "task/run")).toHaveLength(1);
    expect(host.textContent).not.toContain("Run setup");
    expect(fs.readFileSync(output, "utf8").trim()).toBe("setup");
  });

  it("#6463: a quit after the chat is made restores its link at the next start", async () => {
    heldBack = "worktree/bind";
    await open();
    await firstMessage();
    await vi.waitFor(() => expect(sent.some((message) => message.type === "worktree/bind")).toBe(true));
    await quit();
    expect(links()).toEqual({});
    heldBack = null;
    await open();
    await linked("chat-1", startedIn[0]);
    expect(startedIn).toHaveLength(1);
    expect(host.textContent).not.toContain("Recover");
  });

  it("#6463: a checkout given to a chat the server no longer has is recovered with a new chat", async () => {
    heldBack = "prefs/write";
    await open();
    await firstMessage();
    await vi.waitFor(async () => expect(await owner(startedIn[0])).toBe("chat-1"), { timeout: 5_000 });
    await quit();
    heldBack = null;
    chats = [];
    await open();
    await click(await recover());
    await linked("chat-2", startedIn[0]);
  });

  it("#6463: a rejected recovery bind does not save a link", async () => {
    const checkout = await interruptedCheckout();
    chats = [{ id: "original", cwd: checkout }];
    await open(async (root) => {
      if (root === checkout && !await owner(root)) await bindThread(root, "winner");
    });
    await vi.waitFor(() => expect(host.textContent).toContain("already belongs to thread winner"));
    await settled();
    expect(await owner(checkout)).toBe("winner");
    expect(links()).toEqual({});
  });

  it("#6463: recovery replaces a conflicting saved link with the on-disk owner's link", async () => {
    const checkout = await interruptedCheckout();
    await bindThread(checkout, "winner");
    chats = [{ id: "stale", cwd: checkout }, { id: "winner", cwd: checkout }];
    prefsStore.write({ worktreeThreads: {
      stale: { checkout, cwd: checkout, source: repo, sourceCwd: repo, location: "worktree", snapshot: null },
    } });
    await open();
    await linked("winner", checkout);
    expect(links()).not.toHaveProperty("stale");
  });

  it("#6463: automatic recovery reserves the checkout before binding it", async () => {
    const checkout = await interruptedCheckout();
    chats = [{ id: "original", cwd: checkout }];
    await open();
    await linked("original", checkout);
    const calls = sent.filter((message) => message.checkout === checkout);
    const bind = calls.findIndex((message) => message.type === "worktree/bind");
    const resume = calls.findIndex((message) => message.type === "worktree/start" && message.operation === "resume");
    expect(resume).toBeGreaterThanOrEqual(0);
    expect(resume).toBeLessThan(bind);
  });

  it("#6463: a start that ends well leaves nothing to recover", async () => {
    await open();
    await firstMessage();
    await linked("chat-1", startedIn[0]);
    await vi.waitFor(() => expect(fs.readdirSync(path.dirname(startedIn[0]))).toEqual(["project"]));
    await quit();
    await open();
    expect(host.textContent).not.toContain("Recover");
  });
});
