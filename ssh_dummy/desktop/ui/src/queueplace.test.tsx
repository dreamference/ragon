// While all seats of the cluster are taken, a turn shows its place in the primary's queue instead of
// "Working" (FRONTDOOR R28). Ragon tells it as a retrying `error` marked "serverOverloaded".

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { TurnProgress } from "./App";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { Thread } from "./protocol/v2/Thread";
import { initialState, pauseLine, reduce, type Action, type WorkState } from "./store";

const thread = {
  id: "t1", cwd: "/work", updatedAt: 1, createdAt: 1, recencyAt: null, ephemeral: false, parentThreadId: null,
  preview: "", name: null, turns: [], status: { type: "active", activeFlags: [] }, model: "m", modelProvider: "p",
} as unknown as Thread;
const note = (method: string, params: object): Action =>
  ({ type: "notification", notification: { method, params: { threadId: "t1", ...params } } as unknown as ServerNotification });
const run = (actions: Action[], state: WorkState): WorkState => actions.reduce(reduce, state);
const said = (message: string, codexErrorInfo: unknown = "serverOverloaded") =>
  note("error", { turnId: "u1", willRetry: true, error: { message, codexErrorInfo, additionalDetails: null } });

const running = run([
  { type: "threads", list: [thread] },
  note("turn/started", { turn: { id: "u1", status: "inProgress", items: [], error: null } }),
], initialState);
const line = (state: WorkState) => renderToStaticMarkup(<TurnProgress waiting={state.threads.t1.turns[0].waiting} />);

describe("a turn that waits for a seat", () => {
  it("shows its place, which goes down, and no error", () => {
    expect(line(running)).toContain("Working");
    const second = run([said("You are number 2 in the queue")], running);
    expect(line(second)).toContain("You are number 2 in the queue");
    expect(line(second)).not.toContain("Working");
    const first = run([said("You are number 1 in the queue")], second);
    expect(line(first)).toContain("You are number 1 in the queue");
    expect(first.threads.t1.turns[0].error).toBeNull();
    expect(first.threads.t1.turns).toHaveLength(1);
    expect(pauseLine(first.threads.t1)).toBeNull();
  });

  it("works again once it has a seat, or the answer begins", () => {
    const waits = run([said("You are number 1 in the queue")], running);
    expect(line(run([said("Working", null)], waits))).toContain("Working");
    const answer = { type: "agentMessage", id: "a1", text: "" };
    expect(line(run([note("item/started", { turnId: "u1", item: answer })], waits))).toContain("Working");
  });

  it("shows nothing of Codex's own retries", () => {
    const retry = said("Reconnecting... 2/5", { responseStreamDisconnected: { httpStatusCode: null } });
    expect(run([retry], running)).toBe(running);
  });
});
