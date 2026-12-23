// Threads read to be viewed, resumed once when a request needs them loaded (loader.ts).
import { describe, expect, it } from "vitest";

import { ThreadLoader, readThread } from "./loader";
import type { Thread } from "./protocol/v2/Thread";
import type { RpcClient } from "./rpc";
import { History } from "./shell";
import { initialState, reduce, type Action } from "./store";

describe("the thread loader", () => {
  it("resumes a thread once, before the first request that needs it, and never for one it started", async () => {
    const resumed: string[] = [];
    const loader = new ThreadLoader(async (threadId) => {
      resumed.push(threadId);
    });
    // Reading, listing and fetching the goal need nothing.
    expect(loader.before("thread/read", { threadId: "t1" })).toBeUndefined();
    expect(loader.before("thread/goal/get", { threadId: "t1" })).toBeUndefined();
    // A message, then another and a compaction at once: one resume.
    await Promise.all([loader.before("turn/start", { threadId: "t1" }), loader.before("turn/start", { threadId: "t1" }), loader.before("thread/compact/start", { threadId: "t1" })]);
    expect(resumed).toEqual(["t1"]);
    expect(loader.before("turn/start", { threadId: "t1" })).toBeUndefined();
    // A thread the window started or forked is loaded already.
    loader.after("thread/start", { thread: { id: "t2" } });
    loader.after("thread/fork", { thread: { id: "t3" } });
    expect(loader.before("turn/start", { threadId: "t2" })).toBeUndefined();
    expect(loader.before("review/start", { threadId: "t3" })).toBeUndefined();
    // A new server has nothing loaded.
    loader.reset();
    await loader.before("turn/steer", { threadId: "t2" });
    expect(resumed).toEqual(["t1", "t2"]);
  });

  it("lets a failed resume fail the request, and tries again next time", async () => {
    let fail = true;
    const loader = new ThreadLoader(async () => {
      if (fail) throw new Error("no such thread");
    });
    await expect(loader.before("turn/start", { threadId: "t1" })).rejects.toThrow("no such thread");
    fail = false;
    await loader.before("turn/start", { threadId: "t1" });
    expect(loader.isLoaded("t1")).toBe(true);
  });
});

describe("a thread read to be shown", () => {
  it.each([false, true])("leaves the window where Back took it when its answer comes late (live: %s)", async (live) => {
    let state = initialState;
    const places = new History();
    const dispatch = (action: Action) => {
      state = reduce(state, action);
      places.visit({ view: "work", thread: state.selected });
    };
    const answers = new Map<string, () => void>();
    const request = (_method: string, { threadId }: { threadId: string }) =>
      new Promise((resolve) => answers.set(threadId, () => resolve({ thread: { id: threadId, turns: [], preview: threadId } as unknown as Thread })));
    const client = { request } as unknown as Pick<RpcClient, "request">;
    const loader = new ThreadLoader(async () => undefined);
    const click = (threadId: string) => {
      dispatch({ type: "select", threadId });
      return readThread(client, loader, dispatch, threadId, live, null);
    };
    const first = click("a");
    answers.get("a")?.();
    await first;
    const second = click("b");
    // Back to "a" before "b" has answered.
    dispatch({ type: "select", threadId: places.back()?.thread ?? null });
    answers.get("b")?.();
    await second;
    expect(state.selected).toBe("a");
    expect(state.threads.b.thread.preview).toBe("b");
    expect(places.forward()?.thread).toBe("b");
    expect(loader.isLoaded("b")).toBe(live);
  });
});
