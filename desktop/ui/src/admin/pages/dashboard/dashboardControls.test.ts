import { describe, expect, it } from "vitest";
import type { AdminTransport } from "../../transport";
import { dashboardFor } from "./dashboardController";
import { mockFleet } from "./mockFleet";

describe("dashboard controller paging, selection and node retry", () => {
  it("clamps page numbers and page sizes to at least 1 and falls back on non-numbers", async () => {
    const controller = dashboardFor(mockFleet(3).transport);
    controller.setPage(0);
    expect(controller.snapshot().page).toBe(1);
    controller.setPage(-4);
    expect(controller.snapshot().page).toBe(1);
    controller.setPage(NaN);
    expect(controller.snapshot().page).toBe(1);
    controller.setPage(3.9);
    expect(controller.snapshot().page).toBe(3);
    controller.setPageSize(0.4);
    expect(controller.snapshot().pageSize).toBe(50);
    controller.setPageSize(NaN);
    expect(controller.snapshot().pageSize).toBe(50);
    controller.setPageSize(-3);
    expect(controller.snapshot().pageSize).toBe(1);
    controller.setPageSize(10);
    expect(controller.snapshot().pageSize).toBe(10);
  });

  it("returns to page 1 when the sort, a filter, the search or the page size changes", async () => {
    const controller = dashboardFor(mockFleet(3).transport);
    const changes: Array<() => void> = [
      () => controller.setSort("name"), () => controller.setSearch("x"), () => controller.setStateFilter("online"),
      () => controller.setTagFilter("gb10"), () => controller.clearFilters(), () => controller.setPageSize(5),
    ];
    for (const change of changes) {
      controller.setPage(4);
      expect(controller.snapshot().page).toBe(4);
      change();
      expect(controller.snapshot().page).toBe(1);
    }
  });

  it("toggles the sort direction on the same column and starts ascending on a new one", () => {
    const controller = dashboardFor(mockFleet(3).transport);
    controller.setSort("sessions");
    expect(controller.snapshot().sort).toEqual({ column: "sessions", direction: "asc" });
    controller.setSort("sessions");
    expect(controller.snapshot().sort).toEqual({ column: "sessions", direction: "desc" });
    controller.setSort("memory");
    expect(controller.snapshot().sort).toEqual({ column: "memory", direction: "asc" });
  });

  it("selects and deselects groups of nodes without duplicates, and clears the selection", () => {
    const controller = dashboardFor(mockFleet(4).transport);
    controller.selectNodes(["node-01", "node-02"], true);
    controller.selectNodes(["node-02", "node-03"], true);
    expect(controller.snapshot().selectedNodes).toEqual(["node-01", "node-02", "node-03"]);
    controller.selectNodes(["node-02", "node-99"], false);
    expect(controller.snapshot().selectedNodes).toEqual(["node-01", "node-03"]);
    controller.clearSelection();
    expect(controller.snapshot().selectedNodes).toEqual([]);
  });

  it("retryNode refreshes one offline node's card from a fresh summary and ignores an unknown node", async () => {
    const { transport, readCalls } = mockFleet(3, { overrides: { 2: { state: "offline", up: true, serverUp: true, sessions: 7 } } });
    const controller = dashboardFor(transport);
    controller.selectViewNode("primary");
    const before = controller.snapshot().cards.find(card => card.id === "node-02");
    expect(before?.status).not.toBe("ready");
    await controller.retryNode("no-such-node");
    expect(readCalls).toHaveLength(0);
    await controller.retryNode("node-02");
    expect(readCalls).toEqual([{ node: "node-02", action: "dashboard.summary", args: {} }]);
    const after = controller.snapshot().cards.find(card => card.id === "node-02");
    expect(after?.status).toBe("ready");
    expect(after?.sessions).toBe(7);
  });

  it("retryNode marks the node offline when its summary read fails", async () => {
    const { transport } = mockFleet(3);
    const failing: AdminTransport = { ...transport, async read(node, action, args) {
      if (node === "node-01" && action === "dashboard.summary") throw new Error("down");
      return transport.read(node, action, args);
    } };
    const controller = dashboardFor(failing);
    await controller.load();
    expect(controller.snapshot().cards.find(card => card.id === "node-01")?.status).toBe("offline");
    await controller.retryNode("node-01");
    const card = controller.snapshot().cards.find(item => item.id === "node-01");
    expect(card).toMatchObject({ status: "offline", up: false, state: "offline" });
  });
  it("retryNode clears the fleet check failure once the failed node answers", async () => {
    const { transport } = mockFleet(3);
    let down = true;
    const flaky: AdminTransport = { ...transport, async read(node, action, args) {
      if (down && node === "node-01" && action === "dashboard.summary") throw new Error("down");
      return transport.read(node, action, args);
    } };
    const controller = dashboardFor(flaky);
    await controller.load();
    expect(controller.snapshot().fleetCheck.phase).toBe("failed");
    down = false;
    await controller.retryNode("node-01");
    expect(controller.snapshot().cards.find(card => card.id === "node-01")?.status).toBe("ready");
    expect(controller.snapshot().fleetCheck.phase).toBe("complete");
  });
});
