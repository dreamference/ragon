import { describe, expect, it } from "vitest";
import { connectAdmin } from "./production";

// A fleet read of the jobs: one node that cannot be reached must not hide the jobs of the others.
describe("refreshing the jobs of a fleet with a node away", () => {
  const connect = () => connectAdmin(async message => {
    if (message.type === "admin/nodes") {
      return { status: 200, body: { primary: "n1", nodes: ["n1", "n2", "n3"].map(id => ({ id, name: id, state: "online" })) } };
    }
    if (message.type === "admin/v1/operations") {
      if (message.node === "n2") return { status: 503, body: { error: { code: "node_unreachable", message: "away" } } };
      return { status: 200, body: { items: [{ id: `job-${message.node}`, node: message.node, action: "host.update", state: "running" }] } };
    }
    return { status: 200, body: { actions: {} } };
  }, true);

  it("keeps the jobs of the nodes that answered, and still reports the failure", async () => {
    const transport = await connect();
    await expect(transport.refreshJobs!()).rejects.toThrow();
    expect(transport.jobs("n1").map(job => job.id)).toEqual(["job-n1"]);
    expect(transport.jobs("n3").map(job => job.id)).toEqual(["job-n3"]);
  });
});

// A refresh reads the list, then replaces what the page knows with it; a job the page started while the
// list was on its way is newer than the list and is not "gone".
describe("a job started while the jobs are being read", () => {
  it("is still there when the older list arrives without it", async () => {
    let release!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; });
    const started = "0123456789abcdef";
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "n1", state: "online" }] } };
      if (message.type === "admin/v1/operations") {
        await gate;
        return { status: 200, body: { items: [] } };
      }
      if (message.type === "admin/run") return { status: 200, body: { ok: true, job: started } };
      return { status: 200, body: { actions: { "host.update": { risk: "risky", inputs: {} } } } };
    }, true);
    const refreshing = transport.refreshJobs!("n1");
    await transport.run({ node: "n1", action: "host.update", inputs: {} });
    release();
    await refreshing;
    expect(transport.jobs("n1").map(job => job.id)).toEqual([started]);
  });
});

// The same for the state of a job: an answer asked for before a cancel does not know of it.
describe("a job cancelled while the jobs are being read", () => {
  const id = "0123456789abcdef";
  const running = { id, node: "n1", action: "host.update", state: "running" };
  // `hold` keeps every later answer to `type` back until the function it returns is called.
  const page = async (cancelled = "cancelled", failure?: "refused" | "lost") => {
    let listed = running;
    const gates = new Map<string, Promise<void>>();
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "n1", state: "online" }] } };
      await gates.get(message.type);
      if (message.type === "admin/v1/cancel" && failure === "lost") throw new Error("The node did not answer");
      if (message.type === "admin/v1/cancel" && failure === "refused") return { status: 409, body: { error: { message: "The job has already finished" } } };
      if (message.type === "admin/v1/cancel") return { status: 200, body: { id, state: cancelled } };
      if (message.type === "admin/v1/operations") return { status: 200, body: { items: [listed] } };
      if (message.type === "admin/v1/operation") return { status: 200, body: listed };
      if (message.type === "admin/v1/operationLog") return { status: 200, body: { items: [{ text: "a line" }] } };
      return { status: 200, body: { actions: {} } };
    }, true);
    await transport.refreshJobs!("n1");
    const hold = (type: string) => {
      let release!: () => void;
      gates.set(type, new Promise<void>(resolve => { release = resolve; }));
      return release;
    };
    return {
      transport,
      hold,
      reportState: (state: string) => { listed = { ...running, state }; },
      states: () => transport.jobs("n1").map(job => job.state),
    };
  };

  it("stays cancelled when the older list arrives with it still running", async () => {
    const { transport, hold, states } = await page();
    const release = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    await transport.cancelJob!(id);
    expect(states()).toEqual(["cancelled"]);
    release();
    await refreshing;
    expect(states()).toEqual(["cancelled"]);
  });

  it("stays cancelled when its older record arrives, and keeps the lines read with it", async () => {
    const { transport, hold, states } = await page();
    const release = hold("admin/v1/operation");
    const reading = transport.readJob!(id);
    await transport.cancelJob!(id);
    release();
    expect(await reading).toMatchObject({ state: "cancelled", log: ["a line"] });
    expect(states()).toEqual(["cancelled"]);
  });

  // Tracker #2315.
  it.each([
    ["refused", "already finished"],
    ["lost", "did not answer"],
  ] as const)("keeps the finished state read while a %s cancel was unanswered", async (failure, reason) => {
    const { transport, hold, reportState, states } = await page("cancelled", failure);
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    reportState("succeeded");
    await transport.refreshJobs!("n1");
    expect(states()).toEqual(["done"]);
    releaseCancel();
    await expect(cancelling).rejects.toThrow(reason);
    expect(states()).toEqual(["done"]);
  });

  // A unit that does not stop at once: the node answers the cancel with `cancelling`.
  it.each([
    ["running", "running"],
    ["queued", "queued"],
    ["succeeded", "done"],
  ])("holds cancelling against an older %s list, then follows a fresh list", async (reported, shown) => {
    const { transport, hold, reportState, states } = await page("cancelling");
    reportState(reported);
    const release = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    await transport.cancelJob!(id);
    expect(states()).toEqual(["cancelling"]);
    release();
    await refreshing;
    expect(states()).toEqual(["cancelling"]);
    await transport.refreshJobs!("n1");
    expect(states()).toEqual([shown]);
  });

  it("holds cancelling against an older finished list while the cancel is still pending", async () => {
    const { transport, hold, reportState, states } = await page("cancelling");
    reportState("succeeded");
    const releaseList = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    releaseList();
    await refreshing;
    expect(states()).toEqual(["cancelling"]);
    releaseCancel();
    await cancelling;
    expect(states()).toEqual(["cancelling"]);
  });

  it("holds cancelling against a list asked while the cancel is still pending", async () => {
    const { transport, hold, states } = await page("cancelling");
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    await transport.refreshJobs!("n1");
    expect(states()).toEqual(["cancelling"]);
    releaseCancel();
    await cancelling;
    expect(states()).toEqual(["cancelling"]);
  });

  it("holds cancelling against an older record, keeps its log, and follows a fresh record", async () => {
    const { transport, hold, states } = await page("cancelling");
    const release = hold("admin/v1/operation");
    const reading = transport.readJob!(id);
    await transport.cancelJob!(id);
    release();
    expect(await reading).toMatchObject({ state: "cancelling", log: ["a line"] });
    expect(states()).toEqual(["cancelling"]);
    expect((await transport.readJob!(id))?.state).toBe("running");
    expect(states()).toEqual(["running"]);
  });

  it("follows the node again when it is asked after the cancel", async () => {
    const { transport, states } = await page();
    await transport.cancelJob!(id);
    await transport.refreshJobs!("n1");
    expect(states()).toEqual(["running"]);
    await transport.cancelJob!(id);
    expect((await transport.readJob!(id))?.state).toBe("running");
  });

  // Tracker #2660: the three orders in which answers around a failed cancel can cross.
  it.each([
    ["refused", "already finished"],
    ["lost", "did not answer"],
  ] as const)("shows a job as finished although a later record of it, read running, came first (%s cancel)", async (failure, reason) => {
    const { transport, hold, reportState, states } = await page("cancelled", failure);
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    reportState("succeeded");
    const releaseList = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    // The list was answered `succeeded`; the record asked after it is an earlier snapshot of the node's.
    reportState("running");
    await transport.readJob!(id);
    expect(states()).toEqual(["cancelling"]);
    reportState("succeeded");
    releaseList();
    await refreshing;
    expect(states()).toEqual(["done"]);
    releaseCancel();
    await expect(cancelling).rejects.toThrow(reason);
    expect(states()).toEqual(["done"]);
  });

  it("does not make a finished job run again from a record on its way since before the end was read", async () => {
    const { transport, hold, reportState, states } = await page("cancelled", "refused");
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    reportState("succeeded");
    const releaseList = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    const releaseRecord = hold("admin/v1/operation");
    const reading = transport.readJob!(id);
    releaseList();
    await refreshing;
    expect(states()).toEqual(["done"]);
    releaseCancel();
    await expect(cancelling).rejects.toThrow("already finished");
    reportState("running");
    releaseRecord();
    expect(await reading).toMatchObject({ state: "done", log: ["a line"] });
    expect(states()).toEqual(["done"]);
  });

  it("keeps the cancelling a node reported when the answer to the cancel is lost", async () => {
    const { transport, hold, reportState, states } = await page("cancelled", "lost");
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    reportState("cancelling");
    await transport.refreshJobs!("n1");
    releaseCancel();
    await expect(cancelling).rejects.toThrow("did not answer");
    expect(states()).toEqual(["cancelling"]);
    // It is the node's word, so the node's next word replaces it.
    reportState("cancelled");
    await transport.refreshJobs!("n1");
    expect(states()).toEqual(["cancelled"]);
  });

  // A record that was asked for before the page heard of the cancelling, and whose log takes longer.
  const crossing = async (recorded: string) => {
    const { transport, hold, reportState, states } = await page("cancelled", "refused");
    const releaseCancel = hold("admin/v1/cancel");
    const cancelling = transport.cancelJob!(id);
    const releaseList = hold("admin/v1/operations");
    const refreshing = transport.refreshJobs!("n1");
    reportState(recorded);
    const releaseLog = hold("admin/v1/operationLog");
    const reading = transport.readJob!(id);
    await new Promise(resolve => setTimeout(resolve)); // the record is answered; its log is not
    reportState("cancelling");
    releaseList();
    await refreshing;
    expect(states()).toEqual(["cancelling"]);
    releaseCancel();
    await expect(cancelling).rejects.toThrow("already finished");
    expect(states()).toEqual(["cancelling"]);
    releaseLog();
    return { transport, reading, reportState, states };
  };

  it.each(["running", "queued"])("keeps the cancelling a node reported against a %s record on its way since before", async recorded => {
    const { transport, reading, reportState, states } = await crossing(recorded);
    expect(await reading).toMatchObject({ state: "cancelling", log: ["a line"] });
    expect(states()).toEqual(["cancelling"]);
    // A question asked after that is the node's next word.
    reportState("running");
    expect((await transport.readJob!(id))?.state).toBe("running");
    expect(states()).toEqual(["running"]);
  });

  it("ends a job that a node reported as cancelling from a record on its way since before", async () => {
    const { reading, states } = await crossing("cancelled");
    expect(await reading).toMatchObject({ state: "cancelled", log: ["a line"] });
    expect(states()).toEqual(["cancelled"]);
  });

  it("undoes only its own cancelling when no node reported one", async () => {
    const { transport, states } = await page("cancelled", "lost");
    await expect(transport.cancelJob!(id)).rejects.toThrow("did not answer");
    expect(states()).toEqual(["running"]);
  });
});
