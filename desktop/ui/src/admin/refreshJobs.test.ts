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

// The same for the state of a job: a list read before a cancel does not know of it.
describe("a job cancelled while the jobs are being read", () => {
  // Expected to fail until bug #1353 is fixed; the fix removes `.fails`.
  it.fails("stays cancelled when the older list arrives with it still running", async () => {
    let gate: Promise<void> | undefined;
    const id = "0123456789abcdef";
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "n1", state: "online" }] } };
      if (message.type === "admin/v1/operations") {
        await gate;
        return { status: 200, body: { items: [{ id, node: "n1", action: "host.update", state: "running" }] } };
      }
      if (message.type === "admin/v1/cancel") return { status: 200, body: { id, state: "cancelled" } };
      return { status: 200, body: { actions: {} } };
    }, true);
    await transport.refreshJobs!("n1");
    let release!: () => void;
    gate = new Promise<void>(resolve => { release = resolve; });
    const refreshing = transport.refreshJobs!("n1");
    await transport.cancelJob!(id);
    expect(transport.jobs("n1").map(job => job.state)).toEqual(["cancelled"]);
    release();
    await refreshing;
    expect(transport.jobs("n1").map(job => job.state)).toEqual(["cancelled"]);
  });
});
