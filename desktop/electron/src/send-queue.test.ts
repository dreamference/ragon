// The app's one send queue (send-queue.ts) as the main process uses it, through WindowHub: two windows, their closing, lost answers (tracker #6311).
import { beforeEach, expect, it, vi } from "vitest";

import { MAYBE_DONE, MAYBE_SENT, WINDOW_CLOSED, type QueuedMessage, type ReturnedMessage, type SendQueueMessage, type SendTurn, type Settled } from "./send-queue";
import { COMPOSER_METHODS, WindowHub } from "./windows";

const CHAT = "chat-1";
let hub: WindowHub;
let lookUp: ReturnType<typeof vi.fn<(chat: string, id: string) => Promise<boolean | null>>>;
let turns: string[];

beforeEach(() => {
  hub = new WindowHub();
  for (const id of ["1", "2"]) {
    hub.open(id, "full");
    hub.show(id, CHAT);
  }
  lookUp = vi.fn(async () => null);
  turns = [];
  hub.outgoing("1", { id: 0, method: "initialize" });
  hub.incoming({ id: tagged("1", 0), result: {} });
});

const tagged = (window: string, id: number) => (hub.outgoing(window, { id, method: "thread/list" }).send as { id: string }).id;
const say = <T>(window: string, message: SendQueueMessage) => hub.sends.handle(window, message, lookUp) as Promise<T>;
const put = (window: string, id: string, more: Partial<QueuedMessage> = {}) => say<SendTurn>(window, { type: "send-queue/put",
  message: { id, chat: CHAT, account: "a", incognito: false, message: true, words: id, files: [], about: null, ...more } }).then((turn) => { turns.push(id); return turn; });
const settle = (window: string, id: string, error?: string | null) => say<Settled>(window, { type: "send-queue/settle", id, ...(error === undefined ? {} : { error }) });
/** As a page does it: it takes them, asks which it may put back, and says when it has. */
const take = async (window: string) => {
  const back = await say<ReturnedMessage[]>(window, { type: "send-queue/take" });
  for (const done of [false, true]) if (back.length) expect(await restore(window, back, done)).toEqual(back.map(({ id }) => id));
  return back.map(({ id, error }) => [id, error]);
};
const told = (window: string) => hub.state(window).returned === true;
const request = (id: string, method = "turn/start", threadId = CHAT) => ({ id: 7, method, params: { threadId, input: [], clientUserMessageId: id } });
/** Sends it, and answers the id the server sees. */
const ask = (window: string, id: string, method?: string) => (hub.outgoing(window, request(id, method)).send as { id: string }).id;
const started = (id: string, turn = "turn-1") => hub.incoming({ id, result: { turn: { id: turn, status: "inProgress" } } });
const rest = () => new Promise((resolve) => setTimeout(resolve, 0));
const takeOver = () => hub.show("2", CHAT, true);

it("keeps the order of Enter when another window takes the composer, and tells it of the turn that runs (#6311)", async () => {
  await put("1", "A");
  takeOver();
  const second = put("2", "B");
  await rest();
  expect(turns).toEqual(["A"]);
  started(ask("1", "A"));
  await settle("1", "A");
  await expect(second).resolves.toEqual({ turn: "turn-1" });
  await settle("2", "B");
  hub.incoming({ method: "turn/completed", params: { threadId: CHAT, turn: { id: "turn-1" } } });
  await expect(put("2", "C")).resolves.toEqual({ turn: null });
});

it("does not take a turn for running whose end was heard before the answer that it started (#6311)", async () => {
  await put("1", "A");
  const asked = ask("1", "A");
  hub.incoming({ method: "turn/completed", params: { threadId: CHAT, turn: { id: "turn-1" } } });
  started(asked);
  await settle("1", "A");
  await expect(put("1", "B")).resolves.toEqual({ turn: null });
});

it("lets only that message through after the composer was taken, once, and nothing else (#6311)", async () => {
  await put("1", "A");
  void put("1", "A2");
  takeOver();
  for (const method of COMPOSER_METHODS) {
    expect(() => hub.outgoing("1", { id: 1, method, params: { threadId: CHAT, input: [] } }), method).toThrow("another window");
    expect(() => hub.outgoing("1", request("unknown", method)), method).toThrow("another window");
    if (!["turn/start", "turn/steer", "thread/queue/add"].includes(method)) expect(() => hub.outgoing("1", request("A", method)), method).toThrow("turn");
  }
  expect(() => hub.outgoing("2", request("A"))).toThrow("turn");
  expect(() => hub.outgoing("1", request("A2"))).toThrow("turn");
  hub.show("2", "chat-2");
  expect(() => hub.outgoing("1", request("A", "turn/start", "chat-2"))).toThrow("turn");
  hub.show("2", CHAT, true);
  ask("1", "A");
  expect(() => hub.outgoing("1", request("A"))).toThrow("turn");
  await expect(put("1", "late")).rejects.toThrow("another window");
});

it("gives what a closed window had not sent to the window with the composer, in order, and the next one its turn (#6311)", async () => {
  const files = [{ name: "a.png", kind: "image" as const, mime: "image/png", path: null }];
  await put("1", "A", { files });
  await say("1", { type: "send-queue/files", id: "A", files: [{ ...files[0], data: "eA==" }] });
  void put("1", "B");
  takeOver();
  const third = put("2", "C");
  hub.close("1");
  await third;
  expect(turns).toEqual(["A", "C"]);
  // Together, when the chat's queue is empty.
  expect(told("2")).toBe(false);
  const { back } = await settle("2", "C");
  expect(back.map(({ id, error }) => [id, error])).toEqual([["A", WINDOW_CLOSED], ["B", WINDOW_CLOSED]]);
  expect(back[0].files).toEqual([{ ...files[0], data: "eA==" }]);
  expect(hub.sends.busy).toBe(false);
});

it("keeps it until a window shows the chat, and a new chat's for the full window in front (#6311)", async () => {
  hub.show("2", null);
  await put("1", "A");
  await put("1", "new", { chat: null });
  await put("1", "gone", { chat: null, incognito: true });
  await put("1", "command", { chat: "chat-3", message: false });
  hub.close("1");
  expect(await take("2")).toEqual([["new", WINDOW_CLOSED]]);
  hub.show("2", CHAT);
  expect(told("2")).toBe(true);
  expect(await take("2")).toEqual([["A", WINDOW_CLOSED]]);
  hub.show("2", "chat-3");
  expect(await take("2")).toEqual([["command", MAYBE_DONE]]);
  expect(hub.sends.busy).toBe(false);
});

it("waits for the server's answer to what a closed window had on its way (#6311)", async () => {
  const other = "chat-2";
  await put("1", "A");
  await put("1", "B", { chat: other });
  const yes = ask("1", "A");
  const no = (hub.outgoing("1", { ...request("B", "turn/start", other), id: 8 }).send as { id: string }).id;
  takeOver();
  const next = put("2", "C");
  hub.close("1");
  await rest();
  expect(turns).toEqual(["A", "B"]);
  started(yes);
  await next;
  hub.incoming({ id: no, error: { message: "refused" } });
  expect((await settle("2", "C")).back).toEqual([]);
  hub.show("2", other);
  expect(await take("2")).toEqual([["B", "refused"]]);
});

it("does not give back what the server has, whatever its window says or when it closes (#6311)", async () => {
  await put("1", "A");
  started(ask("1", "A"));
  expect(await settle("1", "A", "something after it")).toEqual({ back: [], unsure: false });
  await put("1", "B");
  hub.incoming({ id: ask("1", "B", "thread/queue/add"), result: {} });
  hub.close("1");
  expect(hub.sends.busy).toBe(false);
});

it.each([[true, []], [false, [["A", expect.stringContaining("before it had")]]], [null, [["A", MAYBE_SENT]]]] as const)(
  "looks up what the server had not answered when it ended: %s (#6311)", async (has, expected) => {
    await put("1", "A");
    const waiting = put("1", "B");
    ask("1", "A");
    hub.reset();
    expect(await settle("1", "A", "the server ended")).toEqual({ back: [], unsure: true });
    await waiting;
    expect((await settle("1", "B", "no server")).back.map(({ id }) => id)).toEqual(["B"]);
    // Nobody can say before the next server is there.
    expect(told("1")).toBe(false);
    expect(await take("1")).toEqual([]);
    expect(lookUp).not.toHaveBeenCalled();
    const changed = vi.spyOn(hub.sends, "changed");
    lookUp.mockResolvedValue(has);
    hub.incoming({ id: (hub.outgoing("1", { id: 9, method: "initialize" }).send as { id: string }).id, result: {} });
    expect(changed).toHaveBeenCalled();
    expect(told("1")).toBe(true);
    expect(await take("1")).toEqual(expected);
    expect(lookUp).toHaveBeenCalledExactlyOnceWith(CHAT, "A");
  });

it("looks it up too when its window was closed before or after the server ended, or closes during the look-up (#6311)", async () => {
  await put("1", "A");
  ask("1", "A");
  hub.close("1");
  hub.reset();
  hub.incoming({ id: (hub.outgoing("2", { id: 9, method: "initialize" }).send as { id: string }).id, result: {} });
  let answer = (_: boolean) => {};
  lookUp.mockReturnValue(new Promise((resolve) => { answer = resolve; }));
  const taking = take("2");
  hub.open("3", "full");
  hub.show("3", CHAT);
  hub.close("2");
  answer(false);
  expect(await taking).toEqual([]);
  expect(await take("3")).toEqual([["A", expect.stringContaining("before it had")]]);
});

/** A message the server may have, its window asking for it: the look-up runs until `answer`. */
async function takeDuringLookUp(more: Partial<QueuedMessage> = {}) {
  await put("1", "A", more);
  ask("1", "A");
  hub.reset();
  await settle("1", "A", "ended");
  hub.incoming({ id: (hub.outgoing("1", { id: 9, method: "initialize" }).send as { id: string }).id, result: {} });
  let answer = (_: boolean) => {};
  lookUp.mockReturnValue(new Promise((resolve) => { answer = resolve; }));
  const taking = take("1");
  await rest();
  expect(lookUp).toHaveBeenCalledTimes(1);
  return { taking, answer };
}

it.each([["its page is loaded again", "1", () => hub.pageGone("1")], ["another window takes the composer", "2", takeOver]] as const)(
  "gives a message once, to the page with the composer, when during the look-up %s (#7013)", async (_, now, change) => {
    const { taking, answer } = await takeDuringLookUp();
    change();
    expect(told(now)).toBe(true);
    answer(false);
    expect(await taking).toEqual([]);
    expect(await take(now)).toEqual([["A", expect.stringContaining("before it had")]]);
    expect([await take("1"), await take("2")]).toEqual([[], []]);
    expect(hub.sends.busy).toBe(false);
  });

it("gives a message once when its page asks twice during the look-up (#7013)", async () => {
  const { taking, answer } = await takeDuringLookUp();
  const again = take("1");
  answer(false);
  expect([...await taking, ...await again]).toEqual([["A", expect.stringContaining("before it had")]]);
});

it("does not keep an incognito message whose page is loaded again during the look-up (#7013)", async () => {
  const { taking, answer } = await takeDuringLookUp({ incognito: true });
  hub.pageGone("1");
  answer(false);
  await taking;
  expect(await take("1")).toEqual([]);
  expect(hub.sends.busy).toBe(false);
});

const offered = {
  "the answer to its own message": async () => {
    await put("1", "A");
    return (await settle("1", "A", "refused")).back;
  },
  "the answer to its question what came back": async () => {
    hub.show("1", CHAT, true);
    hub.open("3", "full");
    hub.show("3", CHAT);
    await put("3", "A", { chat: null });
    await say("3", { type: "send-queue/join", id: "A", chat: CHAT });
    hub.close("3");
    return say<ReturnedMessage[]>("1", { type: "send-queue/take" });
  },
};
/** The page says that it puts these back now, and then that it has, or (null) could not: what it may, what counted, what is offered anew. */
const restore = (window: string, back: ReturnedMessage[], done: boolean | null = false) =>
  say<string[]>(window, { type: "send-queue/restore", ids: back.map(({ id }) => id), page: back[0]?.page ?? 0, done });
const changes = [["its page is loaded again", "1", () => hub.pageGone("1")], ["another window takes the composer", "2", takeOver]] as const;

it.each(Object.keys(offered).flatMap((way) => changes.map((change) => [way, ...change] as const)))(
  "keeps a message until its page has it: %s is not read yet when %s (#7013)", async (way, _, now, change) => {
    const late = await offered[way as keyof typeof offered]();
    expect(late.map(({ id }) => id)).toEqual(["A"]);
    change();
    expect(told(now)).toBe(true);
    const back = await say<ReturnedMessage[]>(now, { type: "send-queue/take" });
    expect(back.map(({ id }) => id)).toEqual(["A"]);
    // The page before reads its answer only now.
    expect(await restore("1", late)).toEqual([]);
    expect(await restore("1", late, true)).toEqual([]);
    expect(await restore(now, back)).toEqual(["A"]);
    expect(await restore(now, back, true)).toEqual(["A"]);
    hub.pageGone(now);
    expect([await take("1"), await take("2"), hub.sends.busy]).toEqual([[], [], false]);
  });

it("gives a message again when its page is loaded again while it puts it back, and not to the page before (#7013)", async () => {
  const late = await offered["the answer to its own message"]();
  expect(await restore("1", late)).toEqual(["A"]);
  hub.pageGone("1");
  const back = await say<ReturnedMessage[]>("1", { type: "send-queue/take" });
  expect(back.map(({ id }) => id)).toEqual(["A"]);
  expect(await restore("1", late, true)).toEqual([]);
  expect(await restore("1", back)).toEqual(["A"]);
});

it("gives a message again to the page that was refused it, when the composer is back there (#7013)", async () => {
  const late = await offered["the answer to its own message"]();
  takeOver();
  expect(await restore("1", late)).toEqual([]);
  hub.show("1", CHAT, true);
  expect([told("1"), hub.sends.busy]).toEqual([true, true]);
  expect(await take("1")).toEqual([["A", "refused"]]);
  expect(hub.sends.busy).toBe(false);
});

it("lets a page put a message back once (#7013)", async () => {
  const back = await offered["the answer to its own message"]();
  expect(await restore("1", back, true)).toEqual([]);
  expect([await restore("1", back), await restore("1", back)]).toEqual([["A"], []]);
  expect(await restore("1", back, true)).toEqual(["A"]);
  expect([told("1"), hub.sends.busy]).toEqual([false, false]);
});

it.each([["before", true], ["after", false]] as const)(
  "gives a message to the window that takes the composer while the page before puts it back, %s that one says it has (#7013)", async (_, first) => {
    const late = await offered["the answer to its own message"]();
    expect(await restore("1", late)).toEqual(["A"]);
    takeOver();
    expect([told("1"), told("2"), hub.sends.busy]).toEqual([false, true, true]);
    if (first) expect(await take("2")).toEqual([["A", "refused"]]);
    expect(await restore("1", late, true)).toEqual([]);
    if (!first) expect(await take("2")).toEqual([["A", "refused"]]);
    expect([await take("1"), await take("2"), hub.sends.busy]).toEqual([[], [], false]);
  });

it("leaves a message with the page that puts it back when its chat is in no window then (#7013)", async () => {
  const late = await offered["the answer to its own message"]();
  expect(await restore("1", late)).toEqual(["A"]);
  hub.show("2", null);
  hub.show("1", null);
  expect(await restore("1", late, true)).toEqual(["A"]);
  expect(hub.sends.busy).toBe(false);
});

it.each([["was allowed to", [false]], ["was not answered whether it may", []]] as const)(
  "offers a message anew to a page that is still there, %s and could not put it back (#7013)", async (_, steps) => {
    const changed = vi.fn();
    hub.sends.changed = changed;
    const late = await offered["the answer to its own message"]();
    for (const done of steps) expect(await restore("1", late, done)).toEqual(["A"]);
    changed.mockClear();
    expect([told("1"), await restore("1", late, null), told("1")]).toEqual([false, ["A"], true]);
    expect(changed).toHaveBeenCalled();
    expect(await restore("1", late, true)).toEqual([]);
    expect(await take("1")).toEqual([["A", "refused"]]);
  });

it("answers a page again that did not hear that it has the message now, and no other one (#7013)", async () => {
  const late = await offered["the answer to its own message"]();
  await restore("1", late);
  expect([await restore("1", late, true), await restore("1", late, true), await restore("1", late, null)]).toEqual([["A"], ["A"], []]);
  expect([await restore("2", late, true), told("1"), hub.sends.busy]).toEqual([[], false, false]);
  hub.pageGone("1");
  expect(await restore("1", late, true)).toEqual([]);
});

it("offers a message to a page three times, and keeps it for the next one then (#7013)", async () => {
  let back = await offered["the answer to its own message"]();
  for (let time = 1; time <= 3; time++) {
    expect(await restore("1", back)).toEqual(["A"]);
    await restore("1", back, null);
    expect([told("1"), hub.sends.busy]).toEqual([time < 3, true]);
    back = await say<ReturnedMessage[]>("1", { type: "send-queue/take" });
    expect(back.length).toBe(time < 3 ? 1 : 0);
  }
  takeOver();
  expect(told("2")).toBe(true);
  hub.show("2", null);
  hub.pageGone("1");
  hub.show("1", CHAT, true);
  expect(await take("1")).toEqual([["A", "refused"]]);
});

it("does not take a message from the window that has the composer when the page before could not put it back (#7013)", async () => {
  const late = await offered["the answer to its own message"]();
  await restore("1", late);
  takeOver();
  const back = await say<ReturnedMessage[]>("2", { type: "send-queue/take" });
  expect(await restore("2", back)).toEqual(["A"]);
  expect(await restore("1", late, null)).toEqual([]);
  expect(await restore("2", back, true)).toEqual(["A"]);
});

it("settles by the server's answer alone what the page before had on its way (#6311)", async () => {
  await put("1", "A");
  const asked = ask("1", "A");
  const next = put("2", "B").catch(() => "refused");
  hub.pageGone("1");
  // The new page of the same window.
  const again = put("1", "C");
  await rest();
  expect(turns).toEqual(["A"]);
  started(asked);
  await expect(again).resolves.toEqual({ turn: "turn-1" });
  expect((await settle("1", "C")).back).toEqual([]);
  await expect(next).resolves.toBe("refused");
  await put("1", "D");
  const lost = ask("1", "D");
  hub.pageGone("1");
  hub.incoming({ id: lost, error: { message: "refused" } });
  expect(await take("1")).toEqual([["D", "refused"]]);
});

it("gives a request that did not go out its turn back (#6311)", async () => {
  await put("1", "A");
  hub.sends.notAsked(ask("1", "A"));
  ask("1", "A");
  hub.close("1");
  hub.sends.notAsked("1␟7");
  expect(await take("2")).toEqual([["A", WINDOW_CLOSED]]);
});

it("makes what is sent to a new chat wait for the message that started it (#6311)", async () => {
  await put("1", "A", { chat: null });
  await say("1", { type: "send-queue/join", id: "A", chat: "chat-new" });
  const next = put("1", "B", { chat: "chat-new" });
  await rest();
  expect(turns).toEqual(["A"]);
  await settle("1", "A");
  await next;
  // Another window cannot end it.
  await settle("2", "B");
  expect(hub.sends.has("chat-new")).toBe(true);
});

it("answers settle again when its first answer was lost, unless the composer moved or the page reloaded (#7013)", async () => {
  await put("1", "A");
  expect((await settle("1", "A", "refused")).back.map(({ id }) => id)).toEqual(["A"]);
  const again = await settle("1", "A", "refused");
  expect(again.back.map(({ id }) => id)).toEqual(["A"]);
  expect(await restore("1", again.back)).toEqual(["A"]);
  expect(await restore("1", again.back, true)).toEqual(["A"]);
  expect([await settle("1", "A", "refused"), hub.sends.busy]).toEqual([{ back: [], unsure: false }, false]);

  await put("1", "B");
  expect((await settle("1", "B", "refused")).back.map(({ id }) => id)).toEqual(["B"]);
  takeOver();
  expect(await settle("1", "B", "refused")).toEqual({ back: [], unsure: false });
  expect([told("2"), await take("2"), hub.sends.busy]).toEqual([true, [["B", "refused"]], false]);

  hub.show("1", CHAT, true);
  await put("1", "C");
  expect((await settle("1", "C", "refused")).back.map(({ id }) => id)).toEqual(["C"]);
  hub.pageGone("1");
  expect(await settle("1", "C", "refused")).toEqual({ back: [], unsure: false });
  expect([await take("1"), hub.sends.busy]).toEqual([[["C", "refused"]], false]);

  await put("1", "D");
  ask("1", "D");
  hub.reset();
  expect(await settle("1", "D", "ended")).toEqual({ back: [], unsure: true });
  expect(await settle("1", "D", "ended")).toEqual({ back: [], unsure: true });
});
