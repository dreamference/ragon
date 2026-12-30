// A turn whose model node fell silent is stopped by Ragon (ragon-rs/src/node_silence.rs, tracker #1375).
// The conversation says why it ended and how to go on, once, and not only "Stopped.".

import { readFileSync } from "node:fs";

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { Turn } from "./App";
import { DesktopLanguage } from "./i18n/desktop";
import type { AdminLocale } from "./i18n";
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
const drawn = (state: WorkState, locale: AdminLocale | null = null) => state.threads.t1.turns.map((view) => renderToStaticMarkup(
  <DesktopLanguage.Provider value={locale}><Turn turn={view} last onRevert={() => undefined} onEdit={null} onFork={null} commandOutput="running" /></DesktopLanguage.Provider>));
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

// Before it stops the turn, Ragon says once that the node is silent (tracker #1787).
describe("a turn whose model node has sent nothing for a while", () => {
  const QUIET = "Waiting for box: nothing received for 30 seconds. It may be busy with a long prompt or be gone.";
  const retry = (message: string, codexErrorInfo: unknown) =>
    note("error", { turnId: "u1", willRetry: true, error: { message, codexErrorInfo, additionalDetails: null } });
  const quiet = run([warning(QUIET)], running);

  it.fails("silent-node progress uses the selected Desktop language (bug #5878)", () => {
    const named = run([warning(QUIET.replace("box", "Fixture: alpha"))], running);
    const html = drawn(named, "ja")[0];
    expect(html).toContain('role="status"');
    expect(html).toContain("Fixture: alpha から30秒間応答がありません。");
  });

  it("says who is waited for, in place of Working, until the node answers", () => {
    expect(drawn(running)[0]).toContain("Working");
    expect(drawn(quiet)[0]).toContain(QUIET);
    expect(drawn(quiet)[0]).not.toContain("Working");
    const answer = note("item/started", { turnId: "u1", item: { type: "agentMessage", id: "a1", text: "" } });
    expect(drawn(run([answer], quiet))[0]).not.toContain(QUIET);
    expect(drawn(run([answer], quiet))[0]).toContain("Working");
  });

  it("leaves the place in the queue in front, and stands again once the turn has its seat", () => {
    const place = retry("You are number 2 in the queue", "serverOverloaded");
    for (const order of [[place, warning(QUIET)], [warning(QUIET), place]]) {
      const queued = run(order, running);
      expect(drawn(queued)[0]).toContain("You are number 2 in the queue");
      expect(drawn(queued)[0]).not.toContain(QUIET);
      expect(drawn(run([retry("Working", null)], queued))[0]).toContain(QUIET);
    }
  });

  it("stays through Codex's retries and when the running chat is read again", () => {
    const read = { ...thread, turns: [turn("u1", "inProgress")] } as unknown as Thread;
    const state = run([retry("Reconnecting... 2/5", { responseStreamDisconnected: { httpStatusCode: null } }), { type: "opened", thread: read }], quiet);
    expect(drawn(state)[0]).toContain(QUIET);
  });

  it("goes when the turn ends, and names no turn of a chat that runs none", () => {
    expect(drawn(run([warning(STOPPED), ended], quiet))[0]).not.toContain(QUIET);
    const over = run([ended], running);
    expect(drawn(run([warning(QUIET)], over))).toEqual(drawn(over));
  });

  it("knows the line by the words the launcher writes", () => {
    const launcher = readFileSync("../../ragon-rs/src/node_silence.rs", "utf8");
    expect(launcher).toContain('const WAITING: &str = "Waiting for ";');
    expect(launcher).toContain('"{WAITING}{node}: nothing received for {}.');
  });
});
