// @vitest-environment happy-dom
// Every order in which two and three sends to one Work chat can be reserved, stored, accepted or refused while its turn starts
// and ends (tracker #6311). `orders` generates them from a small model of what is wanted: one queue per chat. <App /> is the real
// one; the main process and the server are played here. RAGON_SEND_ORDERS=all plays all of the thousands that three sends have,
// RAGON_SEND_ORDERS=2/4 the second quarter of them; without it a fixed part of them is played.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import * as React from "react";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { installMain, settled, sent, type Sent } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// React notes for every element where it was made, for its warnings: half the time of this file. It stops when it has noted many.
Object.defineProperty((React as unknown as Record<string, object>).__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE,
  "recentlyCreatedOwnerStacks", { get: () => 1e9, set: () => undefined });

const CHAT = "thread-0";
const WORDS = ["first", "second", "third"];
const SINCE = "typed since";

type Request = { id: number; method: string; params: Record<string, unknown> };
/** Something the window waits for: the reservation of the checkout, the storing of a picture, or the server's answer. */
interface Waiting { what: Asked; yes: () => void; no: () => void }
type Asked = "reservation" | "picture" | "turn/start" | "turn/steer" | "thread/queue/add";
/** What happens next: the next message is sent, the one thing that is asked for is answered, the running turn is told of or ends. */
type Step = "send" | `${Asked}: ${"yes" | "no"}` | "turn starts" | "turn ends";
interface Setting {
  sends: number;
  /** A turn runs already when the first message is sent. */
  running: boolean;
  followUp: "queue" | "steer";
  /** The storing of each message's picture is waited for too. */
  pictures: boolean;
  /** How often the running turn may end. */
  ends: number;
}

/**
 * All orders of events for a chat with one queue: only the first message not settled yet asks for anything, and what it asks the
 * server for fits the turn as it stands then.
 */
function* orders(setting: Setting): Generator<Step[]> {
  /** `asked`: what the message on its way waits for; `turn`: "new" until the window is told of it; `queued`: messages the server keeps. */
  interface Model { sent: number; settled: number; asked: Asked | null; turn: "none" | "new" | "told"; queued: number; ends: number }
  function* from(now: Model, steps: Step[]): Generator<Step[]> {
    const then = (step: Step, change: Partial<Model>) => from({ ...now, ...change }, [...steps, step]);
    const request = (): Partial<Model> => (now.turn === "none" ? { asked: "turn/start", turn: "new" } : { asked: setting.followUp === "queue" ? "thread/queue/add" : "turn/steer" });
    const settled = { settled: now.settled + 1, asked: now.settled + 1 < now.sent ? "reservation" as const : null };
    if (now.sent === setting.sends && !now.asked) return yield steps;
    if (now.sent < setting.sends) yield* then("send", { sent: now.sent + 1, asked: now.asked ?? "reservation" });
    if (now.asked) {
      const next = now.asked === "reservation" && setting.pictures ? { asked: "picture" as const }
        : now.asked === "reservation" || now.asked === "picture" ? request()
          : { ...settled, queued: now.queued + (now.asked === "thread/queue/add" && now.turn !== "none" ? 1 : 0) };
      yield* then(`${now.asked}: yes`, next);
      // A server that said the turn started, or ended it, does not refuse the message it began with.
      if (now.asked !== "turn/start") yield* then(`${now.asked}: no`, settled);
      else if (now.turn === "new") yield* then("turn/start: no", { ...settled, turn: "none" });
    }
    if (now.turn === "new") yield* then("turn starts", { turn: "told" });
    // The server starts the next message it keeps itself.
    if (now.turn === "told" && now.ends < setting.ends) yield* then("turn ends", { ends: now.ends + 1, ...(now.queued ? { queued: now.queued - 1 } : { turn: "none" }) });
  }
  yield* from({ sent: 0, settled: 0, asked: null, turn: setting.running ? "told" : "none", queued: 0, ends: 0 }, []);
}

let host: HTMLDivElement;
let root: Root | null = null;
let dir: string;
let followUp: string;
let holding: boolean;
let holdPictures: boolean;
let waiting: Waiting[];
let wrong: string[];
let accepted: { words: string; pictures: string[] }[];
let heard = 0;
let reserved: Set<string>;
let turnSeq = 0;
let server: { turn: string | null; told: boolean; queue: string[] };

const say = (payload: unknown) => {
  window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
};
const turnOf = (id: string, status: string) => ({ id, items: [], status, error: null });
const begin = () => { server.turn = `turn-${++turnSeq}`; server.told = false; };
const tellStarted = () => {
  server.told = true;
  say({ method: "turn/started", params: { threadId: CHAT, turn: turnOf(server.turn!, "inProgress") } });
};
/** The turn ends; the server starts the next queued message itself. */
const end = () => {
  const id = server.turn!;
  server.turn = null;
  say({ method: "turn/completed", params: { threadId: CHAT, turn: turnOf(id, "completed") } });
  if (server.queue.shift() !== undefined) {
    begin();
    tellStarted();
  }
};

/** A message reaches the server: it must fit the turn the window was told of, and come after everything before it was answered. */
function arrives({ id, method, params }: Request): void {
  const input = params.input as { text?: string; path?: string }[];
  const words = input.map((item) => item.text ?? "").join("");
  const pictures = input.flatMap((item) => (item.path ? [path.posix.basename(item.path)] : []));
  const fits = method === "turn/start" ? server.turn === null
    : method === "turn/steer" ? server.turn !== null && params.expectedTurnId === server.turn : server.turn !== null;
  if (!fits) wrong.push(`${method} of ${JSON.stringify(words)} while ${server.turn ?? "no turn"} runs`);
  if (params.threadId !== CHAT) wrong.push(`${JSON.stringify(words)} goes to ${String(params.threadId)}`);
  const starts = method === "turn/start" && server.turn === null;
  if (starts) begin();
  const turn = server.turn;
  waiting.push({
    what: method as Asked,
    yes: () => {
      accepted.push({ words, pictures });
      if (method === "thread/queue/add" && server.turn) server.queue.push(words);
      say({ id, result: starts ? { turn: turnOf(turn!, "inProgress") } : {} });
    },
    no: () => {
      if (starts) server.turn = null;
      say({ id, error: { code: -32000, message: "refused" } });
    },
  });
}

function answer(method: string, params: Record<string, unknown>): unknown {
  const thread = { id: CHAT, preview: CHAT, cwd: dir, createdAt: 1, updatedAt: 1, name: CHAT, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" };
  switch (method) {
    case "thread/list": return { data: [thread], nextCursor: null };
    case "thread/read":
    case "thread/resume": return { thread: { ...thread, id: String(params.threadId) } };
    case "project/list":
    case "permissionProfile/list":
    case "model/list":
    case "thread/queue/list":
    case "collaborationMode/list": return { data: [] };
    case "config/read": return { config: { desktop: { "ragon-worktree-mode": "local" } } };
    case "configRequirements/read": return { requirements: null };
    case "fs/readDirectory": return { entries: [] };
    default: return {};
  }
}

const held = <T,>(what: Asked, value: T) => new Promise<T>((resolve, reject) => {
  waiting.push({ what, yes: () => resolve(value), no: () => reject(new Error(`${what} refused`)) });
});

let reservations = 0;
function first(message: Sent): unknown {
  heard++;
  if (message.type === "git/enclosing") return dir;
  if (message.type.startsWith("git/")) return null;
  if (message.type === "worktree/reservation") {
    if (message.operation !== "use") {
      reserved.delete(String(message.reservation ?? message.id));
      return null;
    }
    const id = `reservation-${++reservations}`;
    const grant = () => { reserved.add(id); return id; };
    return holding ? held("reservation", null).then(grant) : grant();
  }
  if (message.type === "work/attach") {
    const stored = { path: `/pictures/${String(message.name)}` };
    return holdPictures ? held("picture", stored) : stored;
  }
  return undefined;
}

async function other(message: Sent): Promise<unknown> {
  switch (message.type) {
    case "prefs/read": return { welcomed: true, followUp };
    case "prefs/write": return message.values;
    case "work/start": return { served_model: "test-model", started: true, ask_root: path.join(dir, "ask") };
    case "work/target": return { cwd: null };
    case "env/list": return { found: [], problems: [] };
    case "app/home": return path.join(dir, "elsewhere");
    case "folder/check": return true;
    case "project/knowledge-list": return [];
    case "work/send": {
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      if (["turn/start", "turn/steer", "thread/queue/add"].includes(request.method)) arrives(request);
      else queueMicrotask(() => say({ id: request.id, result: answer(request.method, request.params) }));
      return undefined;
    }
    default: return message.type.startsWith("cloud/") ? { enabled: false, environments: [], tasks: [], cursor: null } : null;
  }
}

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: unknown) => (String(url).endsWith("/ragon/v1/setup")
    ? new Response(JSON.stringify({ accounts: false, local: true })) : new Response("{}", { status: 404 })));
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-send-order-")));
  installMain(dir, other, first);
});

afterEach(async () => {
  close();
  await settled();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
  fs.rmSync(dir, { recursive: true, force: true });
});

const box = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
const chips = () => [...host.querySelectorAll(".attachment-name")].map((name) => name.textContent);
/** Until the window has nothing more to do without an answer. */
async function quiet(): Promise<void> {
  for (let before = -1, round = 0; before !== heard + waiting.length; round++) {
    if (round > 100) throw new Error(`never quiet: ${sent.slice(-5).map((message) => JSON.stringify(message).slice(0, 200)).join(" | ")}`);
    before = heard + waiting.length;
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  }
}
const write = (text: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), text);
  box().setSelectionRange(text.length, text.length);
  box().dispatchEvent(new Event("input", { bubbles: true }));
});
const paste = (name: string) => act(() => {
  box().dispatchEvent(Object.assign(new Event("paste", { bubbles: true, cancelable: true }), {
    clipboardData: { files: [new File(["x"], name, { type: "image/png" })], getData: () => "" },
  }));
});
const enter = () => act(() => {
  box().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
});

function close(): void {
  if (!root) return;
  const open = root;
  root = null;
  act(() => open.unmount());
  host.remove();
  sent.length = 0;
}

async function shown(what: () => unknown): Promise<void> {
  for (const until = Date.now() + 10_000; !what(); await quiet()) if (Date.now() > until) throw new Error(`not on screen: ${host.textContent}`);
}

/** A fresh window with the chat in front. */
async function open(): Promise<void> {
  close();
  holding = holdPictures = false;
  waiting = [];
  reserved = new Set();
  server = { turn: null, told: false, queue: [] };
  host = document.body.appendChild(document.createElement("div"));
  window.location.hash = "#work";
  const { App } = await import("./App");
  root = createRoot(host);
  await act(async () => root!.render(<App />));
  const row = () => [...host.querySelectorAll<HTMLElement>(".project:not(.permanent) .thread-title, .project:not(.permanent) .thread")]
    .find((element) => element.textContent?.includes(CHAT));
  await shown(row);
  await act(async () => row()!.click());
  await shown(() => sent.some(({ message }) => (message as Request | undefined)?.method === "thread/goal/get"));
}

const parts = (words: string) => words.split("\n\n").filter(Boolean);

/** Every message typed so far is with the server or in the composer, once, in the order typed, and its picture with it. */
function check(typed: string[], last: boolean): void {
  const held = parts(box().value);
  const draft = held.filter((word) => word !== SINCE);
  if (last && held.at(-1) !== SINCE) wrong.push("what was typed since is not at the end of the composer");
  const inOrder = (words: string[]) => words.every((word, index) => index === 0 || typed.indexOf(words[index - 1]) < typed.indexOf(word));
  const taken = accepted.map(({ words }) => parts(words));
  if ([...taken.flat(), ...draft].sort().join() !== [...typed].sort().join() || !inOrder(draft) || !taken.every(inOrder) || !inOrder(taken.map((words) => words.at(-1)!))
    || [...accepted, { words: draft.join("\n\n"), pictures: chips() }].some(({ words, pictures }) => pictures.join() !== parts(words).map((word) => `${word}.png`).join())) {
    wrong.push(`typed: ${typed.join()}; with the server: ${JSON.stringify(accepted)}; in the composer: ${JSON.stringify(box().value)}, ${chips().join() || "no picture"}`);
  }
}

/** Plays one order, and lists what was wrong. */
async function play(setting: Setting, steps: Step[]): Promise<string[]> {
  [waiting, wrong, accepted, heard] = [[], [], [], 0];
  if (setting.running) {
    begin();
    act(tellStarted);
  }
  [holding, holdPictures] = [true, setting.pictures];
  const typed: string[] = [];
  for (const step of steps) {
    if (step === "send") {
      const word = WORDS[typed.length];
      // Written after what came back, if anything did: it goes with this one then.
      await write([...parts(box().value), word].join("\n\n"));
      await paste(`${word}.png`);
      await enter();
      typed.push(word);
      if (typed.length === setting.sends) await write([...parts(box().value), SINCE].join("\n\n"));
    } else if (step === "turn starts") act(tellStarted);
    else if (step === "turn ends") act(end);
    else {
      const [asked, reply] = step.split(": ");
      // A message that took back what was refused has more than one picture: they are stored side by side.
      const found = [...new Set(waiting.map(({ what }) => what))].join(", ");
      if (waiting.length > 1 && found !== "picture") wrong.push("more than one answer is waited for");
      if (found !== asked) wrong.push(`before "${step}" the window waits for ${found || "nothing"}`);
      if (wrong.length) break;
      const [{ yes, no }, ...rest] = waiting.splice(0);
      await act(async () => { for (const also of rest) also.yes(); (reply === "yes" ? yes : no)(); });
    }
    await quiet();
    if (!waiting.length) check(typed, typed.length === setting.sends);
    if (wrong.length) break;
  }
  // The next order starts with an idle chat and an empty composer.
  [holding, holdPictures] = [false, false];
  const before = wrong.length;
  while (waiting.length) {
    await act(async () => { for (const { yes } of waiting.splice(0)) yes(); });
    await quiet();
  }
  if (before) check(typed, false);
  else if (reserved.size) wrong.push("the checkout is still reserved");
  server.queue = [];
  act(() => {
    if (server.turn && !server.told) tellStarted();
    if (server.turn) end();
  });
  await write("");
  while (chips().length) act(() => host.querySelector(".attachment-name")!.closest(".attachment")!.querySelector("button")!.click());
  return wrong;
}

/** Plays every order in which `pick` is true for its number, and lists the wrong ones; after `enough` of them it stops. */
async function playAll(setting: Setting, pick: (number: number) => boolean, enough = 5): Promise<{ played: number; wrong: string[] }> {
  followUp = setting.followUp;
  const bad: string[] = [];
  let played = 0;
  let number = 0;
  await open();
  for (const steps of orders(setting)) {
    if (!pick(number++)) continue;
    const found = await play(setting, steps);
    played++;
    if (found.length && bad.push(`${steps.join("; ")} => ${found.join("; ")}`) === enough) break;
    // A wrong order may leave something behind, and a chat with many turns is slow to draw.
    if (found.length || played % 20 === 0) await open();
  }
  return { played, wrong: bad };
}

const ORDERS = process.env.RAGON_SEND_ORDERS ?? "";
const PART = /^(\d+)\/(\d+)$/.exec(ORDERS);
/** Which orders are played: by default one in `every`, a prime, so that every kind of step is among them. */
const wanted = (every: number) => (number: number) =>
  (ORDERS === "all" || (PART ? number % Number(PART[2]) === Number(PART[1]) - 1 : number % every === 0));

async function playSettings(settings: Setting[], every: number): Promise<void> {
  for (const setting of settings) {
    const { played, wrong: found } = await playAll(setting, wanted(every));
    if (ORDERS) console.log(`${JSON.stringify(setting)}: ${played} orders played`);
    expect(found).toEqual([]);
    expect(played).toBeGreaterThan(0);
  }
}

describe("sends to one chat", { timeout: ORDERS ? 3_600_000 : 240_000 }, () => {
  it.fails("reach the server or come back in the order typed, with their pictures: two sends, every order of events (bug #6311)", () => playSettings([
    { sends: 2, running: false, followUp: "queue", pictures: true, ends: 1 },
    { sends: 2, running: true, followUp: "queue", pictures: true, ends: 1 },
    { sends: 2, running: false, followUp: "steer", pictures: false, ends: 2 },
    { sends: 2, running: true, followUp: "steer", pictures: false, ends: 2 },
  ], 7));

  it.fails("reach the server or come back in the order typed, with their pictures: three sends, every order of events (bug #6311)", () => playSettings([
    { sends: 3, running: false, followUp: "queue", pictures: false, ends: 1 },
    { sends: 3, running: true, followUp: "queue", pictures: false, ends: 1 },
  ], 97));
});
