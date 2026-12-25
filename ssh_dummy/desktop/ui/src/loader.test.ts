// Threads read to be viewed, resumed once when a request needs them loaded (loader.ts).
import { describe, expect, it, vi } from "vitest";

import { ThreadLoader, readThread } from "./loader";
import type { Thread } from "./protocol/v2/Thread";
import { History } from "./shell";
import { initialState, reduce, type Action } from "./store";
import { RpcClient, type Transport } from "./rpc";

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

  it("loads a thread before cleaning its background terminals and coalesces concurrent loads", async () => {
    const resume = vi.fn(async (_threadId: string) => {});
    const loader = new ThreadLoader(resume);
    const params = { threadId: "t1" };
    const cleanup = loader.before("thread/backgroundTerminals/clean", params);

    expect(cleanup).toBeInstanceOf(Promise);
    expect(loader.before("thread/backgroundTerminals/clean", params)).toBe(cleanup);
    await cleanup;
    expect(resume).toHaveBeenCalledExactlyOnceWith("t1");
    expect(loader.before("thread/backgroundTerminals/clean", params)).toBeUndefined();
  });

  it("loads a thread before the user's `!` command runs in it", async () => {
    const resumed: string[] = [];
    const loader = new ThreadLoader(async (threadId) => { resumed.push(threadId); });
    await loader.before("thread/shellCommand", { threadId: "t1", command: "git status" });
    expect(resumed).toEqual(["t1"]);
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

describe("interrupting a turn", () => {
  it("waits for the interrupt response before cleaning up the same thread", async () => {
    const send = vi.fn<Transport["send"]>().mockResolvedValue(undefined);
    const client = new RpcClient({ send });
    const stopping = client.interruptTurn("t1", "u1");

    expect(send.mock.calls).toEqual([
      [{ id: 1, method: "turn/interrupt", params: { threadId: "t1", turnId: "u1" } }],
    ]);
    client.receive({ id: 1, result: {} });

    await vi.waitFor(() => expect(send).toHaveBeenNthCalledWith(2, {
      id: 2, method: "thread/backgroundTerminals/clean", params: { threadId: "t1" },
    }));
    client.receive({ id: 2, result: {} });
    await stopping;
  });

  it("reports an interrupt rejection without sending cleanup", async () => {
    const send = vi.fn<Transport["send"]>().mockResolvedValue(undefined);
    const client = new RpcClient({ send });
    const stopping = client.interruptTurn("t1", "u1");
    client.receive({ id: 1, error: { code: -1, message: "no active turn" } });

    await expect(stopping).rejects.toThrow("no active turn");
    expect(send).toHaveBeenCalledExactlyOnceWith({
      id: 1, method: "turn/interrupt", params: { threadId: "t1", turnId: "u1" },
    });
  });

  it("reports a refusal only when the turn itself was not stopped", async () => {
    const send = vi.fn<Transport["send"]>().mockResolvedValue(undefined);
    const client = new RpcClient({ send });
    const refused = vi.fn();

    const cleaning = client.interruptTurn("t1", "u1", refused);
    client.receive({ id: 1, result: {} });
    await vi.waitFor(() => expect(send).toHaveBeenCalledTimes(2));
    client.receive({ id: 2, error: { code: -1, message: "cannot close" } });
    await expect(cleaning).rejects.toThrow("cannot close");
    expect(refused).not.toHaveBeenCalled();

    const stopping = client.interruptTurn("t1", "u1", refused);
    client.receive({ id: 3, error: { code: -1, message: "no active turn" } });
    await expect(stopping).rejects.toThrow("no active turn");
    expect(refused).toHaveBeenCalledOnce();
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
