// A turn whose model node fell silent is stopped by Ragon (ragon-rs/src/node_silence.rs, tracker #1375).
// The conversation says why it ended and how to go on, once, and not only "Stopped.".

import { readFileSync } from "node:fs";

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { Turn } from "./App";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { Thread } from "./protocol/v2/Thread";
import { initialState, reduce, type Action, type WorkState } from "./store";

const STOPPED = "The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume t1";
const thread = {
  id: "t1", cwd: "/work", updatedAt: 1, createdAt: 1, recencyAt: null, ephemeral: false, parentThreadId: null,
  preview: "", name: null, turns: [], status: { type: "active", activeFlags: [] }, model: "m", modelProvider: "p",
} as unknown as Thread;
const note = (method: string, params: object): Action =>
  ({ type: "notification", notification: { method, params: { threadId: "t1", ...params } } as unknown as ServerNotification });
const run = (actions: Action[], state: WorkState): WorkState => actions.reduce(reduce, state);
const turn = (id: string, status: string) => ({ id, status, items: [], error: null });
const ended = note("turn/completed", { turn: turn("u1", "interrupted") });
const warning = (message: string) => note("warning", { message });

const running = run([{ type: "threads", list: [thread] }, note("turn/started", { turn: turn("u1", "inProgress") })], initialState);
const drawn = (state: WorkState) => state.threads.t1.turns.map((view) => renderToStaticMarkup(
  <Turn turn={view} last onRevert={() => undefined} onEdit={null} onFork={null} commandOutput="running" />));
const times = (html: string) => html.split(STOPPED).length - 1;

describe("a turn stopped because the model node fell silent", () => {
  it("says why under the turn, once, also when the line comes after the turn's end", () => {
    for (const order of [[warning(STOPPED), ended], [ended, warning(STOPPED)], [warning(STOPPED), warning(STOPPED), ended]]) {
      const html = drawn(run(order, running));
      expect(html).toHaveLength(1);
      expect(times(html[0])).toBe(1);
    }
  });

  it("keeps the line with its turn when the chat goes on and is read again", () => {
    const next = run([warning(STOPPED), ended, note("turn/started", { turn: turn("u2", "inProgress") })], running);
    const read = { ...thread, turns: [turn("u1", "interrupted"), turn("u2", "inProgress")] } as unknown as Thread;
    for (const state of [next, reduce(next, { type: "opened", thread: read })]) {
      expect(drawn(state).map(times)).toEqual([1, 0]);
    }
  });

  it("knows the line by the words the launcher begins it with", () => {
    const launcher = readFileSync("../../ragon-rs/src/node_silence.rs", "utf8");
    expect(launcher).toContain('const STOPPED: &str = "The turn was stopped: ";');
    // The two hosts that pass a thread's news on to the user's other devices know it by the same words.
    expect(readFileSync("../../ragon-rs/sync/src/live.rs", "utf8")).toContain('const STOPPED: &str = "The turn was stopped: ";');
    expect(readFileSync("../electron/src/sync-host.ts", "utf8")).toContain('const STOPPED = "The turn was stopped: ";');
  });

  it("leaves Codex's other warnings out of the conversation, as before", () => {
    expect(run([warning("Skill descriptions were shortened")], running)).toBe(running);
  });
});
