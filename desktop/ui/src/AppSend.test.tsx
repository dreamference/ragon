// @vitest-environment happy-dom
// The whole window (tracker #262): <App /> against a fake desktop bridge, one message typed into the
// composer and sent, and the app-server requests that must leave the window for it.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
/** A message the window sends its own main process (bridge.ts `send`). */
type Sent = { type: string; message?: Request; cwd?: string; root?: string; values?: Record<string, unknown> };

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

/** The main process and, behind `work/send`, the app-server: it answers every request it reads. */
function fakeBridge({ stallFirstInitialize = false } = {}) {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (stallFirstInitialize && request.method === "initialize" && requests.length === 1) return undefined;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: answers[request.method] ?? {} } },
        })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return requests;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "";
  // The window also asks its origin for things a desktop app serves itself; none of them matter here.
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("App", () => {
  it("still says why a silent model node's turn was stopped, and how to go on, after the page is reloaded", async () => {
    const stopped = "The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume thread-1";
    const turn = (status: string) => ({ id: "turn-1", items: [], status, error: null });
    let status = "inProgress";
    window.location.hash = "#work";
    const open = async () => {
      const requests = fakeBridge();
      const bridge = window.electronBridge!;
      const answer = bridge.sendMessageFromView;
      bridge.sendMessageFromView = async (sent) => {
        const message = sent as { type: string; message?: Request };
        if (message.type === "work/target") return { cwd: null, thread: "thread-1" };
        const request = message.message;
        if (message.type !== "work/send" || request?.method !== "thread/resume") return answer(sent);
        // What the server knows of the turn: that it was interrupted, not why.
        queueMicrotask(() => say({ id: request.id, result: { thread: { ...THREAD, turns: [turn(status)] } } }));
        return undefined;
      };
      await act(async () => root.render(<App />));
      await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
      await vi.waitFor(() => expect(host.querySelector(`.turn-${status}`)).not.toBeNull());
    };
    const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));

    await open();
    await act(async () => {
      say({ method: "warning", params: { threadId: "thread-1", message: stopped } });
      say({ method: "turn/completed", params: { threadId: "thread-1", turn: turn("interrupted") } });
    });
    expect(host.querySelector(".turn-interrupted")?.textContent).toContain(stopped);

    status = "interrupted";
    act(() => root.unmount());
    root = createRoot(host);
    await open();
    expect(host.querySelector(".turn-interrupted")?.textContent).toContain(stopped);
    expect(host.querySelector(".turn-interrupted")?.textContent).not.toContain("Stopped.");
  });

  it("shows a startup exit and initializes again when Start again is clicked", async () => {
    const requests = fakeBridge({ stallFirstInitialize: true });
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toEqual(["initialize"]));
    expect(host.querySelector(".composer")).toBeNull();

    await act(async () => {
      for (const [channel, payload] of [["work://stderr", "fixture startup failure"], ["work://exit", 1]]) {
        window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } }));
      }
    });
    expect(host.querySelector("h1")?.textContent).toBe("The agent's server stopped");
    expect(host.querySelector(".startup .log")?.textContent).toContain("fixture startup failure");

    const retry = host.querySelector<HTMLButtonElement>(".startup button.primary");
    expect(retry?.textContent).toBe("Start again");
    await act(async () => retry!.click());
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
    expect(requests.filter((request) => request.method === "initialize")).toHaveLength(2);
    expect(host.querySelector(".composer textarea")).not.toBeNull();
  });

  it("starts a thread and a turn for a message sent from the composer", async () => {
    const requests = fakeBridge();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("thread/list"));
    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => type(textarea, "what does this window send?"));
    expect(requests.filter((r) => r.method === "thread/start")).toEqual([]);

    const send = host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]');
    await act(async () => send!.click());

    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("turn/start"));
    const started = requests.filter((r) => r.method === "thread/start");
    expect(started).toHaveLength(1);
    expect(started[0].params.model).toBe("test-model");
    const turn = requests.find((r) => r.method === "turn/start")!;
    expect(turn.params.threadId).toBe("thread-1");
    expect(JSON.stringify(turn.params.input)).toContain("what does this window send?");
    expect(requests.indexOf(started[0])).toBeLessThan(requests.indexOf(turn));
  });

  it("hands the chat back to the local checkout when /local is typed and Enter is pressed (#3360)", async () => {
    const checkout = "/wt/project-thread-1";
    const source = "/scratch/project";
    const link = { checkout, cwd: checkout, source, sourceCwd: source, location: "worktree", snapshot: null };
    // The window's stored preferences: this chat works in its worktree.
    let stored: Record<string, unknown> = { welcomed: true, worktreeThreads: { "thread-1": link } };
    /** Everything the window asked its main process for, as it asked. */
    const asked: Sent[] = [];
    window.location.hash = "#work";
    const requests = fakeBridge();
    const bridge = window.electronBridge!;
    const answer = bridge.sendMessageFromView;
    bridge.sendMessageFromView = async (out) => {
      const message = out as Sent;
      asked.push(message);
      switch (message.type) {
        case "work/target": return { cwd: null, thread: "thread-1" };
        case "work/send": {
          const request = message.message;
          if (request?.method !== "thread/resume") return answer(out);
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, result: { thread: THREAD } } },
          })));
          return undefined;
        }
        case "prefs/read": return stored;
        case "prefs/write": stored = { ...stored, ...message.values }; return stored;
        // A git repository around whichever folder the chat works in, on `main`.
        case "git/repos": return [message.cwd];
        case "git/status": return { root: message.root, branch: "main", head: null, upstream: null, ahead: 0, behind: 0, files: [] };
        case "worktree/handoff": return { snapshot: null };
        default: return answer(out);
      }
    };
    await act(async () => root.render(<App />));
    const chip = () => host.querySelector(".worktree-header .chip.location");
    await vi.waitFor(() => expect(chip()?.textContent?.trim()).toBe("worktree · main"));

    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => {
      // As typing leaves the box: the words, the caret after them, then the change.
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "/local");
      textarea.setSelectionRange(6, 6);
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(Array.from(host.querySelectorAll(".completions .completion-label"), (label) => label.textContent)).toEqual(["/local"]);
    await act(async () => textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })));

    await vi.waitFor(() => expect(chip()?.textContent?.trim()).toBe("local · main"));
    expect(chip()?.getAttribute("title")).toBe(source);
    expect(asked.filter((message) => message.type === "worktree/handoff")).toEqual([
      { type: "worktree/handoff", direction: "toLocal", worktree: checkout, local: source, root: null, thread: "thread-1" },
    ]);
    // The chat is remembered as a local one, so the next window opens it there.
    const saved = asked.filter((message) => message.type === "prefs/write")
      .map((message) => message.values?.worktreeThreads as Record<string, { location: string }> | undefined)
      .find((threads) => threads?.["thread-1"]?.location === "local");
    expect(saved?.["thread-1"]).toEqual({ ...link, location: "local" });
    expect(textarea.value).toBe("");
    // A command, not a message: nothing is asked of the agent.
    expect(requests.filter((r) => r.method === "turn/start" || r.method === "thread/start")).toEqual([]);
    expect(host.textContent).not.toContain("already works in the local checkout");
  });
});

/**
 * Settings and the worktree header, from what a person presses to what leaves the window (test gaps #3189, #3196,
 * #3204, #3212, #3407): the whole window on a Work chat in a project folder, against the same stand-ins. The stand-in
 * for the main process keeps the preferences as the app's are kept, found two editors, and records what it is asked to
 * open and which editor it started; asked for the chat's repository (`git`), it answers with one file changed.
 */
describe("Settings and the worktree header", () => {
  const FOLDER = "/scratch/project";
  const CHAT = {
    id: "thread-1", preview: "", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
    status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
  };
  const EDITORS = [{ id: "code", name: "VS Code", command: "/usr/bin/code" }, { id: "zed", name: "Zed", command: "/usr/bin/zedit" }];
  type Sent = { type: string; message?: unknown; values?: Record<string, unknown>; dir?: string; editor?: string | null; root?: string; scope?: string };
  /** The chat's change, as the main process reads it with git. */
  const DIFF = "diff --git a/retry.ts b/retry.ts\n--- a/retry.ts\n+++ b/retry.ts\n@@ -1,3 +1,4 @@\n export const retry = () => {\n+  wait(100);\n   return attempt();\n };\n";
  const SHA = "1a2b3c4";
  /** What the model answers a draft with. */
  const WRITTEN = "feat: retry with backoff\n\nWhy: the retries gave up at once.";

  function fakeDesktop(prefs: Record<string, unknown> = {}, git = false) {
    const requests: Request[] = [];
    const opened: Sent[] = [];
    const started: string[] = [];
    const stored: Record<string, unknown> = { welcomed: true, ...prefs };
    const answers: Record<string, unknown> = {
      "thread/start": { thread: CHAT },
      "thread/resume": { thread: CHAT },
      "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
      "thread/list": { data: [], nextCursor: null },
      "permissionProfile/list": { data: [] },
      "model/list": { data: [] },
      "config/read": { config: {} },
      "configRequirements/read": { requirements: null },
      "collaborationMode/list": { data: [] },
      "fs/readDirectory": { entries: [] },
      "pr/list": [],
    };
    const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
    window.location.hash = "#work";
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: async (message: Sent) => {
        if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (message.type === "work/target") return { cwd: FOLDER, thread: CHAT.id };
        if (message.type === "prefs/read") return { ...stored };
        if (message.type === "prefs/write") return Object.assign(stored, message.values);
        if (message.type === "editors/list") return EDITORS;
        if (message.type === "env/list") return { found: [], problems: [] };
        if (git && message.type === "git/repos") return [FOLDER];
        if (git && message.type === "git/status") {
          return { root: message.root, branch: "feature/retry", head: SHA, upstream: null, ahead: 1, behind: 0, files: [{ path: "retry.ts", staged: ".", unstaged: "M", from: null }] };
        }
        if (git && message.type === "git/log") return [{ sha: SHA, subject: "Retry with backoff", author: "Fixture", time: 1 }];
        if (git && message.type === "git/diff") return { scope: message.scope, diff: message.scope === "staged" ? "" : DIFF, against: message.scope === "branch" ? "main" : "HEAD" };
        if (message.type === "open/editor") {
          // As the main process does (main.ts, "open/editor"): the editor named by its id, else the first one found.
          started.push((EDITORS.find((entry) => entry.id === message.editor) ?? EDITORS[0]).command);
        }
        if (["open/editor", "open/terminal", "open/folder"].includes(message.type)) opened.push(message);
        if (message.type === "work/send") {
          const request = message.message as Request;
          if (request.id === undefined || !request.method) return undefined;
          requests.push(request);
          // A draft is asked in a throwaway chat; the model's answer comes with the turn's end.
          const draft = request.method === "thread/start" && (request.params as { ephemeral?: boolean }).ephemeral === true;
          queueMicrotask(() => {
            say({ id: request.id, result: draft ? { thread: { id: "draft" } } : answers[request.method] ?? {} });
            if (request.method === "turn/start" && request.params.threadId === "draft") {
              say({ method: "turn/completed", params: { threadId: "draft", turn: { id: "turn-draft", items: [{ type: "agentMessage", text: WRITTEN }], status: "completed", error: null } } });
            }
          });
          return undefined;
        }
        return null;
      },
    } as unknown as typeof window.electronBridge;
    return { requests, of: (method: string) => requests.filter((request) => request.method === method), opened, started, stored };
  }

  /** Opens the window on the chat, and waits until its composer takes a message. */
  async function openWindow(prefs: Record<string, unknown> = {}, git = false) {
    const desktop = fakeDesktop(prefs, git);
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.disabled).toBe(false));
    return desktop;
  }

  /** Types into the composer and presses Send. */
  async function submit(text: string) {
    await act(async () => type(host.querySelector<HTMLTextAreaElement>(".composer textarea")!, text));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
  }

  /** Chooses an option of a select the way a person does, so React sees the change. */
  async function choose(select: HTMLSelectElement, value: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }

  /** Writes in a text area the way typing does, then leaves it, which is what saves it. */
  async function leave(field: HTMLTextAreaElement, text: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.focus();
      field.blur();
    });
  }

  /** Presses, inside the first element that matches `scope`, the button whose text is `name`, once it is there. */
  async function press(scope: string, name: string) {
    const button = await vi.waitFor(() => {
      const found = [...(host.querySelector(scope)?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((entry) => entry.textContent === name);
      expect(found).toBeDefined();
      return found!;
    });
    expect(button.disabled).toBe(false);
    await act(async () => button.click());
  }

  /** Settings, opened from the avatar menu; `page` is the name of the page in its navigation. */
  async function openSettings(page: "General" | "Git") {
    await act(async () => host.querySelector<HTMLButtonElement>(".avatar-button")!.click());
    // The menu's first entry is Settings.
    await act(async () => host.querySelector<HTMLButtonElement>('.avatar-anchor [role="menuitem"]')!.click());
    await vi.waitFor(() => expect(host.querySelector("main.settings-page")).not.toBeNull());
    const entry = [...host.querySelectorAll<HTMLButtonElement>(".settings-nav button")].find((button) => button.textContent === page)!;
    await act(async () => entry.click());
    expect(host.querySelector("main.settings-page h3")?.textContent).toBe(page);
  }

  /** Back to the app from Settings. */
  async function backToApp() {
    await act(async () => host.querySelector<HTMLButtonElement>(".settings-home")!.click());
    await vi.waitFor(() => expect(host.querySelector(".settings-view")).toBeNull());
  }

  const openToggle = () => host.querySelector<HTMLButtonElement>('.worktree-header button[aria-label="Open"]')!;
  const openMenu = () => host.querySelector('[role="menu"][aria-label="Open"]');
  const openEntries = () => [...host.querySelectorAll<HTMLButtonElement>('[role="menu"][aria-label="Open"] [role="menuitem"]')];

  it("Open in the worktree header opens the chat's folder where each entry says, and the menu goes with the choice", async () => {
    const desktop = await openWindow();
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    expect(desktop.opened).toEqual([]);
    expect(openMenu()).toBeNull();
    await act(async () => openToggle().click());
    const names = ["In the editor", "In a terminal", "In the file manager"];
    expect(openEntries().map((entry) => entry.textContent)).toEqual(names);
    for (const [index] of names.entries()) {
      await act(async () => openEntries()[index].click());
      expect(openMenu()).toBeNull();
      if (index < names.length - 1) await act(async () => openToggle().click());
    }
    expect(desktop.opened).toEqual([
      { type: "open/editor", dir: FOLDER, editor: null },
      { type: "open/terminal", dir: FOLDER },
      { type: "open/folder", dir: FOLDER },
    ]);
    // The system's choice: the main process opens the first editor it found.
    expect(desktop.started).toEqual(["/usr/bin/code"]);
  });

  it("the editor chosen under Files open in is the one the chat's folder opens in", async () => {
    const desktop = await openWindow();
    await openSettings("General");
    const fileOpen = () => host.querySelector<HTMLSelectElement>('select[aria-label="Default file open destination"]')!;
    await vi.waitFor(() => expect([...fileOpen().options].map((option) => option.value)).toEqual(["", "code", "zed"]));
    expect(fileOpen().value).toBe("");
    await choose(fileOpen(), "zed");
    expect(fileOpen().value).toBe("zed");
    expect(desktop.stored.editor).toBe("zed");
    // Choosing starts nothing; opening does.
    expect(desktop.opened).toEqual([]);
    expect(desktop.started).toEqual([]);
    await backToApp();
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    await act(async () => openToggle().click());
    await act(async () => openEntries()[0].click());
    expect(desktop.opened).toEqual([{ type: "open/editor", dir: FOLDER, editor: "zed" }]);
    expect(desktop.started).toEqual(["/usr/bin/zedit"]);
  });

  it("a review is delivered where Settings › Git says it is, with review/start", async () => {
    const desktop = await openWindow();
    // The chat is in front (its worktree header is), so /review has a chat to review.
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    // Ragon's own choice to begin with: in the chat.
    await submit("/review");
    await vi.waitFor(() => expect(desktop.of("review/start")).toHaveLength(1));
    expect(desktop.of("review/start")[0].params).toEqual({ threadId: "thread-1", target: { type: "uncommittedChanges" }, delivery: "inline" });
    await openSettings("Git");
    const delivery = () => host.querySelector<HTMLSelectElement>('select[aria-label="Review delivery"]')!;
    expect([...delivery().options].map((option) => option.textContent)).toEqual(["Inline, in the chat", "Detached, in a review chat of their own"]);
    expect(delivery().value).toBe("inline");
    await choose(delivery(), "detached");
    expect(delivery().value).toBe("detached");
    expect(desktop.stored.reviewDelivery).toBe("detached");
    await backToApp();
    await submit("/review");
    await vi.waitFor(() => expect(desktop.of("review/start")).toHaveLength(2));
    expect(desktop.of("review/start")[1].params).toEqual({ threadId: "thread-1", target: { type: "uncommittedChanges" }, delivery: "detached" });
  });

  it("a commit message and a pull request description are each written from the instruction saved under Settings › Git (test gap #3204)", async () => {
    const desktop = await openWindow({ pullRequests: true }, true);
    await vi.waitFor(() => expect(openToggle()).not.toBeNull());
    await openSettings("Git");
    const instructions = (name: string) => host.querySelector<HTMLTextAreaElement>(`textarea[aria-label="${name}"]`)!;
    await leave(instructions("Commit instructions"), "Start every message with a Why: line.");
    await leave(instructions("Pull request instructions"), "Name the ticket and say how it was tested.");
    expect([desktop.stored.commitPrompt, desktop.stored.pullRequestPrompt]).toEqual(["Start every message with a Why: line.", "Name the ticket and say how it was tested."]);
    await backToApp();
    // The review pane writes the commit message.
    await act(async () => host.querySelector<HTMLButtonElement>('header.bar button[aria-label="Review"]')!.click());
    await press(".commit-box", "Write a message");
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Commit message"]')?.value).toBe(WRITTEN));
    // The pull-request tab writes the description; its title starts as the branch's last commit's subject.
    await act(async () => host.querySelector<HTMLButtonElement>('header.bar button[aria-label="Pull requests"]')!.click());
    await press(".prs-tab", "Create pull request");
    const form = () => host.querySelector('section[aria-label="Create a pull request"]')!;
    await vi.waitFor(() => expect(form().querySelector<HTMLInputElement>('input[aria-label="Title"]')?.value).toBe("Retry with backoff"));
    await press("section.pr-create", "Write the description");
    await vi.waitFor(() => expect(form().querySelector<HTMLTextAreaElement>('textarea[aria-label="Description"]')?.value).toBe(WRITTEN));
    // Each was asked from its own saved instruction.
    const prompts = desktop.requests
      .filter((request) => request.method === "turn/start" && request.params.threadId === "draft")
      .map((request) => (request.params.input as { text: string }[])[0].text);
    expect(prompts).toEqual([
      `Start every message with a Why: line.\n\n${DIFF}`,
      `Name the ticket and say how it was tested.\n\nThe pull request's title: Retry with backoff\n\n${DIFF}`,
    ]);
  });

  it("the pull-request tab is offered only while Settings › Git shows it", async () => {
    const desktop = await openWindow({ pullRequests: true });
    const tab = () => host.querySelector('header.bar button[aria-label="Pull requests"]');
    await vi.waitFor(() => expect(tab()).not.toBeNull());
    await openSettings("Git");
    const shown = () => host.querySelector<HTMLInputElement>('input[aria-label="A pull-request tab"]')!;
    expect(shown().checked).toBe(true);
    await act(async () => shown().click());
    expect(shown().checked).toBe(false);
    expect(desktop.stored.pullRequests).toBe(false);
    await backToApp();
    await vi.waitFor(() => expect(tab()).toBeNull());
    // Shown again, it is offered again.
    await openSettings("Git");
    await act(async () => shown().click());
    expect(desktop.stored.pullRequests).toBe(true);
    await backToApp();
    await vi.waitFor(() => expect(tab()).not.toBeNull());
  });
});

// Settings' switches, through the whole window (trackers #3249, #3173 and #3416): from a switch in
// Settings to what the window then asks of the agent's server, opens beside the chat, or asks `gh` for.

/** A message the window sent its main process; a `work/send` carries an app-server request in `message`. */
type Message = { type: string; values?: Record<string, unknown>; message?: Request };

const FOLDER = "/scratch/project";
const COMMIT = { sha: "1a2b3c4", subject: "Add the widget", author: "Ada Lovelace", time: 1 };
/** What the app-server answers, where the stand-in below does not name the thread or the turn itself. */
const SERVER: Record<string, unknown> = {
  "thread/list": { data: [], nextCursor: null },
  "permissionProfile/list": { data: [] },
  "model/list": { data: [] },
  "config/read": { config: {} },
  "configRequirements/read": { requirements: null },
  "collaborationMode/list": { data: [] },
  "fs/readDirectory": { entries: [] },
  "fs/readFile": { dataBase64: btoa("# Notes\n") },
};

/**
 * The main process, and behind `work/send` the app-server: it keeps the preferences the way prefs.json
 * does, opens the window on `folder` for Work, and starts a thread and a turn for each request that asks
 * for one. It returns what left the window.
 */
function mainProcess(folder: string) {
  const requests: Request[] = [];
  const messages: Message[] = [];
  let prefs: Record<string, unknown> = { welcomed: true };
  let threads = 0;
  let turns = 0;
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      if (message.type !== "work/send") messages.push(message);
      switch (message.type) {
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: folder, thread: null };
        case "prefs/read": return { ...prefs };
        case "prefs/write": prefs = { ...prefs, ...message.values }; return { ...prefs };
        case "git/repos": return [folder];
        case "git/branches": return { current: "main", branches: ["main"] };
        case "git/status": return { root: folder, branch: "main", head: COMMIT.sha, upstream: null, ahead: 0, behind: 0, files: [] };
        case "git/log": return [COMMIT];
        case "pr/list": return [];
        case "pr/create": return "https://github.com/ada/example/pull/7";
        case "editors/list": return [];
        case "env/list": return { found: [], problems: [] };
        case "work/send": {
          const request = message.message;
          if (request?.id === undefined || !request.method) return undefined;
          requests.push(request);
          const started = request.method === "thread/start" ? { thread: { ...THREAD, id: `thread-${++threads}`, cwd: String(request.params.cwd ?? THREAD.cwd) } } : {};
          const turn = request.method === "turn/start" ? { turn: { id: `turn-${++turns}`, items: [], status: "inProgress", error: null } } : {};
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: request.id, result: Object.keys(started).length ? started : Object.keys(turn).length ? turn : SERVER[request.method] ?? {} } },
          })));
          return undefined;
        }
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
  return {
    requests,
    /** The app-server's requests of one method, oldest first. */
    of: (method: string) => requests.filter((request) => request.method === method),
    /** The messages of one type the window sent its main process, oldest first. */
    to: (type: string) => messages.filter((message) => message.type === type),
  };
}

describe("Settings, through the whole window", () => {
  // The tab strip asks its front tab to scroll into view when it mounts, which happy-dom's elements cannot.
  const scrolling = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  const confirm = window.confirm;
  beforeEach(() => { Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() }); });
  afterEach(() => {
    if (scrolling) Object.defineProperty(Element.prototype, "scrollIntoView", scrolling);
    else delete (Element.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    window.confirm = confirm;
  });

  const q = <T extends Element>(selector: string): T => {
    const found = host.querySelector<T>(selector);
    expect(found, selector).not.toBeNull();
    return found!;
  };
  /** A press on the window: `key`, with Ctrl held. */
  const press = (key: string) => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, cancelable: true })); });
  const click = (element: Element) => act(async () => { (element as HTMLElement).click(); });
  /** What the agent's server tells the window. */
  const say = (...payloads: unknown[]) => act(async () => {
    for (const payload of payloads) window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  });
  const settings = () => q<HTMLElement>("section.settings-view");
  /** Opens Settings (Ctrl+,), goes to its page `page`, flips the switch `label`, and comes back to the chat. */
  const flip = async (page: "General" | "Git", label: string) => {
    await press(",");
    await click([...settings().querySelectorAll<HTMLButtonElement>("nav.settings-nav button")].find((button) => button.textContent === page)!);
    await click(settings().querySelector<HTMLInputElement>(`input.switch[aria-label="${label}"]`)!);
    await click(settings().querySelector<HTMLButtonElement>("button.settings-home")!);
  };
  /** Types `text` into the composer of the chat in front and sends it. */
  const send = async (text: string) => {
    await act(async () => type(q<HTMLTextAreaElement>(".composer textarea"), text));
    await click(q('.composer button[aria-label="Send"]'));
  };
  /** The Work window, opened on its folder. It returns what left it. */
  const opened = async () => {
    const app = mainProcess(FOLDER);
    window.history.replaceState(null, "", "#work");
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(".work-empty p")?.textContent).toBe(FOLDER));
    return app;
  };
  /** The values written for one preference, oldest first. */
  const kept = (app: ReturnType<typeof mainProcess>, key: string) =>
    app.to("prefs/write").flatMap((message) => (message.values && key in message.values ? [message.values[key]] : []));

  it("offers a new Work chat the terminal tabs only while Settings lets the agent read them (tracker #3249)", async () => {
    const app = await opened();
    const offered = () => app.of("thread/start").map((request) => request.params.windowTools);

    // The switch off: the next chat starts with the scheduling tool alone.
    await flip("General", "Let the agent read terminal tabs");
    await send("the first task");
    await vi.waitFor(() => expect(offered()).toEqual([["automation_update"]]));
    expect(app.of("thread/start")[0].params.cwd).toBe(FOLDER);

    // The switch on again: the chat after it (Ctrl+N, a new one in the same folder) is offered both.
    await say({ method: "turn/completed", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "completed", error: null } } });
    await press("n");
    await flip("General", "Let the agent read terminal tabs");
    await send("the second task");
    await vi.waitFor(() => expect(offered()).toEqual([
      ["automation_update"],
      ["ragon_terminal_output", "ragon_preview_console", "automation_update"],
    ]));
    expect(app.of("thread/start")[1].params.cwd).toBe(FOLDER);
    // What was kept for the next start of the app, each time.
    expect(kept(app, "agentReadsWindow")).toEqual([false, true]);
  });

  it("opens a document the agent made beside the chat only while Settings says to (tracker #3173)", async () => {
    const app = await opened();
    const fileTabs = () => [...host.querySelectorAll('[role="tab"][data-path]')].map((tab) => tab.getAttribute("data-path"));
    /** The agent of `thread` ends `turn` having made the document `path`. */
    const made = (thread: string, turn: string, path: string) => say(
      { method: "item/completed", params: { threadId: thread, turnId: turn, item: { type: "fileChange", id: `${turn}-files`, status: "completed", changes: [{ path, kind: { type: "add" }, diff: "+notes\n" }] } } },
      { method: "turn/completed", params: { threadId: thread, turn: { id: turn, items: [], status: "completed", error: null } } },
    );

    // The switch off: the turn's new document stays where it was made.
    await flip("General", "Open documents beside the chat");
    await send("write the notes");
    await vi.waitFor(() => expect(app.of("turn/start")).toHaveLength(1));
    await made("thread-1", "turn-1", `${FOLDER}/NOTES.md`);
    expect(fileTabs()).toEqual([]);
    expect(host.querySelector("aside.tab-area")).toBeNull();

    // The switch on: the next turn's new document opens in a tab of its own, in front.
    await flip("General", "Open documents beside the chat");
    await send("and a summary");
    await vi.waitFor(() => expect(app.of("turn/start")).toHaveLength(2));
    await made("thread-1", "turn-2", `${FOLDER}/SUMMARY.md`);
    await vi.waitFor(() => expect(fileTabs()).toEqual([`${FOLDER}/SUMMARY.md`]));
    expect(q(`[role="tab"][data-path="${FOLDER}/SUMMARY.md"]`).getAttribute("aria-selected")).toBe("true");
    expect(q("aside.tab-area").getAttribute("aria-label")).toBe("SUMMARY.md");
    expect(kept(app, "openArtifacts")).toEqual([false, true]);
  });

  it("has Create pull request ask gh for a draft only while Settings › Git says so (tracker #3416)", async () => {
    const app = await opened();
    const ask = vi.fn((_question?: string) => true);
    window.confirm = ask;
    /** Opens the pull-request tab and creates a pull request from the branch's last commit; the form as it opened. */
    const create = async () => {
      await click(q('button[aria-label="Pull requests"]'));
      await click([...q(".prs-tab .review-scopes").querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Create pull request")!);
      const title = q<HTMLInputElement>(".pr-create input[aria-label='Title']");
      await vi.waitFor(() => expect(title.value).toBe(COMMIT.subject));
      const draft = q<HTMLInputElement>(".pr-create input[type=checkbox]").checked;
      await click(q(".pr-create button.primary"));
      return { draft };
    };

    // The draft switch off, as it is to begin with: an ordinary pull request, asked for as one.
    await flip("Git", "A pull-request tab");
    expect(await create()).toEqual({ draft: false });
    expect(app.to("pr/create")).toEqual([{ type: "pr/create", root: FOLDER, draft: { title: COMMIT.subject, body: "", base: null, draft: false }, thread: null }]);
    expect(ask.mock.calls.map(([question]) => question)).toEqual([`Create a pull request on GitHub as you: "${COMMIT.subject}" from this branch?`]);

    // The switch on: the form opens as a draft, and gh is asked for a draft.
    await flip("Git", "Create draft pull requests");
    expect(await create()).toEqual({ draft: true });
    expect(app.to("pr/create")[1]).toEqual({ type: "pr/create", root: FOLDER, draft: { title: COMMIT.subject, body: "", base: null, draft: true }, thread: null });
    expect(ask.mock.calls[1]).toEqual([`Create a pull request on GitHub as you: "${COMMIT.subject}" from this branch, as a draft?`]);
  });
});
