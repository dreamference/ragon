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
 * The chat's composer in the whole window, on an open chat in a project. The stand-in keeps the
 * queue the app-server would keep and announces each change to it, as the server does.
 */
const SHEETS = { id: "sheets@team", name: "sheets", installed: true, enabled: true, keywords: [] };

async function openChat({ prefs = {}, turns = [] as unknown[], plugins = [SHEETS] } = {}) {
  const queue: { id: string; input: unknown; clientUserMessageId: string }[] = [];
  const stored: Record<string, unknown> = { welcomed: true, ...prefs };
  let queued = 0;
  window.location.hash = "#work";
  const requests = fakeBridge();
  const bridge = window.electronBridge!;
  const answer = bridge.sendMessageFromView;
  const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  bridge.sendMessageFromView = async (out) => {
    const message = out as Sent;
    if (message.type === "work/target") return { cwd: null, thread: "thread-1" };
    if (message.type === "prefs/read") return stored;
    if (message.type === "prefs/write") return Object.assign(stored, message.values);
    const request = message.type === "work/send" ? message.message : undefined;
    if (!request?.method) return answer(out);
    const { method, params } = request;
    const reply = (result: unknown, changed = false) => {
      requests.push(request);
      queueMicrotask(() => {
        say({ id: request.id, result });
        if (changed) say({ method: "thread/queue/changed", params: { threadId: "thread-1" } });
      });
      return undefined;
    };
    switch (method) {
      case "thread/resume": return reply({ thread: { ...THREAD, turns } });
      case "plugin/list": return reply({ marketplaces: [{ name: "team", path: "/plugins/team", plugins }] });
      case "thread/fork": return reply({ thread: { ...THREAD, id: "thread-2" } });
      case "skills/list": return reply({ data: [{ cwd: THREAD.cwd, errors: [], skills: [
        { name: "changelog", description: "Write the changelog", path: "/skills/changelog/SKILL.md", scope: "user", enabled: true },
        { name: "deploy", description: "Ship it", path: "/skills/ship-it/SKILL.md", scope: "user", enabled: true },
      ] }] });
      case "thread/queue/list": return reply({ data: [...queue] });
      case "thread/queue/add":
        queued += 1;
        queue.push({ id: `queued-${queued}`, input: params.input, clientUserMessageId: String(params.clientUserMessageId) });
        return reply({}, true);
      case "thread/queue/delete":
        queue.splice(queue.findIndex((item) => item.id === params.queuedSubmissionId), 1);
        return reply({}, true);
      default: return answer(out);
    }
  };
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/resume"));
  const box = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>('.composer textarea[aria-label="Message"]');
    expect(found).not.toBeNull();
    return found!;
  });
  const write = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, text);
    box.setSelectionRange(text.length, text.length);
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  /** Presses a key in the composer; says whether the window took it (else the browser types it). */
  const press = async (key: string, held: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...held });
    await act(async () => { box.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const click = (selector: string, within: ParentNode = host) => act(async () => within.querySelector<HTMLElement>(selector)!.click());
  const run = () => act(async () => say({ method: "turn/started", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
  const sent = (method: string) => requests.filter((request) => request.method === method).map((request) => request.params);
  const rows = () => Array.from(host.querySelectorAll(".queue .queued-text"), (row) => row.textContent);
  return { requests, queue, box, write, press, click, run, sent, rows, say };
}

const words = (text: string) => [{ type: "text", text, text_elements: [] }];

/** Chooses files in the window's own file input, as the system's picker hands them back. */
async function choose(names: string[]): Promise<void> {
  window.electronBridge!.pathForFile = (file: File) => `/pictures/${file.name}`;
  const input = host.querySelector<HTMLInputElement>('input[type="file"][multiple]')!;
  Object.defineProperty(input, "files", { configurable: true, value: names.map((name) => new File(["x"], name, { type: "image/png" })) });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
}

async function addMenuItem(label: string): Promise<void> {
  await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Add"]')!.click());
  const item = Array.from(host.querySelectorAll<HTMLButtonElement>('.add-menu [role="menuitem"]')).find((button) => button.textContent === label);
  expect(item?.textContent).toBe(label);
  await act(async () => item!.click());
}

describe("The composer in the window", () => {
  it("does not send an attachment whose chip was removed (#3425)", async () => {
    const chat = await openChat();
    await choose(["first.png", "second.png", "third.png"]);
    const chips = () => Array.from(host.querySelectorAll(".attachment-name"), (name) => name.textContent);
    expect(chips()).toEqual(["first.png", "second.png", "third.png"]);
    await chat.click('button[aria-label="Remove second.png"]');
    expect(chips()).toEqual(["first.png", "third.png"]);
    await chat.write("look");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([
      ...words("look"), { type: "localImage", path: "/pictures/first.png" }, { type: "localImage", path: "/pictures/third.png" },
    ]);
  });

  it("queues a follow-up with the other button under a running turn (#3445)", async () => {
    const chat = await openChat();
    await chat.run();
    await chat.write("then run the tests");
    await chat.click(".composer button.other-follow-up");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["then run the tests"]));
    expect(chat.queue.map((item) => item.input)).toEqual([words("then run the tests")]);
    expect(chat.sent("turn/steer")).toEqual([]);
    expect(chat.sent("turn/start")).toEqual([]);
    expect(chat.box.value).toBe("");
  });

  it("queues what Enter sends under a running turn when follow-ups are set to queue (#3445)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    await chat.write("later, please");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.rows()).toEqual(["later, please"]));
    expect(chat.sent("turn/steer")).toEqual([]);
    await chat.write("but this one now");
    await chat.click(".composer button.other-follow-up");
    await vi.waitFor(() => expect(chat.sent("turn/steer")).toEqual([{ threadId: "thread-1", input: words("but this one now"), expectedTurnId: "turn-1" }]));
    expect(chat.rows()).toEqual(["later, please"]);
  });

  it("removes the queued message whose Remove button was clicked, and never sends it (#3427)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    for (const text of ["keep the first", "drop the second", "keep the third"]) {
      await chat.write(text);
      await chat.press("Enter");
    }
    await vi.waitFor(() => expect(chat.rows()).toEqual(["keep the first", "drop the second", "keep the third"]));
    await chat.click('button[aria-label="Remove from the queue"]', host.querySelectorAll(".queue .queued")[1]);
    await vi.waitFor(() => expect(chat.rows()).toEqual(["keep the first", "keep the third"]));
    // The server starts what its queue holds when the turn ends; the removed message is not in it.
    expect(chat.queue.map((item) => item.input)).toEqual([words("keep the first"), words("keep the third")]);
    expect(chat.sent("thread/queue/delete")).toEqual([{ threadId: "thread-1", queuedSubmissionId: "queued-2" }]);
    expect([...chat.sent("turn/steer"), ...chat.sent("turn/start")]).toEqual([]);
  });

  it("steers a queued message into the running turn with Steer now (#3450)", async () => {
    const chat = await openChat({ prefs: { followUp: "queue" } });
    await chat.run();
    for (const text of ["wait for later", "use the other branch"]) {
      await chat.write(text);
      await chat.press("Enter");
    }
    await vi.waitFor(() => expect(chat.rows()).toEqual(["wait for later", "use the other branch"]));
    await chat.click(".link-button", host.querySelectorAll(".queue .queued")[1]);
    await vi.waitFor(() => expect(chat.rows()).toEqual(["wait for later"]));
    expect(chat.sent("turn/steer")).toEqual([{ threadId: "thread-1", input: words("use the other branch"), expectedTurnId: "turn-1" }]);
    expect(chat.queue.map((item) => item.input)).toEqual([words("wait for later")]);
  });

  it("takes the last message back on Esc Esc: a version from before it, with its words to edit (#3455)", async () => {
    const turn = (id: string, text: string) => ({ id, status: "completed", error: null, items: [{ type: "userMessage", id: `${id}-said`, clientId: null, content: words(text) }] });
    const chat = await openChat({ turns: [turn("turn-a", "set up the project"), turn("turn-b", "delete the old tests")] });
    await chat.press("Escape");
    expect(chat.sent("thread/fork")).toEqual([]);
    await chat.press("Escape");
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>('.composer textarea[aria-label="Message"]')!.value).toBe("delete the old tests"));
    expect(chat.sent("thread/fork")).toEqual([{ threadId: "thread-1", beforeTurnId: "turn-b", model: "test-model" }]);
  });

  it("lists skills at $ and sends the chosen one with the message (#3465)", async () => {
    const chat = await openChat();
    await vi.waitFor(() => expect(chat.sent("skills/list")).toHaveLength(1));
    await chat.write("$");
    const offered = () => Array.from(host.querySelectorAll('[aria-label="Skills"] .completion-label'), (label) => label.textContent);
    await vi.waitFor(() => expect(offered()).toEqual(["$changelog", "$deploy"]));
    await chat.press("ArrowDown");
    await chat.press("Enter");
    expect(chat.box.value).toBe("$deploy ");
    expect(chat.sent("turn/start")).toEqual([]);
    await chat.write("$deploy to staging");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([...words("$deploy to staging"), { type: "skill", name: "deploy", path: "/skills/ship-it/SKILL.md" }]);
  });

  it.each([
    { enterBehaviour: "enter", draft: "one line", newLine: { shiftKey: true }, sends: {} },
    { enterBehaviour: "ctrlEnter", draft: "one line", newLine: {}, sends: { ctrlKey: true } },
    { enterBehaviour: "multiline", draft: "two\nlines", newLine: {}, sends: { ctrlKey: true } },
    { enterBehaviour: "multiline", draft: "one line", newLine: { shiftKey: true }, sends: {} },
  ])("sends or starts a new line on Enter as set to $enterBehaviour, with $draft (#3442)", async ({ enterBehaviour, draft, newLine, sends }) => {
    const chat = await openChat({ prefs: { enterBehaviour } });
    await chat.write(draft);
    // Left to the browser, which puts the new line into the box.
    expect(await chat.press("Enter", newLine)).toBe(false);
    expect(chat.sent("turn/start")).toEqual([]);
    expect(chat.box.value).toBe(draft);
    expect(await chat.press("Enter", sends)).toBe(true);
    await vi.waitFor(() => expect(chat.sent("turn/start").map((params) => params.input)).toEqual([words(draft)]));
    expect(chat.box.value).toBe("");
  });

  it("opens the file picker from Files and folders in the add menu (#3523)", async () => {
    await openChat();
    const opened = vi.fn();
    host.querySelector('input[type="file"][multiple]')!.addEventListener("click", opened);
    await addMenuItem("Files and folders");
    expect(opened).toHaveBeenCalledTimes(1);
    expect(host.querySelector(".add-menu")).toBeNull();
  });

  it("opens a new project from Work in a project in the add menu (#3526)", async () => {
    await openChat();
    expect(host.querySelector(".project-dialog")).toBeNull();
    await addMenuItem("Work in a project");
    await vi.waitFor(() => expect(host.querySelector(".project-dialog h2")?.textContent).toBe("New project"));
    expect(host.querySelector(".add-menu")).toBeNull();
  });

  it("lists an installed plugin in the add menu (#3529)", async () => {
    await openChat();
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Add"]')!.click());
    expect(host.querySelector(".add-menu h3")?.textContent).toBe("Plugins");
  });
  it("lists only the installed plugins that are on, and mentions the chosen one in the turn (#3816)", async () => {
    const chat = await openChat({ plugins: [SHEETS, { ...SHEETS, id: "slides@team", name: "slides", installed: false }, { ...SHEETS, id: "mail@team", name: "mail", enabled: false }] });
    await chat.click('.composer button[aria-label="Add"]');
    expect(Array.from(host.querySelectorAll(".add-menu h3 ~ button"), (entry) => entry.textContent)).toEqual(["sheets"]);
    await chat.click(".add-menu h3 ~ button");
    expect(chat.box.value).toBe("@sheets ");
    await chat.write("@sheets total the column");
    await chat.press("Enter");
    await vi.waitFor(() => expect(chat.sent("turn/start")).toHaveLength(1));
    expect(chat.sent("turn/start")[0].input).toEqual([...words("@sheets total the column"), { type: "mention", name: "sheets", path: "plugin://sheets@team" }]);
  });

  it("shows no Plugins heading when no plugin is installed (#3816)", async () => {
    const chat = await openChat({ plugins: [{ ...SHEETS, installed: false }] });
    await chat.click('.composer button[aria-label="Add"]');
    expect(host.querySelector(".add-menu")).not.toBeNull();
    expect(host.querySelector(".add-menu h3")).toBeNull();
  });
});
