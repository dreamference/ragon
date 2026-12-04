import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminShell } from "../../AdminShell";
import type { Session } from "../../transport";
import { dashboardFor } from "./dashboardController";
import { defaultViewMode, parseAlertsAnswer, parseHistoryAnswer, parseSummaryAnswer, TABLE_THRESHOLD } from "./dashboardModel";
import { mockFleet } from "./mockFleet";

const admin: Session = {
  reachable: true, accounts: true, local: false,
  signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};

describe("T15 dashboard and fleet table (row A26)", () => {
  it("mounts Dashboard first in AdminShell with 3 mocked nodes as cards showing every RQ-11.1 field", async () => {
    const { transport } = mockFleet(3, {
      overrides: {
        0: { sessions: 4, usedGb: 92, totalGb: 128, temperatureC: 57, bridges: { signal: true, telegram: true, matrix: false } },
        1: { model: "qwen3.8-27b-nvfp4-dflash2", sessions: 0, gpuInUse: false, temperatureC: 44, backupState: "none", backupWhen: null },
        2: { paired: false },
      },
    });
    // Before async answers resolve, AdminShell starts on Dashboard in cards view (< 9 nodes).
    const initialHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(initialHtml).toContain("<h1>Dashboard on Primary</h1>");
    expect(initialHtml).toContain('aria-current="page">Dashboard</button>');
    expect(initialHtml).toContain('aria-pressed="true">Cards</button>');
    expect(initialHtml).toContain("No answer yet");

    await dashboardFor(transport).load();
    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(html.match(/class="admin-node-card"/g)).toHaveLength(3);
    expect(html).not.toContain('class="admin-fleet-table"');
    // RQ-11.1: up/down, served model, sessions in use, memory, GPU, temperature, version, last backup, bridges.
    expect(html).toContain("Primary · Up");
    expect(html).toContain("qwen3.8-27b-nvfp4-dflash2");
    expect(html).toContain("<dt>Sessions in use</dt><dd>4</dd>");
    expect(html).toContain("92 / 128 GB");
    expect(html).toContain("NVIDIA GB10 · in use");
    expect(html).toContain("NVIDIA GB10 · free");
    expect(html).toContain("57 °C");
    expect(html).toContain("0.9.10");
    expect(html).toContain("ok (2026-12-04)");
    expect(html).toContain("Signal, Telegram");
    // Unpaired node card shows the manual pairing step (section 4.5).
    expect(html).toContain("Pair this node from the primary first");
    expect(html).toContain("ragon-admin node add Node 02");
    // Per-node and fleet SVG charts (RQ-39.2), with zero external URLs.
    expect(html.match(/<svg class="admin-sparkline"/g)?.length).toBeGreaterThanOrEqual(4);
    expect(html).toContain("30-day history stays inside the fleet.");
    expect(html).not.toMatch(/https?:\/\//);
  });

  it("mounts 50 mocked nodes through AdminShell as a searchable, filterable fleet table and lets the admin switch views", async () => {
    expect(TABLE_THRESHOLD).toBe(9);
    expect(defaultViewMode(8)).toBe("cards");
    expect(defaultViewMode(9)).toBe("table");

    const { transport, calls } = mockFleet(50, {
      overrides: {
        7: { state: "offline", up: false },
        19: { tags: ["canary", "gb10"], model: "qwen3.8-27b-minima-nvfp4-dflash2", version: "0.9.9" },
        42: { freeDiskGb: 25, totalDiskGb: 1000, tags: ["canary"] },
      },
    });
    const controller = dashboardFor(transport);
    await controller.load();

    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(html).toContain('aria-pressed="true">Table</button>');
    expect(html).toContain('class="admin-fleet-table"');
    expect(html).toContain("Showing 50 of 50 nodes");
    expect(html.match(/<tr data-node=/g)).toHaveLength(50);

    // Filter by tag (RQ-38.2).
    controller.setTagFilter("canary");
    const byTag = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(byTag).toContain("Showing 2 of 50 nodes");
    expect(byTag.match(/<tr data-node=/g)).toHaveLength(2);
    expect(byTag).toContain("Node 19");
    expect(byTag).toContain("Node 42");
    expect(byTag).toContain("Run on tag canary");

    // Search within the filtered set (RQ-38.1).
    controller.setSearch("minima");
    const bySearch = render(h(AdminShell, { session: admin, transport, modes: null }));
    const searchTable = bySearch.match(/<table class="admin-fleet-table">[\s\S]*?<\/table>/)?.[0] ?? "";
    expect(bySearch).toContain("Showing 1 of 50 nodes");
    expect(searchTable).toContain("Node 19");
    expect(searchTable).not.toContain("Node 42");

    // State filter: offline only and problems only.
    controller.setSearch("");
    controller.setTagFilter("");
    controller.setStateFilter("offline");
    const offlineOnly = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(offlineOnly).toContain("Showing 1 of 50 nodes");
    expect(offlineOnly).toContain("Node 07");

    controller.setStateFilter("problems");
    const problemsOnly = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(problemsOnly).toContain("Showing 3 of 50 nodes");

    // Admin switches manually from Table to Cards on the 50-node fleet (RQ-38.1).
    controller.setStateFilter("all");
    controller.setViewMode("cards");
    const switchedToCards = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(switchedToCards).toContain('aria-pressed="true">Cards</button>');
    expect(switchedToCards.match(/class="admin-node-card"/g)).toHaveLength(50);

    // Fleet action on a tag runs only after the confirm dialog (section 2.2, RQ-38.2).
    controller.setViewMode("table");
    controller.setTagFilter("canary");
    controller.setFleetAction("status");
    expect(controller.requestFleetRun({ tag: "canary" })).toBe(true);
    expect(calls).toHaveLength(0);
    const withFleetDialog = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(withFleetDialog).toContain("Run status across canary as one job with one line per node.");
    await controller.confirmPending();
    expect(calls.at(-1)).toEqual({ node: "primary", action: "fleet.run", inputs: { action: "status", tag: "canary" } });
    expect(transport.jobs("primary")[0].log).toEqual(["Node 19: status ok", "Node 42: status ok"]);
  });

  it("shows all five RQ-20.1 alerts and derived problems on top and never changes state without Confirmation", async () => {
    const { transport, calls } = mockFleet(3, {
      overlay: true,
      overrides: {
        1: { state: "offline", up: false },
        2: { freeDiskGb: 30, totalDiskGb: 1000, backupState: "failed", version: "0.9.9", certDaysLeft: 7 },
      },
      alerts: [
        { kind: "node-down", node: "node-01", message: "Node 01 is down.", detail: "ssh unreachable" },
        { kind: "disk-full", node: "node-02", message: "The disk on Node 02 is nearly full.", detail: "30 GB free" },
        { kind: "memory-pressure", node: "primary", message: "Primary is short of memory.", detail: "PSI high" },
        { kind: "backup-failed", node: "node-02", message: "The last backup on Node 02 failed.", detail: "share full" },
        { kind: "update-failed", node: "node-02", message: "The last update on Node 02 failed.", detail: "checksum" },
      ],
    });
    const controller = dashboardFor(transport);
    await controller.load();

    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    for (const kind of ["node-down", "disk-full", "memory-pressure", "backup-failed", "update-failed", "cert-expiring", "older-version"]) {
      expect(html).toContain(`data-problem-kind="${kind}"`);
    }
    expect(html).toContain("Clean caches");
    expect(html).toContain("Back up now");
    expect(html).toContain("Update node");
    expect(html).toContain("Open Nodes");

    // Clicking Fix on disk-full opens Confirmation first; nothing ran yet.
    expect(controller.requestFix("disk-full:node-02")).toBe(true);
    expect(calls).toHaveLength(0);
    const confirmClean = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(confirmClean).toContain("Clean caches on Node 02. User data is untouched.");
    await controller.confirmPending();
    expect(calls[0]).toEqual({ node: "node-02", action: "storage.clean", inputs: { node: "node-02", kind: "caches" } });
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).not.toContain('data-problem-kind="disk-full"');

    // Risky fix (`update.run`) over the overlay receives `stepUp: required`, asks for password, then runs.
    expect(controller.requestFix("update-failed:node-02")).toBe(true);
    await controller.confirmPending();
    expect(calls).toHaveLength(1); // still 1: primary demanded step-up
    const stepUpHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(stepUpHtml).toContain("This action needs your password again.");
    expect(stepUpHtml).toContain('type="password"');
    await controller.confirmPending("admin-secret");
    expect(calls[1]).toEqual({ node: "node-02", action: "update.run", inputs: {} });
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).not.toContain('data-problem-kind="update-failed"');
  });

  it("sets and removes node tags through Confirmation and updates filters immediately", async () => {
    const { transport, calls } = mockFleet(3);
    const controller = dashboardFor(transport);
    await controller.load();

    expect(controller.requestTagSet("node-01", "night-pool")).toBe(true);
    expect(calls).toHaveLength(0);
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).toContain("Add tag night-pool to node-01.");
    await controller.confirmPending();
    expect(calls[0]).toEqual({ node: "primary", action: "fleet.tag.set", inputs: { node: "node-01", tag: "night-pool" } });
    expect(controller.snapshot().tags).toContain("night-pool");

    expect(controller.requestTagRemove("node-01", "night-pool")).toBe(true);
    await controller.confirmPending();
    expect(calls[1]).toEqual({ node: "primary", action: "fleet.tag.remove", inputs: { node: "node-01", tag: "night-pool" } });
    expect(controller.snapshot().tags).not.toContain("night-pool");
  });

  it("marks a slow node 'No answer yet' at the timeout and fills in when it answers later", async () => {
    let releaseSlow!: () => void;
    const delayPromise = new Promise<void>(resolve => { releaseSlow = resolve; });
    const { transport } = mockFleet(3, {
      overrides: { 2: { delayPromise, sessions: 5, usedGb: 110 } },
    });
    const controller = dashboardFor(transport, 15);
    await controller.load(15);

    const duringSlow = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(duringSlow).toContain('data-node="primary" data-status="ready"');
    expect(duringSlow).toContain('data-node="node-02" data-status="slow"');
    expect(duringSlow).toContain("Node 02</h3> <span>Member · No answer yet</span>");

    releaseSlow();
    await new Promise(resolve => setTimeout(resolve, 10));
    const afterFill = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterFill).toContain('data-node="node-02" data-status="ready"');
    expect(afterFill).toContain("110 / 128 GB");
  });

  it("collapses the fleet table into compact cards with 'More' on phone width and switches chart periods", async () => {
    const { transport, readCalls } = mockFleet(12);
    const controller = dashboardFor(transport);
    await controller.load();
    await controller.setPeriod("7d");
    controller.setMetric("watts");

    expect(readCalls.some(c => c.action === "metrics.history" && c.args.period === "7d")).toBe(true);
    const phoneHtml = render(h(AdminLayout, { session: admin, transport, modes: null, phone: true }));
    expect(phoneHtml).not.toContain('class="admin-fleet-table"');
    expect(phoneHtml).toContain("<summary>More</summary>");
    expect(phoneHtml).toContain("Fleet Watts over 7d");
  });

  it("rejects malformed summary, history and alerts payloads", () => {
    const node = { id: "primary", name: "Primary", state: "online" as const };
    expect(() => parseSummaryAnswer(node, "primary", null)).toThrow();
    expect(() => parseSummaryAnswer(node, "primary", { version: 123 })).toThrow();
    expect(() => parseHistoryAnswer({ series: [{ bad: true }] })).toThrow();
    expect(() => parseAlertsAnswer({ alerts: [{ kind: "fire", node: "primary" }] })).toThrow();
  });
});
