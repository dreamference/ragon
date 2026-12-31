// @vitest-environment happy-dom
// Hand-off between a chat's local checkout and its managed worktree (tracker #6311): <App /> on a
// disposable Git repository with the real git and worktree handlers behind the window bridge.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import * as realGit from "../../electron/src/git";
import { fixtureGitArgs } from "../../electron/src/test-git";
import { installMain, settled, sent, type Sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-handoff-home-"));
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
  execFileSync("git", fixtureGitArgs(args), { cwd, encoding: "utf8", env: realGit.gitEnv() });

const titled = (host: HTMLElement, selector: string, title: string) =>
  [...host.querySelectorAll(selector)].find((element) => element.getAttribute("title") === title) ?? null;

type Request = { id: number; method: string; params: Record<string, unknown> };
type SavedLink = { checkout: string; cwd: string; source: string; sourceCwd: string; location: string; snapshot: string | null };

let host: HTMLDivElement;
let root: Root;
let dir: string;
let repo: string;
let checkouts: string;
let requests: Request[];
let storedPrefs: Record<string, unknown>;
let onTurnStart: ((params: Record<string, unknown>) => void) | null;
let firstMain: (message: Sent) => unknown;
let otherChat: boolean;

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: unknown) =>
    String(url).endsWith("/ragon/v1/setup")
      ? new Response(JSON.stringify({ accounts: false, local: true }))
      : new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-handoff-")));
  repo = path.join(dir, "project");
  checkouts = path.join(dir, "checkouts");
  fs.mkdirSync(repo);
  fs.mkdirSync(checkouts);
  run(repo, "init", "-q");
  fs.writeFileSync(path.join(repo, "a.txt"), "alpha\n");
  run(repo, "add", ".");
  run(repo, "commit", "-q", "-m", "first");
  requests = [];
  storedPrefs = { welcomed: true };
  onTurnStart = null;
  firstMain = () => undefined;
  otherChat = false;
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

const entries = () =>
  fs.readdirSync(checkouts).filter((name) => fs.existsSync(path.join(checkouts, name))).sort();

const grown = () =>
  entries()
    .flatMap((name) => fs.readdirSync(path.join(checkouts, name)).map((inner) => path.join(checkouts, name, inner)))
    .filter((entry) => fs.existsSync(path.join(entry, "a.txt")));

const linkedOf = (threadId: string): SavedLink | undefined =>
  (storedPrefs.worktreeThreads as Record<string, SavedLink> | undefined)?.[threadId];

async function open(): Promise<void> {
  let turnSeq = 0;
  const answers = (method: string, params: Record<string, unknown>): unknown => {
    switch (method) {
      case "thread/list":
        return { data: [thread("thread-0", repo), ...(otherChat ? [thread("thread-other", repo)] : [])], nextCursor: null };
      case "thread/read":
      case "thread/resume":
        return { thread: thread(String(params.threadId), repo) };
      case "project/list":
      case "permissionProfile/list":
      case "model/list":
      case "collaborationMode/list":
        return { data: [] };
      case "thread/start":
        return { thread: thread("thread-new", String(params.cwd)) };
      case "turn/start": {
        const turnId = `turn-${++turnSeq}`;
        onTurnStart?.(params);
        queueMicrotask(() => {
          say({
            method: "turn/completed",
            params: {
              threadId: String(params.threadId),
              turn: { id: turnId, items: [], status: "completed", error: null },
            },
          });
        });
        return { turn: { id: turnId, items: [], status: "inProgress", error: null } };
      }
      case "config/read":
        return {
          config: {
            desktop: {
              "git-worktree-root": checkouts,
              "worktree-keep-count": 4,
              "worktree-auto-cleanup-enabled": true,
              "ragon-worktree-mode": "local",
            },
          },
        };
      case "configRequirements/read":
        return { requirements: null };
      case "fs/readDirectory":
        return { entries: [] };
      default:
        return {};
    }
  };

  installMain(
    checkouts,
    async (message) => {
      if (message.type === "prefs/read") return { ...storedPrefs };
      if (message.type === "prefs/write") return Object.assign(storedPrefs, message.values);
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
    },
    (message) => firstMain(message),
  );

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

function typeText(textarea: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, value);
  textarea.setSelectionRange(value.length, value.length);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

async function openChat(id = "thread-0"): Promise<void> {
  const row = [...host.querySelectorAll(".project:not(.permanent) .thread-title, .project:not(.permanent) .thread")]
    .find((element) => element.textContent?.includes(id));
  await click(row, id);
  await vi.waitFor(() => {
    expect(host.querySelector(".worktree-header .chip.location")?.textContent).toContain("local");
  }, { timeout: 10_000 });
}

async function clickHandOffToWorktree(): Promise<void> {
  const trigger = await vi.waitFor(() => {
    const button = [...host.querySelectorAll(".worktree-header button")]
      .find((entry) => entry.textContent?.trim() === "Hand off");
    expect(button).toBeDefined();
    return button!;
  }, { timeout: 5000 });
  await click(trigger, "Hand off button");
  const item = await vi.waitFor(() => {
    const found = [...host.querySelectorAll('[role="menu"][aria-label="Hand off"] button[role="menuitem"]')]
      .find((button) => button.textContent?.includes("worktree"));
    expect(found).toBeDefined();
    return found!;
  });
  await click(item, "To a new worktree");
}

async function submitComposer(value: string): Promise<HTMLTextAreaElement> {
  const area = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    return found!;
  });
  await act(async () => typeText(area, value));
  await click(host.querySelector('.composer button[aria-label="Send"]'), "Send");
  return area;
}

describe("worktree hand-off", { timeout: 60_000 }, () => {
  it("hands pending local edits off to a new worktree and links the chat there", async () => {
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha\npending\n");
    fs.writeFileSync(path.join(repo, "note.txt"), "draft\n");

    await open();
    await openChat();
    await clickHandOffToWorktree();

    await vi.waitFor(() => expect(linkedOf("thread-0")?.location).toBe("worktree"), { timeout: 15_000 });
    await settled();

    expect(grown()).toHaveLength(1);
    const linked = linkedOf("thread-0")!.checkout;
    expect(fs.readFileSync(path.join(linked, "a.txt"), "utf8")).toBe("alpha\npending\n");
    expect(fs.readFileSync(path.join(linked, "note.txt"), "utf8")).toBe("draft\n");
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha\npending\n");
    expect(fs.readFileSync(path.join(repo, "note.txt"), "utf8")).toBe("draft\n");
    expect(host.textContent).toContain(linked);
    expect(host.textContent).toContain(repo);
    expect(host.textContent).not.toContain("Remove previous worktree");
  });

  it("overlapping hand-offs create one move and keep pending edits in the chat's checkout (bug #6311)", async () => {
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha\npending\n");
    fs.writeFileSync(path.join(repo, "note.txt"), "draft\n");

    let releaseCreates = () => {};
    const holdCreates = new Promise<void>((resolve) => {
      releaseCreates = resolve;
    });
    let releaseSecondHandoff = () => {};
    const holdSecondHandoff = new Promise<void>((resolve) => {
      releaseSecondHandoff = resolve;
    });
    let handoffCount = 0;

    firstMain = async (message) => {
      if (message.type === "worktree/handoff") {
        await holdCreates;
      }
      if (message.type === "worktree/handoff") {
        handoffCount += 1;
        if (handoffCount === 2) await holdSecondHandoff;
      }
      return undefined;
    };

    await open();
    await openChat();

    // Trigger two moves to a worktree across both user entry points before the first create finishes.
    await clickHandOffToWorktree();
    await submitComposer("/worktree");

    releaseCreates();
    // Wait until the first move has snapshotted and cleaned the local checkout (or settled if the second was refused).
    await vi.waitFor(() => {
      const preserved = fs.readFileSync(path.join(repo, "a.txt"), "utf8") === "alpha\npending\n";
      expect(preserved && (handoffCount >= 2 || linkedOf("thread-0")?.location === "worktree")).toBe(true);
    }, { timeout: 15_000 });

    releaseSecondHandoff();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    await settled();

    const linked = linkedOf("thread-0");
    expect(grown()).toHaveLength(1);
    expect(linked?.location).toBe("worktree");
    expect(fs.readFileSync(path.join(linked!.checkout, "a.txt"), "utf8")).toBe("alpha\npending\n");
    expect(fs.readFileSync(path.join(linked!.checkout, "note.txt"), "utf8")).toBe("draft\n");
  });

  it("holds Send from a second chat in the same checkout during a move (#6311)", async () => {
    otherChat = true;
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    firstMain = async (message) => {
      if (message.type === "worktree/handoff") await held;
      return undefined;
    };
    await open();
    await openChat();
    await clickHandOffToWorktree();
    try {
      await vi.waitFor(() => expect(sent.some((message) => message.type === "worktree/handoff")).toBe(true));
      await openChat("thread-other");
      const draft = await submitComposer("second chat would edit the source");
      await vi.waitFor(() => expect(host.textContent).toContain("being handed off"), { timeout: 1000 });
      expect(draft.value).toBe("second chat would edit the source");
      expect(requests.some((request) => request.method === "turn/start")).toBe(false);
    } finally {
      release();
    }
    await vi.waitFor(() => expect(linkedOf("thread-0")?.location).toBe("worktree"), { timeout: 10_000 });
  });

  it("holds a composer command chosen in another chat in the same checkout (#6311)", async () => {
    otherChat = true;
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    firstMain = async (message) => {
      if (message.type === "worktree/handoff") await held;
      return undefined;
    };
    await open();
    await openChat();
    await clickHandOffToWorktree();
    try {
      await vi.waitFor(() => expect(sent.some((message) => message.type === "worktree/handoff")).toBe(true));
      await openChat("thread-other");
      const area = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
      await act(async () => typeText(area, "/init"));
      const option = await vi.waitFor(() => {
        const entry = host.querySelector('[aria-label="Commands"] [role="option"]');
        expect(entry?.textContent).toContain("/init");
        return entry!;
      });
      await act(async () => option.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })));
      await vi.waitFor(() => expect(host.textContent).toContain("being handed off"), { timeout: 1000 });
      expect(area.value).toBe("/init");
      expect(requests.some((request) => request.method === "turn/start")).toBe(false);
    } finally {
      release();
    }
  });

  it("holds the first Send from a new local chat during a move in its checkout (#6311)", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    firstMain = async (message) => {
      if (message.type === "worktree/handoff") await held;
      return undefined;
    };
    await open();
    await openChat();
    await clickHandOffToWorktree();
    try {
      await vi.waitFor(() => expect(sent.some((message) => message.type === "worktree/handoff")).toBe(true));
      await click(titled(host, ".project h2", repo), "the project folder");
      const draft = await submitComposer("start work in the source");
      await vi.waitFor(() => expect(host.textContent).toContain("being handed off"), { timeout: 1000 });
      expect(draft.value).toBe("start work in the source");
      expect(requests.some((request) => request.method === "thread/start")).toBe(false);
    } finally {
      release();
    }
  });

  it("holds a move until the new chat's first turn has been submitted (#6311)", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    firstMain = async (message) => {
      if (message.type === "work/send" && (message.message as Request).method === "turn/start") await held;
      return undefined;
    };
    await open();
    await click(titled(host, ".project h2", repo), "the project folder");
    await submitComposer("start a chat");
    try {
      await vi.waitFor(() => expect(sent.some((message) => message.type === "work/send"
        && (message.message as Request).method === "turn/start")).toBe(true));
      await clickHandOffToWorktree();
      await vi.waitFor(() => expect(host.textContent).toContain("Stop the turn before handing the chat off."), { timeout: 1500 });
      expect(grown()).toEqual([]);
    } finally {
      release();
    }
  });

  it.each(["archive", "delete"])("holds %s while the chat's move is in progress (#6311)", async (action) => {
    let release = () => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    firstMain = async (message) => {
      if (message.type === "worktree/handoff") await held;
      return undefined;
    };
    await open();
    await openChat();
    await clickHandOffToWorktree();
    try {
      await vi.waitFor(() => expect(sent.some((message) => message.type === "worktree/handoff")).toBe(true));
      const row = host.querySelector('[data-thread-id="thread-0"]')!;
      if (action === "archive") {
        await click(row.querySelector('[aria-label="Archive"]'), "Archive");
      } else {
        vi.stubGlobal("confirm", () => true);
        await act(async () => row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true })));
        await click(row.querySelector(".danger-item"), "Delete for good");
      }
      await vi.waitFor(() => expect(host.textContent).toContain("being handed off"), { timeout: 1000 });
      expect(requests.some((request) => request.method === `thread/${action}`)).toBe(false);
    } finally {
      release();
      vi.stubGlobal("confirm", undefined);
    }
  });

  it("a refused first handoff creates no registered worktree (#6440, #6311)", async () => {
    fs.writeFileSync(path.join(repo, ".git", "MERGE_HEAD"), run(repo, "rev-parse", "HEAD"));
    const before = run(repo, "worktree", "list", "--porcelain");
    await open();
    await openChat();
    await clickHandOffToWorktree();
    await vi.waitFor(() => expect(host.textContent).toContain("Finish or abort the merge"));
    expect(run(repo, "worktree", "list", "--porcelain")).toBe(before);
    expect(linkedOf("thread-0")).toBeUndefined();
  });

  it("keeps Send in its original checkout when publishing fails (#6311)", async () => {
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha\npending\n");
    firstMain = message => {
      if (message.type === "prefs/write" && "worktreeThreads" in (message.values as object)) throw Error("Cannot save the copied location");
    };
    await open();
    await openChat();
    const before = run(repo, "worktree", "list", "--porcelain");
    await clickHandOffToWorktree();
    await vi.waitFor(() => expect(host.textContent).toContain("Cannot save the copied location"));
    expect(run(repo, "worktree", "list", "--porcelain")).toBe(before);
    await submitComposer("work after the refusal");
    await vi.waitFor(() => {
      const turn = requests.find(request => request.method === "turn/start");
      expect(turn).toBeDefined();
      expect(turn!.params.cwd ?? repo).toBe(repo);
    });
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha\npending\n");
  });

  it("shows both paths and removes an old worktree only after a click (#6463)", async () => {
    fs.writeFileSync(path.join(repo, ".gitignore"), "*.ignored\n");
    run(repo, "add", ".gitignore");
    run(repo, "commit", "-qm", "ignore private files");
    await open();
    await openChat();
    await clickHandOffToWorktree();
    await vi.waitFor(() => expect(linkedOf("thread-0")?.location).toBe("worktree"), { timeout: 15_000 });
    const checkout = linkedOf("thread-0")!.checkout;
    fs.writeFileSync(path.join(checkout, "private.ignored"), "previous side");
    fs.writeFileSync(path.join(checkout, "draft"), "keep");
    await submitComposer("/local");
    await vi.waitFor(() => expect(linkedOf("thread-0")?.location).toBe("local"), { timeout: 15_000 });
    expect(fs.readFileSync(path.join(repo, "draft"), "utf8")).toBe("keep");
    expect(host.textContent).toContain(checkout);
    expect(host.textContent).toContain(repo);
    expect(fs.existsSync(checkout)).toBe(true);
    expect(host.textContent).toContain("Ignored files left behind: 1");
    const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
    vi.stubGlobal("confirm", confirm);
    await click([...host.querySelectorAll("button")].find(b => b.textContent?.trim() === "Remove previous worktree"));
    await vi.waitFor(() => expect(confirm).toHaveBeenCalledWith("Remove this worktree and delete 1 ignored files?"), { timeout: 15_000 });
    expect(fs.readFileSync(path.join(checkout, "private.ignored"), "utf8")).toBe("previous side");
    await click([...host.querySelectorAll("button")].find(b => b.textContent?.trim() === "Remove previous worktree"));
    await vi.waitFor(() => expect(fs.existsSync(checkout)).toBe(false), { timeout: 15_000 });
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(fs.readFileSync(path.join(repo, "draft"), "utf8")).toBe("keep");
  });

  it("sending during a hand-off does not write into the old checkout or lose the edit (bug #6311)", async () => {
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha\npending\n");

    const realGitBinary = realGit.gitProgram();
    expect(realGitBinary).toBeTruthy();

    const binDir = path.join(dir, "bin");
    fs.mkdirSync(binDir);
    const snapshotReady = path.join(dir, "snapshot-ready");
    const holdAfterSnapshot = path.join(dir, "hold-after-snapshot");
    fs.writeFileSync(holdAfterSnapshot, "hold");

    const wrapperJs = path.join(binDir, "git-wrap.mjs");
    fs.writeFileSync(
      wrapperJs,
      [
        'import { spawnSync } from "node:child_process";',
        'import fs from "node:fs";',
        `const realGit = ${JSON.stringify(realGitBinary)};`,
        `const ready = ${JSON.stringify(snapshotReady)};`,
        `const hold = ${JSON.stringify(holdAfterSnapshot)};`,
        "const args = process.argv.slice(2);",
        'const result = spawnSync(realGit, args, { stdio: "inherit" });',
        'if (result.status === 0 && args.includes("update-index") && args.includes("--index-info")) {',
        '  fs.writeFileSync(ready, "1");',
        "  const deadline = Date.now() + 5000;",
        "  const sleeper = new Int32Array(new SharedArrayBuffer(4));",
        "  while (fs.existsSync(hold) && Date.now() < deadline) Atomics.wait(sleeper, 0, 0, 10);",
        "}",
        "process.exit(result.status ?? 1);",
      ].join("\n"),
    );

    if (process.platform === "win32") {
      fs.writeFileSync(path.join(binDir, "git.cmd"), `@"${process.execPath}" "${wrapperJs}" %*\r\n`);
    } else {
      const gitSh = path.join(binDir, "git");
      fs.writeFileSync(gitSh, `#!${process.execPath}\nimport(${JSON.stringify(wrapperJs)});\n`, { mode: 0o755 });
    }

    onTurnStart = (params) => {
      const targetDir = typeof params.cwd === "string" && params.cwd ? params.cwd : repo;
      fs.writeFileSync(path.join(targetDir, "turn.txt"), "from turn\n");
    };

    const previousPath = process.env.PATH;
    process.env.PATH = `${binDir}${path.delimiter}${previousPath ?? ""}`;
    try {
      await open();
      await openChat();

      await clickHandOffToWorktree();
      await vi.waitFor(() => expect(fs.existsSync(snapshotReady)).toBe(true), { timeout: 15_000 });

      // Send a turn while the move is paused after taking its nonempty snapshot.
      const area = await submitComposer("edit during handoff");
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 60));
      });

      // Allow the move to finish applying the snapshot and cleaning the source checkout.
      fs.rmSync(holdAfterSnapshot, { force: true });
      await vi.waitFor(() => expect(linkedOf("thread-0")?.location).toBe("worktree"), { timeout: 15_000 });
      await settled();

      // If Send was visibly held/refused during the move rather than auto-deferred, sending works normally now.
      if (area.value.trim() === "edit during handoff") {
        const sendButton = host.querySelector('.composer button[aria-label="Send"]');
        if (sendButton) await click(sendButton, "Send after handoff");
      }

      await vi.waitFor(() => expect(requests.some((request) => request.method === "turn/start")).toBe(true), { timeout: 10_000 });

      const finalCheckout = linkedOf("thread-0")!.checkout;
      expect(fs.readFileSync(path.join(finalCheckout, "a.txt"), "utf8")).toBe("alpha\npending\n");
      expect(
        fs.existsSync(path.join(finalCheckout, "turn.txt")),
        "edit made by a turn sent during hand-off must land in the destination checkout and not be wiped by source cleanup",
      ).toBe(true);
      expect(fs.existsSync(path.join(repo, "turn.txt"))).toBe(false);
    } finally {
      fs.rmSync(holdAfterSnapshot, { force: true });
      process.env.PATH = previousPath;
    }
  });
});
