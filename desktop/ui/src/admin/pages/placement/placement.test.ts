import { describe, expect, it, vi } from "vitest";
import { loadPlacement, mockPlacement, placementLines, reservedLabel, setDrain, setRule, type PlacementView } from "./placementFlow";
import { placementText as t } from "./text";
import { connectAdmin, webAdminMessage } from "../../production";

const view: PlacementView = {
  nodes: [
    { node: "alpha", accepts: true, reservedFor: null, drained: false },
    { node: "beta", accepts: false, reservedFor: { kind: "group", name: "team" }, drained: true },
  ],
  recent: [{
    task: "t1", action: "new", node: "alpha", why: "admin.placement.why.bestScore", text: "It went to the node with the most free sessions.",
    waitSeconds: 0, skipped: [{ node: "beta", why: "admin.placement.skip.drained", text: "drained" }],
  }],
};

describe("placement page flow", () => {
  it("loads the shown rules and recent placements", async () => {
    const loaded = await loadPlacement(mockPlacement(view));
    expect(loaded).toEqual({ phase: "ready", view });
  });
  it("keeps the set-aside notice of a load and of a save", async () => {
    const loaded = await loadPlacement({ run: async () => ({ ...view, setAside: "Set aside, not applied: ..." }) });
    expect(loaded).toEqual({ phase: "ready", view: { ...view, setAside: true } });
    let noticed = 0;
    const told = { run: async () => ({ summary: "", fields: { setAside: "Set aside, not applied: ..." } }) };
    expect(await setRule(told, "alpha", true, null, () => { noticed += 1; })).toBe(true);
    expect(await setRule(mockPlacement(view), "alpha", true, null, () => { noticed += 1; })).toBe(true);
    expect(noticed).toBe(1);
  });
  it("fails on an answer of another shape and on a transport error", async () => {
    expect((await loadPlacement({ run: async () => ({ nodes: "x" }) })).phase).toBe("failed");
    expect((await loadPlacement({ run: async () => ({ nodes: [{ node: 1 }], recent: [] }) })).phase).toBe("failed");
    expect((await loadPlacement({ run: async () => { throw new Error("down"); } })).phase).toBe("failed");
  });
  it("sends the rule as placement.set, a reservation as one key", async () => {
    const m = mockPlacement(view);
    expect(await setRule(m, "alpha", false, { kind: "user", name: "ann" })).toBe(true);
    expect(await setRule(m, "alpha", true, null)).toBe(true);
    expect(m.calls).toEqual([
      'placement.set {"node":"alpha","accepts":false,"reservedUser":"ann"}',
      'placement.set {"node":"alpha","accepts":true}',
    ]);
    expect(await setRule({ run: async () => { throw new Error("no"); } }, "alpha", true, null)).toBe(false);
  });
  it("drains and undrains only after the confirm", async () => {
    const m = mockPlacement(view);
    const lines: string[] = [];
    expect(await setDrain(m, "alpha", true, async l => { lines.push(l); return false; })).toBeUndefined();
    expect(m.calls).toEqual([]);
    expect(await setDrain(m, "alpha", true, async l => { lines.push(l); return true; })).toBe(true);
    expect(await setDrain(m, "beta", false, async () => true)).toBe(true);
    expect(m.calls).toEqual(['node.drain {"name":"alpha"}', 'node.undrain {"name":"beta"}']);
    expect(lines[0]).toBe(t["admin.placement.drainConfirm"]("alpha"));
  });
  it("shows the reason the primary gave and each node left out", () => {
    expect(placementLines(view.recent[0])).toEqual([
      "Placed on alpha.", "It went to the node with the most free sessions.", "beta: drained",
    ]);
    expect(placementLines({ ...view.recent[0], node: null, skipped: [] })[0]).toBe(t["admin.placement.noNode"]);
  });
  it("names who a node is reserved for", () => {
    expect(reservedLabel(null)).toBe("Anyone");
    expect(reservedLabel({ kind: "group", name: "team" })).toBe("Group team");
    expect(reservedLabel({ kind: "user", name: "ann" })).toBe("User ann");
  });
});

describe("a placement save through the app's own transport", () => {
  it("keeps the set-aside notice of the reply", async () => {
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string) => {
      const reply = url === "/api/admin/nodes" ? { primary: "n1", nodes: [{ id: "n1", name: "One" }] }
        : url === "/api/admin/catalogue" ? { actions: { "placement.set": { risk: "change", inputs: { node: "text", accepts: "bool" } } } }
          : url === "/api/admin/run" ? { ok: true, result: { summary: "Saved.", fields: { setAside: "Set aside, not applied: ..." } } }
            : { summary: "Saved.", changed: true };
      return new Response(JSON.stringify(reply), { status: 200, headers: { "content-type": "application/json" } });
    });
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      let noticed = 0;
      const api = { run: (id: string, inputs: Record<string, string | boolean>) => transport.run({ node: "n1", action: id, inputs }) };
      expect(await setRule(api, "n1", true, null, () => { noticed += 1; })).toBe(true);
      expect(noticed).toBe(1);
    } finally { vi.unstubAllGlobals(); }
  });
});
