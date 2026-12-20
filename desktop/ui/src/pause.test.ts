// A session whose node is unreachable, as the primary's router reports it (S25): the thread stands
// on systemError and keeps the retrying line (reason and since when) until the node is back; the
// list marks it paused from the status, never from the text; a failure that names no turn never
// makes an empty running turn.

import { describe, expect, it } from "vitest";

import type { ServerNotification } from "./protocol/ServerNotification";
import type { Thread } from "./protocol/v2/Thread";
import { initialState, pauseLine, reduce, rowMark, type Action, type WorkState } from "./store";

function thread(id: string, extra: Partial<Thread> = {}): Thread {
  return {
    id, cwd: "/work", updatedAt: 1, createdAt: 1, recencyAt: null, ephemeral: false, parentThreadId: null,
    preview: "", name: null, turns: [], status: { type: "idle" }, model: "m", modelProvider: "p",
    ...extra,
  } as unknown as Thread;
}

const note = (method: string, params: object): Action =>
  ({ type: "notification", notification: { method, params } as unknown as ServerNotification });

const run = (actions: Action[], state: WorkState = initialState): WorkState => actions.reduce(reduce, state);

const PAUSED = "Paused: node node-b is unreachable since 14:05 UTC. Your input is kept and runs when the node returns.";
const systemError = (threadId: string) => note("thread/status/changed", { threadId, status: { type: "systemError" } });
const retrying = (threadId: string, turnId: string, message = PAUSED) =>
  note("error", { threadId, turnId, willRetry: true, error: { message, codexErrorInfo: null, additionalDetails: null } });
const failed = (threadId: string, turnId: string, message: string) =>
  note("error", { threadId, turnId, willRetry: false, error: { message, codexErrorInfo: null, additionalDetails: null } });

const opened = run([{ type: "threads", list: [thread("t1"), thread("t2")] }]);
const withTurn = run([note("turn/started", { threadId: "t1", turn: { id: "u1", status: "inProgress", items: [], error: null } })], opened);

describe("a paused session", () => {
  it("keeps the router's line while it stands on systemError, and no turn gets an error", () => {
    const paused = run([systemError("t1"), retrying("t1", "u1")], withTurn);
    const view = paused.threads.t1;
    expect(pauseLine(view)).toEqual({ message: PAUSED, retrying: true });
    expect(view.turns.map((turn) => turn.error)).toEqual([null]);
    expect(rowMark(view, view.thread)).toBe("paused");
    expect(rowMark(paused.threads.t2, paused.threads.t2.thread)).toBeNull();
  });

  it("with no turn seen (turnId \"\") makes no empty turn", () => {
    const paused = run([systemError("t2"), retrying("t2", "")], opened);
    expect(paused.threads.t2.turns).toEqual([]);
    expect(pauseLine(paused.threads.t2)?.message).toBe(PAUSED);
  });

  it("drops the line when the node is back and the thread leaves systemError", () => {
    const paused = run([systemError("t1"), retrying("t1", "u1")], withTurn);
    const back = run([note("thread/status/changed", { threadId: "t1", status: { type: "idle" } })], paused);
    expect(pauseLine(back.threads.t1)).toBeNull();
    expect(back.threads.t1.pause).toBeNull();
    // A later failure of the thread does not bring the old line back.
    expect(pauseLine(run([systemError("t1")], back).threads.t1)).toBeNull();
  });

  it("keeps the line across a list refresh and a reopen that still say systemError", () => {
    const paused = run([systemError("t1"), retrying("t1", "u1")], withTurn);
    const listed = run([{ type: "threads", list: [thread("t1", { status: { type: "systemError" }, name: "Paused since 14:05 UTC (node node-b unreachable): t" })] }], paused);
    expect(pauseLine(listed.threads.t1)?.message).toBe(PAUSED);
    const reopened = run([{ type: "opened", thread: thread("t1", { status: { type: "systemError" } }) }], listed);
    expect(pauseLine(reopened.threads.t1)?.message).toBe(PAUSED);
    const resumed = run([{ type: "opened", thread: thread("t1", { status: { type: "idle" } }) }], listed);
    expect(pauseLine(resumed.threads.t1)).toBeNull();
  });
});

describe("retries and failures that are not a pause", () => {
  it("a retry while the thread runs shows nothing (Codex's own stream retry)", () => {
    const state = run([note("thread/status/changed", { threadId: "t1", status: { type: "active", activeFlags: [] } }), retrying("t1", "u1", "Reconnecting... 1/5")], withTurn);
    expect(pauseLine(state.threads.t1)).toBeNull();
    expect(rowMark(state.threads.t1, state.threads.t1.thread)).toBe("running");
  });

  it("an ordinary failure marks the row stopped, not paused", () => {
    const state = run([systemError("t1"), failed("t1", "u1", "the model server stopped")], withTurn);
    expect(state.threads.t1.turns[0].error?.message).toBe("the model server stopped");
    expect(pauseLine(state.threads.t1)).toBeNull();
    expect(rowMark(state.threads.t1, state.threads.t1.thread)).toBe("stopped");
  });

  it("a failure after a pause with no turn replaces the line and no longer says paused", () => {
    const paused = run([systemError("t2"), retrying("t2", "")], opened);
    const state = run([failed("t2", "", "Node node-b is back, but this session could not be reopened: gone")], paused);
    expect(state.threads.t2.turns).toEqual([]);
    expect(pauseLine(state.threads.t2)).toEqual({ message: "Node node-b is back, but this session could not be reopened: gone", retrying: false });
    expect(rowMark(state.threads.t2, state.threads.t2.thread)).toBe("stopped");
  });

  it("a failure with no turn on a thread that does not stand on an error is a notice", () => {
    const state = run([failed("t2", "", "the answer given meanwhile was not delivered")], opened);
    expect(state.threads.t2.turns).toEqual([]);
    expect(state.notices).toEqual(["the answer given meanwhile was not delivered"]);
  });

  it("a row the window never loaded is marked from its listed status", () => {
    expect(rowMark(undefined, thread("x", { status: { type: "systemError" } }))).toBe("stopped");
    expect(rowMark(undefined, thread("x"))).toBeNull();
  });
});

describe("a paused session whose node is back", () => {
  const paused = run([systemError("t1"), retrying("t1", "u1")], withTurn);
  const back = run([note("thread/status/changed", { threadId: "t1", status: { type: "idle" } })], paused);

  it("no longer runs here and is read again", () => {
    expect(back.threads.t1.activeTurnId).toBeNull();
    expect(back.threads.t1.stale).toBe(true);
    expect(rowMark(back.threads.t1, back.threads.t1.thread)).toBeNull();
  });

  it("the read lays the node's turns over, the selection unchanged, and is no longer stale", () => {
    const selected = run([{ type: "select", threadId: "t2" }], back);
    const turn = { id: "u1", status: "completed", items: [], error: null, startedAt: 1, completedAt: 2, durationMs: 1000 };
    const read = run([{ type: "reread", thread: thread("t1", { turns: [turn] } as unknown as Partial<Thread>) }], selected);
    expect(read.selected).toBe("t2");
    expect(read.threads.t1.turns.map((entry) => entry.status)).toEqual(["completed"]);
    expect(read.threads.t1.stale).toBeFalsy();
  });

  it("a turn the node no longer lists was lost with it: interrupted, not running for ever", () => {
    const read = run([{ type: "reread", thread: thread("t1") }], back);
    expect(read.threads.t1.turns.map((entry) => entry.status)).toEqual(["interrupted"]);
    expect(read.threads.t1.activeTurnId).toBeNull();
  });

  it("opening the thread again settles the lost turn too: interrupted, not running for ever", () => {
    const away = run([{ type: "select", threadId: "t2" }], back);
    const open = run([{ type: "opened", thread: thread("t1") }], away);
    expect(open.threads.t1.turns.map((entry) => entry.status)).toEqual(["interrupted"]);
    expect(open.threads.t1.activeTurnId).toBeNull();
  });

  it("a turn started after the return (held input delivered) runs on through the read", () => {
    const started = run([note("turn/started", { threadId: "t1", turn: { id: "u2", status: "inProgress", items: [], error: null } })], back);
    const read = run([{ type: "reread", thread: thread("t1") }], started);
    expect(read.threads.t1.turns.map((entry) => [entry.id, entry.status])).toEqual([["u1", "interrupted"], ["u2", "inProgress"]]);
    expect(read.threads.t1.activeTurnId).toBe("u2");
  });

  it("a retry seen before the pause never comes back as its line", () => {
    const state = run([retrying("t1", "u1", "Reconnecting... 1/5"), systemError("t1")], withTurn);
    expect(pauseLine(state.threads.t1)).toBeNull();
    expect(rowMark(state.threads.t1, state.threads.t1.thread)).toBe("stopped");
  });

  it("a thread opened (not re-read) after the return settles the lost turn too", () => {
    const read = run([{ type: "opened", thread: thread("t1") }], back);
    expect(read.threads.t1.turns.map((entry) => entry.status)).toEqual(["interrupted"]);
    expect(read.threads.t1.activeTurnId).toBeNull();
    expect(rowMark(read.threads.t1, read.threads.t1.thread)).toBeNull();
  });

  it("a second pause before the read keeps the lost turn for the next return", () => {
    const again = run([systemError("t1"), note("thread/status/changed", { threadId: "t1", status: { type: "idle" } })], back);
    expect(again.threads.t1.lostTurnId).toBe("u1");
    expect(again.threads.t1.stale).toBe(true);
    const read = run([{ type: "reread", thread: thread("t1") }], again);
    expect(read.threads.t1.turns.map((entry) => entry.status)).toEqual(["interrupted"]);
  });
});

describe("a paused session whose reopen failed", () => {
  it("settles the named running turn and stops running it", () => {
    const state = run([systemError("t1"), retrying("t1", "u1"), failed("t1", "u1", "this session could not be reopened: gone")], withTurn);
    const view = state.threads.t1;
    expect(view.turns.map((turn) => [turn.status, turn.error?.message])).toEqual([["failed", "this session could not be reopened: gone"]]);
    expect(view.activeTurnId).toBeNull();
    expect(rowMark(view, view.thread)).toBe("stopped");
  });

  it("leaves a running thread's own failure to its turn/completed", () => {
    const state = run([failed("t1", "u1", "boom")], withTurn);
    expect(state.threads.t1.turns[0].status).toBe("inProgress");
    expect(state.threads.t1.activeTurnId).toBe("u1");
  });
});
