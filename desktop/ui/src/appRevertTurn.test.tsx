// @vitest-environment happy-dom
// "Revert the turn" in the review pane (tracker #3389), through the whole window: <App /> with a thread of two turns that
// each edited a file in a real repository, the review tab's Last turn, the button and its confirm. The main process's
// `git/*` messages are answered by the real git code (desktopMain.testkit.ts); the app-server is the part that is
// somewhere else, so it is a stand-in that records what it was asked (`thread/revert`).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import * as realGit from "../../electron/src/git";
import { installMain, settled, sent } from "./desktopMain.testkit";
import { LANGUAGE_KEY } from "./i18n";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-revert-home-"));
const saved = { HOME: process.env.HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };
beforeAll(() => {
  process.env.HOME = scratchHome;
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

let host: HTMLDivElement;
let root: Root;
let repo: string;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  repo = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-revert-")));
});
afterEach(async () => {
  act(() => root.unmount());
  await settled();
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
  vi.unstubAllGlobals();
  fs.rmSync(repo, { recursive: true, force: true });
});

const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));

describe("Revert the turn in the review pane", { timeout: 60_000 }, () => {
  async function showChangedTurn(inBrowser: boolean, chatRepo = false, locale: "ja" | null = null, how: {
    mirrored?: boolean;
    onRevert?: (request: Request, discardTurn: () => void) => unknown;
    onRead?: () => void;
  } = {}) {
    if (locale) localStorage.setItem(LANGUAGE_KEY, locale);
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha\n");
    fs.writeFileSync(path.join(repo, "b.txt"), "bravo\n");
    run(repo, "init", "-q");
    run(repo, "add", ".");
    run(repo, "commit", "-q", "-m", "first");
    // Turn one edits a.txt, turn two b.txt; the diffs are what git itself says each edit was.
    fs.writeFileSync(path.join(repo, "a.txt"), "alpha, edited in turn one\n");
    const turnOneDiff = run(repo, "diff");
    run(repo, "add", "a.txt");
    fs.writeFileSync(path.join(repo, "b.txt"), "bravo, edited in turn two\n");
    const turnTwoDiff = run(repo, "diff");
    run(repo, "reset", "-q");
    const done = (id: string) => ({ id, items: [], status: "completed", error: null });
    const thread = { id: "thread-1", preview: "edit", cwd: repo, createdAt: 1, updatedAt: 1, name: "edit", turns: [done("turn-1"), done("turn-2")], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" };
    const requests: Request[] = [];
    const answers: Record<string, unknown> = {
      "thread/list": { data: [thread], nextCursor: null }, "thread/resume": { thread }, "thread/read": { thread }, "thread/revert": {}, "permissionProfile/list": { data: [] },
      "model/list": { data: [] }, "config/read": { config: { features: { desktop_languages: locale !== null } } }, "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
    };
    installMain(null, async (message) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "work/target") return { cwd: repo, thread: "thread-1" };
      // Window "1" holds the thread's composer; this one, "2", mirrors it.
      if (how.mirrored && (message.type === "window/state" || message.type === "window/showing")) return { self: "2", owners: { "thread-1": "1" }, fallback: "1" };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (request.method === "thread/read") how.onRead?.();
        const refusal = request.method === "thread/revert"
          ? how.onRevert?.(request, () => { thread.turns = thread.turns.slice(0, thread.turns.findIndex((turn) => turn.id === request.params.beforeTurnId)); })
          : undefined;
        queueMicrotask(() => say(refusal ? { id: request.id, error: refusal } : { id: request.id, result: answers[request.method] ?? {} }));
        return undefined;
      }
      return null;
    });
    if (inBrowser) {
      delete window.ragonWindowType;
      vi.stubGlobal("fetch", async (url: string) => String(url).endsWith("/ragon/v1/setup")
        ? Response.json({ accounts: false, local: true })
        : new Response("{}", { status: 404 }));
    }
    window.location.hash = "#work";
    vi.resetModules();
    if (chatRepo) {
      const { chatRepos } = await import("./repos");
      await chatRepos(async () => Response.json({
        thread: "thread-1", cwd: repo, branch: "main", read_only: false,
      })).open("team/tool", "chat");
    }
    const { App } = await import("./App");
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/resume"));
    await act(async () => {
      say({ method: "turn/diff/updated", params: { threadId: "thread-1", turnId: "turn-1", diff: turnOneDiff } });
      say({ method: "turn/diff/updated", params: { threadId: "thread-1", turnId: "turn-2", diff: turnTwoDiff } });
    });
    return requests;
  }

  async function revertLastTurn(locale: "ja" | null = null) {
    const requests = await showChangedTurn(false, false, locale);
    const review = await vi.waitFor(() => {
      const button = host.querySelector<HTMLButtonElement>(`button.bar-action[aria-label="${locale ? "レビュー" : "Review"}"]`);
      expect(button).not.toBeNull();
      return button!;
    });
    await act(async () => review.click());
    const lastTurn = await vi.waitFor(() => {
      const button = [...host.querySelectorAll<HTMLButtonElement>(".review-scopes button, button")].find((entry) => entry.textContent === "Last turn");
      expect(button).toBeDefined();
      return button!;
    });
    await act(async () => lastTurn.click());
    const confirm = vi.fn(() => true);
    window.confirm = confirm;
    const revert = await vi.waitFor(() => {
      const button = [...host.querySelectorAll<HTMLButtonElement>("button")].find((entry) => entry.textContent === "Revert the turn");
      expect(button).toBeDefined();
      return button!;
    });
    await act(async () => revert.click());
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/revert"), { timeout: 15_000 });
    expect(confirm).toHaveBeenCalledOnce();
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo\n");
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha, edited in turn one\n");
    expect(requests.find((request) => request.method === "thread/revert")!.params).toEqual({ threadId: "thread-1", beforeTurnId: "turn-2" });
    expect(sent.filter((message) => message.type === "git/apply").map((message) => message.reverse)).toEqual([true]);
    return confirm;
  }

  it("undoes the last turn's file changes on disk, keeps the earlier turn's, and tells the server to drop the turn (#3389)", async () => {
    await revertLastTurn();
  });

  it("undo confirmation follows the selected Desktop language (bug #5874)", async () => {
    const confirm = await revertLastTurn("ja");
    expect(confirm).toHaveBeenCalledWith(
      "このターンをチャットから削除しますか？ このターンで行ったファイルの変更を元に戻します。 会話を復元することはできません。",
    );
  });

  it.each([false, true])("browser Git projects do not promise unsupported file undo (checkout: %s, bug #5873)", async (chatRepo) => {
    const requests = await showChangedTurn(true, chatRepo);
    const confirm = vi.fn(() => true);
    window.confirm = confirm;
    const revert = host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]');
    expect(revert).not.toBeNull();
    await act(async () => revert!.click());
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo, edited in turn two\n");
    expect(requests.map((request) => request.method)).not.toContain("thread/revert");
    expect(confirm).not.toHaveBeenCalled();
    expect(host.textContent).toContain("Undoing a turn's file changes is unavailable in the browser.");
  });

  it("leaves the worktree unchanged when another window owns the composer (bug #6335)", async () => {
    // What the desktop's router answers a mirror's thread/revert.
    const requests = await showChangedTurn(false, false, null, { mirrored: true, onRevert: () => ({ code: -32600, message: "the composer of this thread is in another window: thread/revert is sent from there" }) });
    await vi.waitFor(() => expect(host.querySelector(".composer-mirror")).not.toBeNull());
    window.confirm = () => true;
    const revert = host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]');
    if (revert) {
      await act(async () => revert.click());
      await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/revert"), { timeout: 15_000 });
    }
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo, edited in turn two\n");
    expect(revert).toBeNull();
    await act(async () => host.querySelector<HTMLButtonElement>('button.bar-action[aria-label="Review"]')!.click());
    const lastTurn = await vi.waitFor(() => {
      const button = [...host.querySelectorAll<HTMLButtonElement>(".review-scopes button")].find((entry) => entry.textContent === "Last turn");
      expect(button).toBeDefined();
      return button!;
    });
    await act(async () => lastTurn.click());
    expect([...host.querySelectorAll("button")].map((button) => button.textContent)).not.toContain("Revert the turn");
  });

  it("puts the files back when the server refuses to drop the turn, keeping later edits (bug #6335)", async () => {
    const requests = await showChangedTurn(false, false, null, { onRevert: () => {
      // An edit made between the two steps.
      fs.writeFileSync(path.join(repo, "a.txt"), "edited meanwhile\n");
      return { code: -32000, message: "history cannot be changed now" };
    } });
    window.confirm = () => true;
    await act(async () => host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]')!.click());
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/revert"), { timeout: 15_000 });
    await vi.waitFor(() => expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo, edited in turn two\n"), { timeout: 5_000 });
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("edited meanwhile\n");
    await vi.waitFor(() => expect(host.textContent).toContain("history cannot be changed now"));
  });

  it("does not write over an edit of the reverted file made before the refusal, and says so (bug #6335)", async () => {
    await showChangedTurn(false, false, null, { onRevert: () => {
      fs.writeFileSync(path.join(repo, "b.txt"), "bravo, edited meanwhile\n");
      return { code: -32000, message: "history cannot be changed now" };
    } });
    window.confirm = () => true;
    await act(async () => host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]')!.click());
    await vi.waitFor(() => expect(host.textContent).toContain("could not be put back"), { timeout: 15_000 });
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo, edited meanwhile\n");
  });

  it.each([false, true])("reconciles a lost Revert answer (turn removed: %s, bug #6335)", async (removed) => {
    const requests = await showChangedTurn(false, false, null, { onRevert: (_request, discardTurn) => {
      if (removed) discardTurn();
      throw new Error("lost history answer");
    } });
    window.confirm = () => true;
    await act(async () => host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]')!.click());
    await vi.waitFor(() => {
      const revert = requests.findIndex((request) => request.method === "thread/revert");
      expect(revert).toBeGreaterThan(-1);
      expect(requests.slice(revert + 1).map((request) => request.method)).toContain("thread/read");
      expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe(
        removed ? "bravo\n" : "bravo, edited in turn two\n",
      );
      if (removed) expect((host.textContent ?? "")).not.toContain("lost history answer");
    });
    expect(sent.filter((message) => message.type === "git/apply").map((message) => message.reverse)).toEqual(
      removed ? [true] : [true, undefined],
    );
  });

  it.each([false, true])("retries Revert without reversing the patch twice (read unavailable: %s, bug #6335)", async (unavailable) => {
    let attempts = 0;
    const requests = await showChangedTurn(false, false, null, {
      onRead: () => {
        if (unavailable && attempts === 1 && requests.filter((request) => request.method === "thread/read").length === 1) {
          throw new Error("history unavailable");
        }
      },
      onRevert: (_request, discardTurn) => {
        if (++attempts === 1) {
          if (unavailable) throw new Error("lost history answer");
          fs.writeFileSync(path.join(repo, "b.txt"), "bravo, edited meanwhile\n");
          return { code: -32000, message: "history cannot be changed now" };
        }
        discardTurn();
      },
    });
    window.confirm = () => true;
    const clickRevert = () => {
      const buttons = host.querySelectorAll<HTMLButtonElement>('button[title="Undo this turn and what it changed"]');
      expect(buttons.length).toBeGreaterThan(0);
      buttons[buttons.length - 1].click();
    };
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(host.textContent).toContain(unavailable ? "lost history answer" : "could not be put back"));
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(attempts).toBe(2));
    expect(sent.filter((message) => message.type === "git/apply" && message.reverse)).toHaveLength(1);
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe(unavailable ? "bravo\n" : "bravo, edited meanwhile\n");
  });

  it("can revert an earlier turn after reconnect removes the pending turn (bug #6335)", async () => {
    let disconnected = false;
    const requests = await showChangedTurn(false, false, null, {
      onRead: () => { if (disconnected) throw new Error("history unavailable"); },
      onRevert: (request, discardTurn) => {
        discardTurn();
        if (request.params.beforeTurnId === "turn-2") {
          disconnected = true;
          throw new Error("lost history answer");
        }
      },
    });
    window.confirm = () => true;
    const clickRevert = () => host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]')!.click();
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(host.textContent).toContain("lost history answer"));

    disconnected = false;
    await act(async () => {
      for (const type of ["systemError", "idle"]) {
        say({ method: "thread/status/changed", params: { threadId: "thread-1", status: { type } } });
      }
    });
    await vi.waitFor(() => expect(requests.filter(({ method }) => method === "thread/read")).toHaveLength(2), { timeout: 5000 });
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(requests.filter(({ method }) => method === "thread/revert").map(({ params }) => params.beforeTurnId)).toEqual(["turn-2", "turn-1"]));
    expect(fs.readFileSync(path.join(repo, "a.txt"), "utf8")).toBe("alpha\n");
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo\n");
  });

  it("can revert a newer turn after a conflicting put-back (bug #6335)", async () => {
    const requests = await showChangedTurn(false, false, null, {
      onRevert: (request) => {
        if (request.params.beforeTurnId === "turn-2") {
          fs.writeFileSync(path.join(repo, "b.txt"), "bravo, edited meanwhile\n");
          return { code: -32000, message: "history cannot be changed now" };
        }
      },
    });
    window.confirm = () => true;
    const clickRevert = () => host.querySelector<HTMLButtonElement>('button[title="Undo this turn and what it changed"]')!.click();
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(host.textContent).toContain("could not be put back"));

    await act(async () => {
      const turn = { id: "turn-3", items: [], status: "inProgress", error: null };
      say({ method: "turn/started", params: { threadId: "thread-1", turn } });
      say({ method: "turn/completed", params: { threadId: "thread-1", turn: { ...turn, status: "completed" } } });
    });
    await act(async () => clickRevert());
    await vi.waitFor(() => expect(requests.filter(({ method }) => method === "thread/revert").map(({ params }) => params.beforeTurnId)).toEqual(["turn-2", "turn-3"]));
    expect(fs.readFileSync(path.join(repo, "b.txt"), "utf8")).toBe("bravo, edited meanwhile\n");
    expect(sent.filter((message) => message.type === "git/apply").map((message) => message.reverse)).toEqual([true, undefined]);
  });

  it("shell_edit_does_not_reuse_prior_patch (#6446)", async () => {
    await showChangedTurn(false);
    await act(async () => host.querySelector<HTMLButtonElement>('button.bar-action[aria-label="Review"]')!.click());
    const lastTurn = await vi.waitFor(() => {
      const button = [...host.querySelectorAll<HTMLButtonElement>(".review-scopes button")].find((entry) => entry.textContent === "Last turn");
      expect(button).toBeDefined();
      return button!;
    });
    await act(async () => lastTurn.click());
    expect(host.querySelector(".review-file .file-name")?.textContent).toBe("b.txt");

    fs.writeFileSync(path.join(repo, "a.txt"), "changed by a shell command\n");
    expect(run(repo, "diff", "--", "a.txt")).toContain("+changed by a shell command");
    const shell = { id: "shell", type: "commandExecution", command: "edit a.txt", status: "completed", exitCode: 0 };
    await act(async () => {
      const turn = { id: "turn-3", items: [], status: "inProgress", error: null };
      say({ method: "turn/started", params: { threadId: "thread-1", turn } });
      say({ method: "item/completed", params: { threadId: "thread-1", turnId: turn.id, item: shell } });
      say({ method: "turn/completed", params: { threadId: "thread-1", turn: { ...turn, status: "completed" } } });
    });
    expect({
      files: [...host.querySelectorAll(".review-file .file-name")].map((element) => element.textContent),
      explanation: host.querySelector(".review-empty p")?.textContent,
    }).toEqual({ files: [], explanation: "The last turn ran commands whose file changes are unavailable." });
  });

  it("browser checkout Review does not offer a desktop editor action (bug #5873)", async () => {
    await showChangedTurn(true, true);
    await act(async () => host.querySelector<HTMLButtonElement>('button.bar-action[aria-label^="Review"]')!.click());
    const lastTurn = await vi.waitFor(() => {
      const button = [...host.querySelectorAll<HTMLButtonElement>(".review-scopes button")].find((entry) => entry.textContent === "Last turn");
      expect(button).toBeDefined();
      return button!;
    });
    await act(async () => lastTurn.click());
    const name = host.querySelector<HTMLElement>(".review-file .file-name");
    expect(name?.textContent).toBe("b.txt");
    expect(name?.getAttribute("title")).toBe("b.txt");
  });
});
