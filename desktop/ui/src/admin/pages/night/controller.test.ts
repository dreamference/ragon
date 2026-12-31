import { describe, expect, it, vi } from "vitest";
import { mockNight, type NightApi } from "./api";
import { NightController } from "./controller";
import { night as en } from "./english";

const api = () => mockNight();
const page = (n1: NightApi = api(), node = "alpha") => new NightController(n1, node);

describe("NightController", () => {
  it("starts bound to its node and notifies on change", () => {
    const c = page();
    let ticks = 0;
    const off = c.subscribe(() => { ticks += 1; });
    expect(c.snapshot()).toEqual({ nodeId: "alpha", order: [] });
    c.moveTask(0, 1);
    expect(ticks).toBe(1);
    off();
    c.moveTask(0, 1);
    expect(ticks).toBe(1);
  });

  it("loads the status and the queue ids into the order", async () => {
    const c = page();
    await c.load();
    expect(c.state.order).toEqual(["t1", "t2", "t3"]);
    expect(c.state.status?.window).toBe("22:00-06:00");
  });

  it("target clears the status, order, report and confirm for a new node", async () => {
    const c = page(api(), "alpha");
    await c.load();
    c.state = { ...c.state, report: "body", confirm: { id: "x", decision: "taken" } };
    const n2 = api();
    c.target("beta", n2);
    expect(c.snapshot()).toEqual({ nodeId: "beta", order: [] });
  });

  it("reread keeps an order moved and not saved, and otherwise takes the node's (#6567)", async () => {
    const node = mockNight();
    const c = page(node);
    await c.load();
    await node.reorder(["t3", "t1", "t2"]);
    await c.reread();
    expect(c.state.order).toEqual(["t3", "t1", "t2"]);
    c.moveTask(1, -1);
    node.state.queue.push({ id: "t4", text: "fourth", status: "queued" });
    node.state.queue = node.state.queue.filter(task => task.id !== "t2");
    await c.reread();
    expect(c.state.order).toEqual(["t1", "t3", "t4"]);
  });

  it("moveTask swaps one entry and clamps at the ends", async () => {
    const c = page();
    await c.load();
    c.moveTask(0, -1);
    expect(c.state.order).toEqual(["t1", "t2", "t3"]);
    c.moveTask(1, -1);
    expect(c.state.order).toEqual(["t2", "t1", "t3"]);
    c.moveTask(2, 1);
    expect(c.state.order).toEqual(["t2", "t1", "t3"]);
  });

  it("saveOrder reorders through the api and reports the saved message", async () => {
    const n1 = api();
    const c = page(n1);
    await c.load();
    c.moveTask(0, 1);
    await c.saveOrder();
    expect(n1.calls).toContain("reorder");
    expect(c.state.message).toBe(en.saved);
    expect(c.state.order).toEqual(["t2", "t1", "t3"]);
  });

  it("setWindow rejects a malformed value and saves a good one", async () => {
    const n1 = api();
    const c = page(n1);
    await c.load();
    await c.setWindow("25:00-06:00");
    expect(n1.calls).not.toContain("window");
    expect(c.state.message).toBe(en.windowBad);
    await c.setWindow("23:00-05:00");
    expect(n1.calls).toContain("window");
    expect(n1.state.window).toBe("23:00-05:00");
    expect(c.state.message).toBe("The hours are set.");
  });

  it("togglePause pauses when live and resumes when paused", async () => {
    const n1 = api();
    const c = page(n1);
    await c.load();
    await c.togglePause();
    expect(n1.calls).toContain("pause");
    expect(n1.state.pausedUntil).toBe("8h");
    expect(c.state.status?.pausedUntil).toBe("8h");
    expect(c.state.message).toBe("Night Shift is paused.");
    await c.togglePause();
    expect(n1.calls).toContain("resume");
    expect(n1.state.pausedUntil).toBeUndefined();
    expect(c.state.message).toBe("Night Shift is resumed.");
  });

  it("readReport stores the body when the name is listed", async () => {
    const c = page();
    await c.readReport("2026-12-01.md");
    expect(c.state.report).toContain("2026-12-01");
  });

  it("decide with taken commits at once; dropped asks first", async () => {
    const n1 = api();
    const c = page(n1);
    await c.load();
    await c.decide("t0", "taken");
    expect(n1.calls).toContain("taken");
    expect(c.state.confirm).toBeUndefined();
    expect(c.state.message).toBe(en.decided("t0", en.taken));
    const n2 = api();
    const c2 = page(n2);
    await c2.load();
    await c2.decide("t0", "dropped");
    expect(n2.calls).not.toContain("dropped");
    expect(c2.state.confirm).toEqual({ id: "t0", decision: "dropped" });
    await c2.decide("t0", "dropped");
    expect(n2.calls).toContain("dropped");
  });

  it("an answer after the node changed is dropped", async () => {
    const slow = api();
    let release = () => {};
    const gate = new Promise<void>(resolve => { release = resolve; });
    const status = slow.status;
    slow.status = async () => { const answer = await status(); await gate; return answer; };
    const c = page(slow, "alpha");
    const pending = c.load();
    c.target("beta", api());
    await c.load();
    release();
    await pending;
    expect(c.state.nodeId).toBe("beta");
    expect(c.state.order).toEqual(["t1", "t2", "t3"]);
  });
});

describe("status reads that answer out of order (#6567)", () => {
  it("drops the read at a pause's end that answers after a newer reload (#6567)", async () => {
    const node = mockNight();
    const real = node.status.bind(node);
    const c = page(node);
    await c.load();
    const held: { resolve(): void; reject(): void }[] = [];
    node.status = async () => {
      const taken = await real();
      await new Promise<void>((resolve, reject) => held.push({ resolve, reject: () => reject(new Error("no answer")) }));
      return taken;
    };
    for (const fails of [false, true]) {
      await node.pause("8h");
      const old = c.reread();
      await vi.waitFor(() => expect(held).toHaveLength(1));
      await node.resume();
      const newer = c.load();
      await vi.waitFor(() => expect(held).toHaveLength(2));
      held[1].resolve();
      await newer;
      if (fails) held[0].reject(); else held[0].resolve();
      await old;
      expect(c.state.status?.pausedUntil).toBeUndefined();
      expect(c.state.message).toBeUndefined();
      held.length = 0;
    }
  });
});

describe("a failed status read beside a failed action (#6567)", () => {
  it.each(["read, then save", "save, then read"])("keeps what was said of the save once a read answers: %s fails (#6567)", async order => {
    const node = mockNight();
    const real = node.status.bind(node);
    const c = page(node);
    await c.load();
    let down = true;
    node.status = async () => { if (down) throw new Error("no answer"); return real(); };
    node.reorder = async () => { throw new Error("refused"); };
    if (order === "read, then save") { await c.reread(); await c.saveOrder(); }
    else { await c.saveOrder(); await c.reread(); }
    down = false;
    await c.reread();
    expect(c.state.message).toBe(en.failed);
  });
});
