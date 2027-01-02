// @vitest-environment happy-dom
// A message on its way when another window takes the composer, when its own window is closed, and when the agent ends before it
// answers (tracker #6311). <App /> is the real one, and so are the main process's windows and send queue (windows.ts, send-queue.ts);
// the other window is played by its messages, and the server by `arrived` and `answerTo`.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { SendQueueMessage } from "../../electron/src/send-queue";
import { hub, installMain, page, settled, type Sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.setConfig({ testTimeout: 30_000 });

const CHAT = "thread-0";
type Request = { id: string | number; method: string; params: Record<string, unknown> };
const CARRY = ["turn/start", "turn/steer", "thread/queue/add"];

let host: HTMLDivElement;
let root: Root | null = null;
let dir: string;
/** The messages the server has got, and what the checkout's reservation waits for. */
let arrived: Request[];
let reservation: Promise<unknown> | null;
let up: boolean;
/** An answer of the app's queue that the page gets only when `go` is called: the queue has given it (`given`) before. */
let late: { type: string; given: boolean; wait: Promise<void>; go: () => void } | null;
/** Which answers about what comes back are lost: for a message of this type and `done`, before or after the queue had it. */
let lost: { type?: string; done?: boolean; handled: boolean; times: number } | null;
/** A confirmation (`done: true`) held before the app's queue sees it, so the user and another window can act meanwhile. */
let heldBefore: { reached: boolean; wait: Promise<void>; go: () => void } | null;
let extraChats: string[];

const say = (channel: string, payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } }));
/** What the server says goes through the real routing, to the page if it is for it. */
const fromServer = (payload: unknown) => {
  const routed = hub.incoming(payload);
  for (const { to, payload: told } of [routed, ...(routed.also ?? [])]) if (to === "all" || to === page.id) say("work://message", told);
};
const tellWindows = () => say("windows", hub.state(page.id));
const answerTo = (request: Request, turn: string | null) => act(async () => {
  fromServer({ id: request.id, result: turn ? { turn: { id: turn, items: [], status: "inProgress", error: null } } : {} });
});
const textOf = (request: Request) => (request.params.input as { text?: string }[]).map(({ text }) => text ?? "").join("");
const picturesOf = (request: Request) => (request.params.input as { path?: string }[]).flatMap(({ path: file }) => (file ? [path.posix.basename(file)] : []));

function answer(method: string, params: Record<string, unknown>): unknown {
  const makeThread = (id: string) => ({ id, preview: id, cwd: dir, createdAt: 1, updatedAt: 1, name: id, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" });
  switch (method) {
    case "thread/list": return { data: [CHAT, ...extraChats].map(makeThread), nextCursor: null };
    case "thread/read":
    case "thread/resume": return { thread: makeThread(String(params.threadId)) };
    case "config/read": return { config: { desktop: { "ragon-worktree-mode": "local" } } };
    case "configRequirements/read": return { requirements: null };
    case "fs/readDirectory": return { entries: [] };
    default: return method.endsWith("/list") ? { data: [] } : {};
  }
}

const holdAnswer = (type: string) => {
  let go = () => {};
  const wait = new Promise<void>((resolve) => { go = resolve; });
  return (late = { type, given: false, wait, go });
};

async function first(message: Sent): Promise<unknown> {
  if (heldBefore && !heldBefore.reached && message.type === "send-queue/restore" && message.done === true) {
    heldBefore.reached = true;
    await heldBefore.wait;
  }
  if (lost && lost.times > 0 && message.type === (lost.type ?? "send-queue/restore") && (lost.done === undefined || message.done === lost.done)) {
    lost.times--;
    if (lost.handled) await hub.sends.handle(page.id, message as unknown as SendQueueMessage, async () => page.has);
    throw new Error("the answer was lost");
  }
  if (late && !late.given && message.type === late.type) {
    const { wait } = late;
    const reply = await hub.sends.handle(page.id, message as unknown as SendQueueMessage, async () => page.has);
    late.given = true;
    await wait;
    return reply ?? null;
  }
  if (message.type === "git/enclosing") return dir;
  if (message.type.startsWith("git/")) return null;
  if (message.type !== "worktree/reservation") return undefined;
  if (message.operation !== "use") return null;
  await reservation;
  return "reservation";
}

async function other(message: Sent): Promise<unknown> {
  switch (message.type) {
    case "prefs/read": return { welcomed: true, followUp: "queue" };
    case "prefs/write": return message.values;
    case "work/start": up = true; return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    case "work/target": return { cwd: null };
    case "env/list": return { found: [], problems: [] };
    case "app/home": return path.join(dir, "elsewhere");
    case "folder/check": return true;
    case "work/attach": return { path: `/pictures/${String(message.name)}` };
    case "project/knowledge-list": return [];
    case "window/state": return hub.state(page.id);
    case "window/showing": hub.show(page.id, message.thread as string | null); return hub.state(page.id);
    case "work/send": {
      if (!up) throw new Error("the agent's server is not running");
      const { send, reply } = hub.outgoing(page.id, message.message);
      if (reply) say("work://message", reply);
      const request = send as Request | null;
      if (!request?.method || request.id === undefined) return null;
      if (CARRY.includes(request.method)) arrived.push(request);
      else queueMicrotask(() => fromServer({ id: request.id, result: answer(request.method, request.params) }));
      return null;
    }
    default: return message.type.startsWith("cloud/") ? { enabled: false, environments: [], tasks: [], cursor: null } : null;
  }
}

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/ragon/v1/setup")
    ? new Response(JSON.stringify({ accounts: false, local: true })) : new Response("{}", { status: 404 })));
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-send-windows-")));
  [arrived, reservation, up, late, lost, heldBefore, extraChats] = [[], null, true, null, null, null, []];
  installMain(dir, other, first);
  if (hub.sends) hub.sends.changed = tellWindows;
});

afterEach(async () => {
  heldBefore?.go();
  close();
  await settled();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
  fs.rmSync(dir, { recursive: true, force: true });
});

const box = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
const chips = () => [...host.querySelectorAll(".attachment-name")].map((name) => name.textContent);
const pause = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 30)); });
const until = (what: () => unknown) => vi.waitFor(async () => { await pause(); expect(what()).toBeTruthy(); }, { timeout: 10_000, interval: 1 });

function close(): void {
  if (!root) return;
  const open = root;
  root = null;
  act(() => open.unmount());
  host.remove();
}

async function showChat(chat: string): Promise<void> {
  const row = () => [...host.querySelectorAll<HTMLElement>(".project:not(.permanent) .thread-title, .project:not(.permanent) .thread")]
    .find((element) => element.textContent?.includes(chat));
  await until(row);
  await act(async () => row()!.click());
  await until(() => hub.owner(chat) !== null && (box() || hub.owner(chat) !== page.id));
  await pause();
}

/** The page of window `id`, with the chat in front. */
async function open(id: string): Promise<void> {
  close();
  page.id = id;
  host = document.body.appendChild(document.createElement("div"));
  window.location.hash = "#work";
  const { App } = await import("./App");
  root = createRoot(host);
  await act(async () => root!.render(<App />));
  await showChat(CHAT);
}

async function send(words: string, picture?: string): Promise<void> {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), words);
    box().dispatchEvent(new Event("input", { bubbles: true }));
  });
  if (picture) {
    await act(async () => {
      box().dispatchEvent(Object.assign(new Event("paste", { bubbles: true, cancelable: true }), {
        clipboardData: { files: [new File(["x"], picture, { type: "image/png" })], getData: () => "" },
      }));
    });
  }
  await act(async () => { box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
  await pause();
}

/** Another window, which is not drawn: it shows the chat and has its composer if it asks for it. */
const otherWindow = (id: string, takes: boolean) => act(async () => {
  hub.open(id, "full");
  hub.show(id, CHAT, takes);
  tellWindows();
});
const sendFrom = (id: string, message: SendQueueMessage) => hub.sends?.handle(id, message, async () => null);
const putFrom = (id: string, words: string, more: object = {}) => sendFrom(id, { type: "send-queue/put",
  message: { id: words, chat: CHAT, account: null, incognito: false, message: true, words, files: [], about: { view: "work" }, ...more } });
const hold = () => { let go = () => {}; reservation = new Promise<void>((resolve) => { go = resolve; }); return () => act(async () => go()); };

it("a message sent before another window took the composer goes to the agent, with its picture (#6311)", async () => {
  await open("1");
  const go = hold();
  await send("first", "first.png");
  await otherWindow("2", true);
  const second = putFrom("2", "second");
  let turn = false;
  void Promise.resolve(second).then(() => { turn = true; });
  await go();
  await until(() => arrived.length);
  expect([textOf(arrived[0]), picturesOf(arrived[0]), turn]).toEqual(["first", ["first.png"], false]);
  await answerTo(arrived[0], "turn-1");
  await pause();
  expect(turn).toBe(true);
  expect(host.textContent).not.toContain("another window:");
});

it("a message sent after taking the composer waits for the other window's, and joins its turn (#6311)", async () => {
  hub.open("2", "full");
  hub.show("2", CHAT);
  void putFrom("2", "first");
  await open("1");
  await act(async () => { hub.show("1", CHAT, true); tellWindows(); });
  await send("second");
  expect(arrived).toEqual([]);
  const first = hub.outgoing("2", { id: 1, method: "turn/start", params: { threadId: CHAT, clientUserMessageId: "first", input: [] } }).send as Request;
  await answerTo(first, "turn-1");
  await act(async () => { await sendFrom("2", { type: "send-queue/settle", id: "first" }); });
  await until(() => arrived.length);
  // This window has not heard of that turn yet.
  expect([arrived[0].method, textOf(arrived[0])]).toEqual(["thread/queue/add", "second"]);
});

it("a message whose window was closed before it went is in the other window's composer, with its picture (#6311)", async () => {
  await open("1");
  const go = hold();
  await send("first", "first.png");
  await send("second");
  close();
  hub.open("2", "full");
  hub.close("1");
  await go();
  await open("2");
  await until(() => box().value);
  expect([box().value, chips(), arrived]).toEqual(["first\n\nsecond", ["first.png"], []]);
  expect(host.textContent).toContain("before this message was sent");
  // And it can be sent from there.
  await act(async () => { box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
  await until(() => arrived.length);
  expect([textOf(arrived[0]), picturesOf(arrived[0])]).toEqual(["first\n\nsecond", ["first.png"]]);
});

it("a refused message goes to the window that has the composer by now (#6311)", async () => {
  await open("1");
  await send("first");
  await otherWindow("2", true);
  await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "refused" } }));
  await pause();
  expect(box()?.value ?? "").toBe("");
  close();
  await open("2");
  // Its page had shown nothing until now, so the first window had the composer again.
  await act(async () => { hub.show("2", CHAT, true); tellWindows(); });
  await until(() => box()?.value);
  expect(box().value).toBe("first");
  expect(host.textContent).toContain("refused");
});

/** A message that was not sent is on its way back to window 1, whose page gets the answer named only later. */
async function comesBackLate(type: string) {
  const held = holdAnswer(type);
  if (type === "send-queue/take") {
    hub.open("2", "full");
    hub.show("2", CHAT);
    void putFrom("2", "first");
  }
  await open("1");
  if (type === "send-queue/take") await act(async () => { hub.show("1", CHAT, true); hub.close("2"); tellWindows(); });
  else {
    await send("first");
    await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
  }
  await until(() => held.given);
  expect(box().value).toBe("");
  return () => act(async () => held.go());
}

it.each(["send-queue/settle", "send-queue/take", "send-queue/restore"])(
  "a message whose page is loaded again before it reads %s is in the new page's composer (#7013)", async (type) => {
    const go = await comesBackLate(type);
    close();
    hub.pageGone("1");
    await go();
    await open("1");
    await until(() => box().value);
    expect(box().value).toBe("first");
    expect(host.textContent).toContain("before this message was sent");
    await until(() => !hub.sends.busy);
    // It has it for good: nothing is left for a page after it.
    hub.pageGone("1");
    expect([hub.sends.busy, hub.state("1").returned === true]).toEqual([false, false]);
  });

it.each(["send-queue/settle", "send-queue/take", "send-queue/restore"])(
  "a message goes only to the window that has the composer when the page before reads %s (#7013)", async (type) => {
    const go = await comesBackLate(type);
    await otherWindow("3", true);
    await go();
    await pause();
    expect([box()?.value ?? "", host.textContent!.includes("before this message was sent")]).toEqual(["", false]);
    close();
    await open("3");
    await act(async () => { hub.show("3", CHAT, true); tellWindows(); });
    await until(() => box()?.value);
    expect(box().value).toBe("first");
    hub.pageGone("3");
    expect(hub.sends.busy).toBe(false);
  });

it("a message the page had put back goes with the composer when that went before the page heard of it (#7013)", async () => {
  const go = await comesBackLate("send-queue/restore");
  await act(async () => { hub.open("3", "full"); hub.show("3", CHAT, true); });
  await go();
  await pause();
  expect([box()?.value ?? "", host.textContent!.includes("before this message was sent")]).toEqual(["", false]);
  // The message is once in the composer when that comes back.
  await act(async () => { hub.show("1", CHAT, true); tellWindows(); });
  await until(() => box()?.value);
  await pause();
  expect([box().value, hub.sends.busy]).toEqual(["first", false]);
});

it("the page before keeps its own words and files when a message leaves it with the composer (#7013)", async () => {
  await open("1");
  await send("first", "first.png");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), "typed since");
    box().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const held = holdAnswer("send-queue/restore");
  await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
  await until(() => held.given);
  await act(async () => { hub.open("3", "full"); hub.show("3", CHAT, true); });
  await act(async () => held.go());
  await pause();
  await act(async () => { hub.show("3", null); hub.show("1", CHAT, true); hub.sends.changed = () => {}; say("windows", { ...hub.state("1"), returned: undefined }); });
  await until(() => box()?.value);
  expect([box().value, chips()]).toEqual(["typed since", []]);
  await act(async () => tellWindows());
  await until(() => !hub.sends.busy && chips().length);
  await pause();
  expect([box().value, chips()]).toEqual(["first\n\ntyped since", ["first.png"]]);
});

it.each([
  ["the answer whether it may put it back is lost", { done: false, handled: true }],
  ["its question whether it may put it back is lost", { done: false, handled: false }],
  ["the answer that it has it is lost", { done: true, handled: true }],
  ["its word that it has it is lost", { done: true, handled: false }],
])("a message is in the composer once, in the same page, when %s (#7013)", async (_, which) => {
  await open("1");
  await send("first", "first.png");
  lost = { ...which, times: 1 };
  await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
  await until(() => lost!.times === 0 && box().value && !hub.sends.busy);
  await pause();
  expect([box().value, chips()]).toEqual(["first", ["first.png"]]);
  expect(host.textContent).toContain("before this message was sent");
  // It has it for good.
  hub.pageGone("1");
  expect([hub.sends.busy, hub.state("1").returned === true]).toEqual([false, false]);
});

/** A message with a picture of window 2 comes to window 1, whose page cannot make the picture's preview the first `times` times. */
async function pageFails(times: number) {
  hub.open("2", "full");
  hub.show("2", CHAT);
  void putFrom("2", "first", { files: [{ name: "first.png", kind: "image", mime: "image/png", path: null, data: "eA==" }] });
  await open("1");
  const made = vi.spyOn(URL, "createObjectURL");
  for (let time = 0; time < times; time++) made.mockImplementationOnce(() => { throw new Error("no room for the picture"); });
  await act(async () => { hub.show("1", CHAT, true); hub.close("2"); tellWindows(); });
  return made;
}

it("a message is in the composer once, in the same page, when that page failed to put it back before (#7013)", async () => {
  const made = await pageFails(1);
  await until(() => box().value && !hub.sends.busy);
  await pause();
  expect([box().value, chips(), made.mock.calls.length]).toEqual(["first", ["first.png"], 2]);
  made.mockRestore();
});

it("a page that always fails to put a message back stops and says so, and the app keeps the message (#7013)", async () => {
  const made = await pageFails(20);
  await until(() => host.textContent!.includes("no room for the picture") && made.mock.calls.length >= 3);
  await pause();
  const tries = made.mock.calls.length;
  await act(async () => tellWindows());
  await pause();
  expect([tries, made.mock.calls.length, box().value]).toEqual([3, 3, ""]);
  made.mockRestore();
  hub.pageGone("1");
  expect(hub.state("1").returned).toBe(true);
});

it.each([
  ["it never reached the queue", false, ["first"], []],
  ["all three answers were lost", true, [], ["first"]],
] as const)(
  "reconciles a message after three lost confirmations when %s, and another window takes the composer (#7013)",
  async (_, handled, inOther, inFirst) => {
    await open("1");
    await send("first", "first.png");
    lost = { done: true, handled, times: 3 };
    await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
    await until(() => lost!.times === 0 && box().value);
    await pause();
    expect(host.textContent).not.toContain("before this message was sent");
    await otherWindow("3", true);
    const back = (await sendFrom("3", { type: "send-queue/take" })) as { id: string; page: number }[];
    expect(back.map(() => "first")).toEqual(inOther);
    for (const done of [false, true]) {
      if (back.length) await sendFrom("3", { type: "send-queue/restore", ids: back.map(({ id }) => id), page: back[0].page, done });
    }
    await act(async () => { hub.show("3", null); hub.show("1", CHAT, true); tellWindows(); });
    await until(() => !hub.sends.busy && (inFirst.length ? Boolean(box()?.value) : box()?.value === ""));
    await pause();
    expect([box().value ? [box().value] : [], chips()]).toEqual([inFirst, inFirst.length ? ["first.png"] : []]);
    expect(host.textContent!.includes("before this message was sent")).toBe(handled);
    expect(hub.sends.busy).toBe(false);
  },
);

it("keeps a second chat's rejected message when the first chat's confirmation is still open, and puts both back once (#7013)", async () => {
  const otherChat = "thread-1";
  extraChats = [otherChat];
  await open("1");
  await send("first", "first.png");
  lost = { done: true, handled: false, times: 99 };
  await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
  await until(() => lost!.times <= 96 && box().value === "first");
  await pause();
  expect([box().value, chips(), host.textContent!.includes("before this message was sent")]).toEqual(["first", ["first.png"], false]);

  await showChat(otherChat);
  expect([box().value, chips()]).toEqual(["", []]);
  await send("second", "second.png");
  expect(arrived).toHaveLength(2);
  const beforeSecond = lost!.times;
  await act(async () => fromServer({ id: arrived[1].id, error: { code: -1, message: "before this message was sent" } }));
  await until(() => lost!.times <= beforeSecond - 2);
  await pause();
  expect([box().value, chips()]).toEqual(["", []]);

  lost = null;
  await act(async () => tellWindows());
  await until(() => host.textContent!.includes("before this message was sent"));
  await pause();
  expect([box().value, chips()]).toEqual(["second", ["second.png"]]);

  await showChat(CHAT);
  expect([box().value, chips()]).toEqual(["first", ["first.png"]]);
  hub.pageGone("1");
  expect([hub.sends.busy, hub.state("1").returned === true]).toEqual([false, false]);
});

it.each([
  ["stays", false],
  ["moves", true],
] as const)(
  "does not duplicate or strand a message when send-queue/settle loses its answer and the composer %s (#7013)",
  async (_, moves) => {
    await open("1");
    await send("first", "first.png");
    lost = { type: "send-queue/settle", handled: true, times: moves ? 3 : 1 };
    await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
    await until(() => lost!.times === 0 || (moves && Boolean(box()?.value)));
    if (!moves) {
      await until(() => box().value && !hub.sends.busy);
      await pause();
      expect([box().value, chips()]).toEqual(["first", ["first.png"]]);
      hub.pageGone("1");
      expect([hub.sends.busy, hub.state("1").returned === true]).toEqual([false, false]);
      return;
    }
    await pause();
    expect([box()?.value ?? "", chips()]).toEqual(["", []]);
    await otherWindow("3", true);
    await pause();
    expect([box()?.value ?? "", chips()]).toEqual(["", []]);
    const back = (await sendFrom("3", { type: "send-queue/take" })) as { id: string; page: number; words: string }[];
    expect(back.map(({ words }) => words)).toEqual(["first"]);
    for (const done of [false, true]) {
      await sendFrom("3", { type: "send-queue/restore", ids: back.map(({ id }) => id), page: back[0].page, done });
    }
    await act(async () => { hub.show("3", null); hub.show("1", CHAT, true); tellWindows(); });
    await pause();
    expect([box().value, chips(), hub.sends.busy]).toEqual(["", [], false]);
  },
);

async function typeDuringConfirm(before: string, edit: (shown: string) => string): Promise<void> {
  await open("1");
  await send("first");
  await until(() => arrived.length > 0);
  if (before) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), before);
      box().dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  let go = () => {};
  const wait = new Promise<void>((resolve) => { go = resolve; });
  heldBefore = { reached: false, wait, go };
  await act(async () => fromServer({ id: arrived[0].id, error: { code: -1, message: "before this message was sent" } }));
  await until(() => heldBefore!.reached && Boolean(box()?.value));
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), edit(box().value));
    box().dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { hub.open("3", "full"); hub.show("3", CHAT, true); });
  const back = (await sendFrom("3", { type: "send-queue/take" })) as { id: string; page: number; words: string }[];
  expect(back.map(({ words }) => words)).toEqual(["first"]);
  for (const done of [false, true]) {
    await sendFrom("3", { type: "send-queue/restore", ids: back.map(({ id }) => id), page: back[0].page, done });
  }
  await act(async () => heldBefore!.go());
  await pause();
  await act(async () => { hub.show("3", null); hub.show("1", CHAT, true); tellWindows(); });
  await until(() => box() !== null);
  await pause();
}

it.each([
  ["two newlines", "\n\n"],
  ["one newline", "\n"],
  ["a space", " "],
] as const)(
  "the page before keeps only what was typed after restoration into an empty composer when the composer moves: %s (#7013)",
  async (_, gap) => {
    await typeDuringConfirm("", (shown) => `${shown}${gap}typed since`);
    expect([box().value, hub.sends.busy]).toEqual(["typed since", false]);
  },
);

it("keeps the whole text in the page before, allowing a double text, when a rollback cannot tell what the person typed (#7013)", async () => {
  const reset = () => {
    close();
    localStorage.clear();
    [arrived, reservation, up, late, lost, heldBefore] = [[], null, true, null, null, null];
    installMain(dir, other, first);
    if (hub.sends) hub.sends.changed = tellWindows;
  };
  await typeDuringConfirm("typed before", () => "first\n\ntyped anew");
  expect([box().value, hub.sends.busy]).toEqual(["first\n\ntyped anew", false]);
  reset();
  await typeDuringConfirm("first\n\ntyped before", () => "first\n\ntyped before");
  expect([box().value, hub.sends.busy]).toEqual(["first\n\ntyped before", false]);
  reset();
  await typeDuringConfirm("", (shown) => `${shown}ly`);
  expect([box().value, hub.sends.busy]).toEqual(["firstly", false]);
});

it("another account's message is not shown, and a new chat's is listed (#6311)", async () => {
  hub.open("2", "full");
  hub.show("2", CHAT);
  void putFrom("2", "somebody else's", { account: "another account" });
  void putFrom("2", "of a new chat", { chat: null, about: { view: "work", choice: null, projectName: null, place: { folder: dir, project: null, checkout: false, turn: 9, held: null } } });
  await open("1");
  await act(async () => { hub.close("2"); tellWindows(); });
  await until(() => host.textContent!.includes("Not sent"));
  expect(host.textContent).toContain("of a new chat");
  expect([box().value, host.textContent!.includes("somebody else's")]).toEqual(["", false]);
  expect(host.textContent).toContain("thrown away");
});

it.each([[false, "first"], [null, "first"], [true, ""]])("a message the agent had not answered when it ended comes back only if it has not got it: %s (#6311)", async (has, expected) => {
  await open("1");
  await send("first");
  expect(arrived).toHaveLength(1);
  page.has = has;
  await act(async () => { up = false; hub.reset(); say("work://restart", null); });
  await until(() => up && !hub.sends?.busy);
  expect(box().value).toBe(expected);
  expect(arrived).toHaveLength(1);
  if (has === null) expect(host.textContent).toContain("cannot be told");
});
