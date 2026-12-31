import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage, AdminShell } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { dashboardFor, matchesHistoryPeriod } from "./dashboardController";
import { DashboardPage, DashboardView } from "./DashboardPage";
import {
  defaultViewMode, fleetChartPoints, buildProblems, parseAlertsAnswer, parseHistoryAnswer, parseSummaryAnswer, TABLE_THRESHOLD,
  type MetricSample,
} from "./dashboardModel";
import { mockFleet } from "./mockFleet";
import { Window } from "happy-dom";

const admin: Session = {
  reachable: true, accounts: true, local: false,
  signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};

describe("T15 dashboard and fleet table (row A26)", () => {
  it("shows the chip name even when an older node sends an extra GPU field", async () => {
    const { transport } = mockFleet(3, {
      overrides: {
        0: { gpuName: "Apple M2 Ultra", gpuInUse: true },
        1: { gpuName: "Apple M3 Max", gpuInUse: true },
        2: { gpuName: "Apple M4 Pro", gpuInUse: true },
      },
    });
    const read = transport.read.bind(transport);
    transport.read = async (node, action, args) => {
      const result = await read(node, action, args);
      if (action === "dashboard.summary") {
        const card = result as { gpu: Record<string, unknown> };
        return { ...card, gpu: { ...card.gpu, untested: true } };
      }
      return result;
    };
    await dashboardFor(transport).load();
    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(html).toContain("Apple M2 Ultra · in use</dd>");
    expect(html).toContain("Apple M3 Max · in use</dd>");
    expect(html).toContain("Apple M4 Pro · in use</dd>");
    expect(html).not.toContain("untested chip");
  });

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
    expect(initialHtml).toContain("<h1>Fleet overview</h1>");
    const labels = initialHtml.replace(/<svg [^>]*aria-hidden="true"[^>]*>.*?<\/svg>/g, "");
    expect(labels).toMatch(/aria-current="page"[^>]*>Dashboard<\/a>/);
    expect(initialHtml).toContain('aria-pressed="true">Cards</button>');
    expect(initialHtml).toContain("No answer yet");

    await dashboardFor(transport).load();
    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(html.match(/<h[12]>Fleet overview<\/h[12]>/g)).toHaveLength(1);
    expect(html).toContain("<h2>Fleet metrics</h2>");
    expect(html.match(/class="admin-node-card"/g)).toHaveLength(3);
    expect(html).not.toContain('class="admin-fleet-table"');
    // RQ-11.1: up/down, served model, sessions in use, memory, GPU, temperature, version, last backup, bridges.
    expect(html).toContain("Primary · Up");
    expect(html).toContain("qwen3.8-27b-nvfp4-dflash2");
    expect(html).toMatch(/<dt>Sessions in use<\/dt><dd[^>]*>4<\/dd>/);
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
    expect(calls.at(-1)).toEqual({ primary: "primary", node: "primary", action: "fleet.run", inputs: { action: "status", inputs: {}, tag: "canary" } });
    expect(transport.jobs("primary")[0].log).toEqual(["Node 19: status ok", "Node 42: status ok"]);
    controller.setFleetAction("host.check");
    expect(controller.requestFleetRun({ nodes: ["node-19", "node-42"] })).toBe(true);
    await controller.confirmPending();
    expect(calls.at(-1)).toEqual({ primary: "primary", node: "primary", action: "fleet.run",
      inputs: { action: "host.check", inputs: {}, nodes: ["node-19", "node-42"] } });
    expect(transport.jobs("primary").at(-1)?.log).toEqual(["Node 19: host.check ok", "Node 42: host.check ok"]);
  });

  it("shows all five RQ-20.1 alerts and derived problems on top and never changes state without Confirmation", async () => {
    const { transport, calls } = mockFleet(3, {
      overlay: true,
      overrides: {
        1: { state: "offline", up: false },
        2: { freeDiskGb: 30, totalDiskGb: 1000, backupState: "failed", version: "0.9.9", certDaysLeft: 7, totalGb: 34, usedGb: 10 },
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
    for (const kind of ["node-down", "disk-full", "memory-pressure", "backup-failed", "update-failed", "cert-expiring", "older-version", "small-memory"]) {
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
    expect(calls[0]).toEqual({ primary: "primary", node: "node-02", action: "storage.clean", inputs: { node: "node-02", kind: "caches" } });
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).not.toContain('data-problem-kind="disk-full"');

    // Risky fix (`update.run`) over the overlay receives `stepUp: required`, asks for password, then runs.
    expect(controller.requestFix("update-failed:node-02")).toBe(true);
    await controller.confirmPending();
    expect(calls).toHaveLength(1); // still 1: primary demanded step-up
    const stepUpHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(stepUpHtml).toContain("This action needs your password again.");
    expect(stepUpHtml).toContain('type="password"');
    await controller.confirmPending("admin-secret");
    expect(calls[1]).toEqual({ primary: "primary", node: "node-02", action: "update.run", inputs: {} });
    expect(controller.requestFix("backup-failed:node-02")).toBe(true);
    await controller.confirmPending();
    expect(calls[2]).toEqual({ primary: "primary", node: "node-02", action: "backup.now", inputs: { nodes: ["node-02"] } });
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).not.toContain('data-problem-kind="update-failed"');
  });

  it("sets and removes node tags through Confirmation and updates filters immediately", async () => {
    const { transport, calls } = mockFleet(3);
    const controller = dashboardFor(transport);
    await controller.load();

    for (const tag of ["Night-Pool", "night_pool", "night.pool", "a".repeat(64)]) {
      expect(controller.requestTagSet("node-01", tag)).toBe(false);
    }
    expect(controller.requestTagSet("node-01", "night-pool")).toBe(true);
    expect(calls).toHaveLength(0);
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).toContain("Add tag night-pool to Node 01.");
    await controller.confirmPending();
    expect(calls[0]).toEqual({ primary: "primary", node: "primary", action: "fleet.tag.set", inputs: { node: "node-01", tag: "night-pool" } });
    expect(controller.snapshot().tags).toContain("night-pool");

    expect(controller.requestTagRemove("node-01", "night-pool")).toBe(true);
    await controller.confirmPending();
    expect(calls[1]).toEqual({ primary: "primary", node: "primary", action: "fleet.tag.remove", inputs: { node: "node-01", tag: "night-pool" } });
    expect(controller.snapshot().tags).not.toContain("night-pool");
  });

  it("has the tag controls on a real node, on its card and not on the Nodes page", async () => {
    const actions = {
      "dashboard.summary": { risk: "read", inputs: {} },
      "fleet.tag.set": { risk: "change", inputs: { node: "pick:node.list", tag: "name" } },
      "fleet.tag.remove": { risk: "change", inputs: { node: "pick:node.list", tag: "name" } },
    };
    const transport = await connectAdmin(async message => message.type === "admin/nodes"
      ? { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "Attic", state: "online" }] } }
      : { status: 200, body: { actions } }, true);
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).toContain('aria-label="New tag for Attic"');
    const nodes = render(h(AdminPage, { area: "nodes", node: transport.nodes[0], session: admin, transport, openJob: () => {} }));
    expect(nodes).not.toContain("Add tag");
  });

  it("refreshes on mount and replaces fleet tags using only the primary summary", async () => {
    const { transport, readCalls } = mockFleet(3);
    const read = transport.read.bind(transport);
    let primaryTags: Record<string, string[]> = { "node-01": ["canary"], "node-02": ["batch"] };
    transport.read = async (node, action, args) => {
      const answer = await read(node, action, args);
      if (action !== "dashboard.summary") return answer;
      return { ...(answer as Record<string, unknown>), tags: ["stale"],
        fleetTags: node === transport.primary ? primaryTags : { "node-01": ["stale"] } };
    };
    const controller = dashboardFor(transport);
    const first = controller.ensureLoaded();
    expect(controller.ensureLoaded()).toBe(first);
    await first;
    expect(controller.snapshot().tags).toEqual(["batch", "canary"]);

    primaryTags = { "node-02": ["batch"] };
    await controller.ensureLoaded();
    expect(controller.snapshot().cards.find(card => card.id === "node-01")?.tags).toEqual([]);
    expect(controller.snapshot().tags).toEqual(["batch"]);

    primaryTags = {};
    await controller.ensureLoaded();
    expect(controller.snapshot().tags).toEqual([]);
    expect(readCalls.filter(call => call.action === "alerts.list")).toHaveLength(3);
    expect(readCalls.filter(call => call.action === "dashboard.summary")).toHaveLength(9);
  });

  it("discards a primary summary that arrives after a newer refresh", async () => {
    const { transport } = mockFleet(1);
    const read = transport.read.bind(transport);
    let release!: () => void;
    const delayed = new Promise<void>(resolve => { release = resolve; });
    let requests = 0;
    transport.read = async (node, action, args) => {
      const answer = await read(node, action, args);
      if (action !== "dashboard.summary") return answer;
      const older = ++requests === 1;
      if (older) await delayed;
      return { ...(answer as Record<string, unknown>), fleetTags: older ? { primary: ["old"] } : {} };
    };
    const controller = dashboardFor(transport, 15);
    await controller.ensureLoaded();
    await controller.ensureLoaded();
    release();
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(controller.snapshot().tags).toEqual([]);
  });

  it("shows fleet pending, failure, and a successful retry without advancing a stale timestamp", async () => {
    const { transport } = mockFleet(2);
    const read = transport.read;
    let rejectAlerts = false;
    transport.read = async (node, action, args) => {
      if (rejectAlerts && action === "alerts.list") throw new Error("alerts unavailable");
      return read(node, action, args);
    };
    const controller = dashboardFor(transport);
    const view = () => render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(controller.snapshot().fleetCheck).toEqual({ phase: "pending" });
    const first = controller.load();
    expect(view()).not.toContain("Check complete.");
    await first;
    const lastSuccess = controller.snapshot().fleetCheck.lastSuccess;
    expect(lastSuccess).toBeGreaterThan(0);
    rejectAlerts = true;
    const failed = controller.load();
    expect(controller.snapshot().fleetCheck).toEqual({ phase: "pending", lastSuccess });
    await failed;
    expect(controller.snapshot().fleetCheck).toEqual({ phase: "failed", lastSuccess });
    expect(view()).toContain('data-admin-control="retry-fleet"');
    expect(view()).not.toContain("No active problems");
    rejectAlerts = false;
    await controller.load();
    expect(controller.snapshot().fleetCheck.phase).toBe("complete");
    expect(controller.snapshot().fleetCheck.lastSuccess).toBeGreaterThanOrEqual(lastSuccess!);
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

  it("marks a previously ready member 'No answer yet' when its remount summary misses the deadline and updates on late reply", async () => {
    const { transport } = mockFleet(3, {
      overrides: { 2: { sessions: 2, usedGb: 80 } },
    });
    const baseRead = transport.read.bind(transport);
    let delayRemountSummary = false;
    let nextSessions = 2;
    let nextUsedGb = 80;
    let releaseLateSummary!: () => void;
    const lateSummaryGate = new Promise<void>(resolve => { releaseLateSummary = resolve; });

    transport.read = async (node, action, args) => {
      if (node === "node-02" && action === "dashboard.summary" && delayRemountSummary) {
        await lateSummaryGate;
      }
      const answer = await baseRead(node, action, args);
      if (node === "node-02" && action === "dashboard.summary") {
        return {
          ...(answer as Record<string, unknown>),
          sessions: nextSessions,
          memory: { usedGb: nextUsedGb, totalGb: 128 },
        };
      }
      return answer;
    };

    const controller = dashboardFor(transport, 15);
    await controller.ensureLoaded();
    const firstHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(firstHtml).toContain('data-node="node-02" data-status="ready"');
    expect(firstHtml).toContain("Node 02</h3> <span>Member · Up</span>");
    expect(firstHtml).toContain("80 / 128 GB");

    // Remount: node-02 summary now misses the deadline even though a ready card was cached.
    delayRemountSummary = true;
    nextSessions = 7;
    nextUsedGb = 116;
    await controller.ensureLoaded();

    const remountSlowCards = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(remountSlowCards).toContain('data-node="node-02" data-status="slow"');
    expect(remountSlowCards).toContain("Node 02</h3> <span>Member · No answer yet</span>");

    controller.setViewMode("table");
    const remountSlowTable = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(remountSlowTable).toContain('<tr data-node="node-02" data-status="slow">');
    expect(remountSlowTable).toMatch(/<td[^>]*>No answer yet<\/td>/);

    controller.setViewMode("cards");
    releaseLateSummary();
    await new Promise(resolve => setTimeout(resolve, 10));

    const afterLateReply = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterLateReply).toContain('data-node="node-02" data-status="ready"');
    expect(afterLateReply).toContain("Node 02</h3> <span>Member · Up</span>");
    expect(afterLateReply).toMatch(/<dt>Sessions in use<\/dt><dd[^>]*>7<\/dd>/);
    expect(afterLateReply).toContain("116 / 128 GB");
  });

  it("bounds primary alerts wait so a stalled alerts read cannot block remount refreshes, confirmations or overwrite newer alerts", async () => {
    const { transport, readCalls } = mockFleet(3);
    const baseRead = transport.read.bind(transport);
    let alertsCall = 0;
    let releaseFirstAlerts!: () => void;
    const firstAlertsGate = new Promise<void>(resolve => { releaseFirstAlerts = resolve; });
    let releaseThirdAlerts!: () => void;
    const thirdAlertsGate = new Promise<void>(resolve => { releaseThirdAlerts = resolve; });

    transport.read = async (node, action, args) => {
      const answer = await baseRead(node, action, args);
      if (action === "alerts.list") {
        const round = ++alertsCall;
        if (round === 1) {
          await firstAlertsGate;
          return {
            alerts: [{ kind: "disk-full", node: "node-01", message: "Stale disk alert.", detail: "round-1" }],
          };
        }
        if (round === 2) {
          return {
            alerts: [{ kind: "memory-pressure", node: "primary", message: "Fresh memory alert.", detail: "round-2" }],
          };
        }
        await thirdAlertsGate;
        return { alerts: [] };
      }
      return answer;
    };

    const controller = dashboardFor(transport, 15);
    const firstMount = controller.ensureLoaded();
    // Concurrent mount before deadline coalesces onto the in-flight refresh.
    expect(controller.ensureLoaded()).toBe(firstMount);
    expect(readCalls.filter(call => call.action === "alerts.list")).toHaveLength(1);
    expect(readCalls.filter(call => call.action === "dashboard.summary")).toHaveLength(3);

    // Hold alerts #1 open across three deadlines; firstMount still settles at its deadline.
    await new Promise(resolve => setTimeout(resolve, 45));
    await firstMount;
    expect(controller.snapshot().loadedOnce).toBe(true);

    // Remount starts a fresh refresh round instead of attaching to the stalled alerts #1 read.
    const secondMount = controller.ensureLoaded();
    expect(secondMount).not.toBe(firstMount);
    expect(controller.ensureLoaded()).toBe(secondMount);
    await secondMount;
    expect(readCalls.filter(call => call.action === "alerts.list")).toHaveLength(2);
    expect(readCalls.filter(call => call.action === "dashboard.summary")).toHaveLength(6);
    expect(controller.snapshot().alerts).toEqual([
      { kind: "memory-pressure", node: "primary", message: "Fresh memory alert.", detail: "round-2" },
    ]);

    // Deliver the old round-1 alerts reply last; it must not replace round-2 alerts.
    releaseFirstAlerts();
    await new Promise(resolve => setTimeout(resolve, 10));
    expect(controller.snapshot().alerts).toEqual([
      { kind: "memory-pressure", node: "primary", message: "Fresh memory alert.", detail: "round-2" },
    ]);

    // A confirmation whose post-action refresh hits a slow alerts read finishes within the deadline and clears busy.
    expect(controller.requestTagSet("node-01", "canary")).toBe(true);
    await controller.confirmPending();
    expect(controller.snapshot().busy).toBe(false);
    expect(readCalls.filter(call => call.action === "alerts.list")).toHaveLength(3);
    releaseThirdAlerts();
    await new Promise(resolve => setTimeout(resolve, 10));
    expect(controller.snapshot().alerts).toEqual([]);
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

  it("drops a delayed action rejection after switching nodes and across subsequent remounts", async () => {
    const { transport } = mockFleet(3, {
      overrides: { 1: { backupState: "failed" } },
      alerts: [{ kind: "backup-failed", node: "node-01", message: "The last backup on Node 01 failed.", detail: "share full" }],
    });
    const baseRun = transport.run.bind(transport);
    let rejectBackup!: (reason?: unknown) => void;
    const heldBackup = new Promise<never>((_resolve, reject) => { rejectBackup = reject; });
    transport.run = async (request, token) => {
      if (request.node === "node-01" && request.action === "backup.now") {
        return heldBackup;
      }
      return baseRun(request, token);
    };

    const noop = () => {};
    const primaryNode = transport.nodes[0];
    const node01 = transport.nodes[1];
    const node02 = transport.nodes[2];
    const controller = dashboardFor(transport, 15);

    // Mount node-01 view and dispatch a backup fix whose rejection is withheld.
    render(h(AdminPage, { area: "dashboard", node: node01, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    expect(controller.requestFix("backup-failed:node-01")).toBe(true);
    const pendingConfirm = controller.confirmPending();

    // Switch target selection to node-02 and run its mount refresh before the old action rejects.
    render(h(AdminPage, { area: "dashboard", node: node02, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    expect(controller.snapshot().busy).toBe(false);

    rejectBackup(new Error("share unreachable"));
    await pendingConfirm;

    expect(controller.snapshot().message).toBe("");
    const node02Html = render(h(AdminPage, { area: "dashboard", node: node02, session: admin, transport, openJob: noop }));
    expect(node02Html).toContain("<h1>Fleet overview</h1>");
    expect(node02Html).not.toContain("The action could not be completed.");

    // Next primary mount and another node-01 remount must not display the stale failure either.
    render(h(AdminPage, { area: "dashboard", node: primaryNode, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    const primaryHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(primaryHtml).not.toContain("The action could not be completed.");

    render(h(AdminPage, { area: "dashboard", node: node01, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    const node01RemountHtml = render(h(AdminPage, { area: "dashboard", node: node01, session: admin, transport, openJob: noop }));
    expect(node01RemountHtml).not.toContain("The action could not be completed.");

    // Also verify when initiated from the default primary Dashboard view before switching to node-02.
    let rejectFromPrimary!: (reason?: unknown) => void;
    const heldFromPrimary = new Promise<never>((_resolve, reject) => { rejectFromPrimary = reject; });
    transport.run = async (request, token) => {
      if (request.node === "node-01" && request.action === "backup.now") {
        return heldFromPrimary;
      }
      return baseRun(request, token);
    };
    render(h(AdminShell, { session: admin, transport, modes: null }));
    await controller.ensureLoaded();
    expect(controller.requestFix("backup-failed:node-01")).toBe(true);
    const pendingFromPrimary = controller.confirmPending();

    render(h(AdminPage, { area: "dashboard", node: node02, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    rejectFromPrimary(new Error("timeout"));
    await pendingFromPrimary;

    expect(controller.snapshot().message).toBe("");
    expect(render(h(AdminPage, { area: "dashboard", node: node02, session: admin, transport, openJob: noop })))
      .not.toContain("The action could not be completed.");
    render(h(AdminShell, { session: admin, transport, modes: null }));
    await controller.ensureLoaded();
    expect(render(h(AdminShell, { session: admin, transport, modes: null })))
      .not.toContain("The action could not be completed.");
  });

  it("renders a failure once in its active initiating view and consumes it across node switch or remount", async () => {
    const { transport } = mockFleet(3, {
      overrides: { 1: { backupState: "failed" } },
      alerts: [{ kind: "backup-failed", node: "node-01", message: "The last backup on Node 01 failed.", detail: "share full" }],
    });
    transport.run = async () => {
      throw new Error("backup failed");
    };

    const noop = () => {};
    const primaryNode = transport.nodes[0];
    const node01 = transport.nodes[1];
    const node02 = transport.nodes[2];
    const controller = dashboardFor(transport, 15);

    // Active primary view initiates a fix on node-01 that fails while the view remains active.
    render(h(AdminPage, { area: "dashboard", node: primaryNode, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    expect(controller.requestFix("backup-failed:node-01")).toBe(true);
    await controller.confirmPending();

    const activeHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(activeHtml).toContain('<p role="status">The action could not be completed.</p>');
    expect(activeHtml.match(/The action could not be completed\./g)).toHaveLength(1);

    // Same-node remount consumes the prior view's failure so it is not repeated.
    await controller.ensureLoaded();
    expect(controller.snapshot().message).toBe("");
    const remountPrimaryHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(remountPrimaryHtml).not.toContain("The action could not be completed.");

    // A failure in node-01's active view renders once there, never leaks to node-02, and clears on leaveView.
    render(h(AdminPage, { area: "dashboard", node: node01, session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    expect(controller.requestFix("backup-failed:node-01")).toBe(true);
    await controller.confirmPending();
    const activeNode01Html = render(h(AdminPage, { area: "dashboard", node: node01, session: admin, transport, openJob: noop }));
    expect(activeNode01Html.match(/The action could not be completed\./g)).toHaveLength(1);

    const switchedNode02Html = render(h(AdminPage, { area: "dashboard", node: node02, session: admin, transport, openJob: noop }));
    expect(switchedNode02Html).not.toContain("The action could not be completed.");
    controller.leaveView();
    expect(controller.snapshot().message).toBe("");
  });

  it("ignores stale replies from overlapping setPeriod calls across period switches and mount refreshes", async () => {
    const { transport } = mockFleet(3);
    const baseRead = transport.read.bind(transport);
    let holdSevenDayNode01 = true;
    let releaseSevenDayNode01!: () => void;
    const sevenDayGate = new Promise<void>(resolve => { releaseSevenDayNode01 = resolve; });
    let holdFirstThirtyDay = false;
    let releaseFirstThirtyDay!: () => void;
    const firstThirtyDayGate = new Promise<void>(resolve => { releaseFirstThirtyDay = resolve; });

    transport.read = async (node, action, args) => {
      if (action === "metrics.history" && node === "node-01" && args.period === "7d" && holdSevenDayNode01) {
        holdSevenDayNode01 = false;
        await sevenDayGate;
      }
      if (action === "metrics.history" && node === "node-02" && args.period === "30d" && holdFirstThirtyDay) {
        holdFirstThirtyDay = false;
        await firstThirtyDayGate;
        const stale = (await baseRead(node, action, args)) as { node: string; period: string; series: Record<string, unknown>[] };
        return { ...stale, series: stale.series.slice(0, 5) };
      }
      return baseRead(node, action, args);
    };

    const noop = () => {};
    const controller = dashboardFor(transport, 15);
    await controller.ensureLoaded();

    // Start a 7d selection whose node-01 reply is held, switch node, refresh on mount, and complete 30d.
    const sevenDayPromise = controller.setPeriod("7d");
    render(h(AdminPage, { area: "dashboard", node: transport.nodes[2], session: admin, transport, openJob: noop }));
    await controller.ensureLoaded();
    await controller.setPeriod("30d");

    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series.primary).toHaveLength(24);
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);

    // Releasing the old 7d reply (16 samples) must not overwrite the 24-sample 30d series.
    releaseSevenDayNode01();
    await sevenDayPromise;
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    const html = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(html).toContain("Fleet Sessions over 30d");

    // Overlapping 30d -> 7d -> 30d calls also reject an older generation's same-period reply.
    holdFirstThirtyDay = true;
    const staleThirtyDay = controller.setPeriod("30d");
    await controller.setPeriod("7d");
    await controller.setPeriod("30d");
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);

    releaseFirstThirtyDay();
    await staleThirtyDay;
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);
  });

  it("prevents delayed mount history and summary replies from overwriting a newer selected period", async () => {
    const { transport } = mockFleet(3);
    const baseRead = transport.read.bind(transport);
    let holdInitialMountReads = true;
    let releaseInitialMountReads!: () => void;
    const initialMountGate = new Promise<void>(resolve => { releaseInitialMountReads = resolve; });

    transport.read = async (node, action, args) => {
      if (node === "node-01" && holdInitialMountReads && (action === "metrics.history" || action === "dashboard.summary")) {
        await initialMountGate;
      }
      return baseRead(node, action, args);
    };

    const controller = dashboardFor(transport, 15);
    await controller.ensureLoaded(15);
    holdInitialMountReads = false;

    await controller.setPeriod("30d");
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series.primary).toHaveLength(24);
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);

    // Releasing the delayed 24h mount history/summary (8 samples) must keep 30d's 24 samples intact.
    releaseInitialMountReads();
    await new Promise(resolve => setTimeout(resolve, 10));
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    expect(controller.snapshot().cards.find(card => card.id === "node-01")?.status).toBe("ready");
  });

  it("prevents cross-period sample mixing on node and fleet charts during 7d -> 30d while a node reply is outstanding or fails", async () => {
    const constantSeries = (sessions: number, count: number): MetricSample[] =>
      Array.from({ length: count }, (_, idx) => ({
        ts: 1_764_800_000 + idx * 300,
        sessions,
        tokens_per_sec: 30,
        mem_used_bytes: 64 * 1e9,
        mem_total_bytes: 128 * 1e9,
        temp_c: 50,
        disk_used_bytes: 400 * 1e9,
        disk_total_bytes: 1000 * 1e9,
        watts: 70,
      }));

    const { transport } = mockFleet(3);
    const baseRead = transport.read.bind(transport);
    let node01ThirtyDayGate: Promise<unknown> | null = null;
    let resolveNode01ThirtyDay!: (value: unknown) => void;
    let rejectNode01ThirtyDay!: (reason?: unknown) => void;

    const holdNextNode01ThirtyDay = () => {
      node01ThirtyDayGate = new Promise<unknown>((resolve, reject) => {
        resolveNode01ThirtyDay = resolve;
        rejectNode01ThirtyDay = reject;
      });
    };

    transport.read = async (node, action, args) => {
      if (action === "metrics.history") {
        if (args.period === "7d") {
          const val = node === "primary" ? 10 : node === "node-01" ? 70 : 20;
          return { node, period: "7d", series: constantSeries(val, 16) };
        }
        if (args.period === "30d") {
          if (node === "node-01" && node01ThirtyDayGate) {
            const pending = node01ThirtyDayGate;
            node01ThirtyDayGate = null;
            return pending;
          }
          const val = node === "primary" ? 3 : node === "node-01" ? 11 : 5;
          return { node, period: "30d", series: constantSeries(val, 24) };
        }
      }
      return baseRead(node, action, args);
    };

    const controller = dashboardFor(transport, 15);
    await controller.ensureLoaded();
    await controller.setPeriod("7d");

    const sevenDaySnapshot = controller.snapshot();
    const sevenDayHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(sevenDayHtml).toContain('aria-label="Primary Sessions chart: 10"');
    expect(sevenDayHtml).toContain('aria-label="Node 01 Sessions chart: 70"');
    expect(sevenDayHtml).toContain('aria-label="Node 02 Sessions chart: 20"');
    expect(sevenDayHtml).toContain('aria-label="Fleet Sessions over 7d: 100"');

    // View-level guard: rendering a 7d snapshot with a 30d selection never displays 7d samples.
    const mismatchedViewHtml = render(h(DashboardView, {
      state: { ...sevenDaySnapshot, period: "30d" },
      node: transport.nodes[0],
      session: admin,
      phone: false,
      primaryCatalogue: transport.catalogue(transport.primary),
      jobsCount: 0,
      dashboardActions: [],
      transport,
      openJob: () => {},
      handlers: {
        onViewMode: () => {}, onSearch: () => {}, onStateFilter: () => {}, onTagFilter: () => {},
        onMetric: () => {}, onPeriod: () => {}, onToggleSelect: () => {}, onFleetAction: () => {},
        onFleetRun: () => {}, onFix: () => {}, onTagSet: () => {}, onTagRemove: () => {},
        onConfirmPending: () => {}, onCancelPending: () => {}, onCloseOnce: () => {}, openArea: () => {},
      },
    }));
    expect(mismatchedViewHtml).toContain('<span class="admin-sparkline-empty" aria-label="Node 01 Sessions chart">No samples yet</span>');
    expect(mismatchedViewHtml).toContain('<span class="admin-sparkline-empty" aria-label="Fleet Sessions over 30d">No samples yet</span>');

    // Switch 7d -> 30d while withholding node-01's reply, then reject node-01.
    holdNextNode01ThirtyDay();
    const pendingRejectSwitch = controller.setPeriod("30d");
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series).toEqual({});

    await new Promise(resolve => setTimeout(resolve, 10));
    expect(controller.snapshot().series.primary).toHaveLength(24);
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);
    expect(controller.snapshot().series["node-01"]).toBeUndefined();
    expect(fleetChartPoints(controller.snapshot().series, "sessions")).toEqual(Array(24).fill(8));

    const whileOutstandingCards = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(whileOutstandingCards).toContain('aria-label="Primary Sessions chart: 3"');
    expect(whileOutstandingCards).toContain('<span class="admin-sparkline-empty" aria-label="Node 01 Sessions chart">No samples yet</span>');
    expect(whileOutstandingCards).not.toContain("Node 01 Sessions chart: 70");
    expect(whileOutstandingCards).toContain('aria-label="Node 02 Sessions chart: 5"');
    expect(whileOutstandingCards).toContain('aria-label="Fleet Sessions over 30d: 8"');

    controller.setViewMode("table");
    const whileOutstandingTable = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(whileOutstandingTable).toContain('<span class="admin-sparkline-empty" aria-label="Node 01 Sessions chart">No samples yet</span>');
    expect(whileOutstandingTable).toContain('aria-label="Fleet Sessions over 30d: 8"');
    controller.setViewMode("cards");

    rejectNode01ThirtyDay(new Error("node-01 metrics timeout"));
    await pendingRejectSwitch;

    expect(controller.snapshot().series["node-01"]).toBeUndefined();
    const afterRejectHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterRejectHtml).toContain('<span class="admin-sparkline-empty" aria-label="Node 01 Sessions chart">No samples yet</span>');
    expect(afterRejectHtml).toContain('aria-label="Fleet Sessions over 30d: 8"');

    // Reload 7d, then switch 7d -> 30d where node-01's outstanding reply explicitly returns period "7d".
    await controller.setPeriod("7d");
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).toContain('aria-label="Node 01 Sessions chart: 70"');

    holdNextNode01ThirtyDay();
    const pendingMismatchSwitch = controller.setPeriod("30d");
    await new Promise(resolve => setTimeout(resolve, 10));
    expect(render(h(AdminShell, { session: admin, transport, modes: null }))).toContain('aria-label="Fleet Sessions over 30d: 8"');

    resolveNode01ThirtyDay({ node: "node-01", period: "7d", series: constantSeries(70, 16) });
    await pendingMismatchSwitch;

    expect(controller.snapshot().series["node-01"]).toBeUndefined();
    const afterMismatchHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterMismatchHtml).toContain('<span class="admin-sparkline-empty" aria-label="Node 01 Sessions chart">No samples yet</span>');
    expect(afterMismatchHtml).toContain('aria-label="Fleet Sessions over 30d: 8"');
  });

  it("requires an explicit matching response period before overwriting verified 30d samples on remount refresh or setPeriod", async () => {
    expect(matchesHistoryPeriod({ node: "node-01", period: "30d", series: [] }, "30d")).toBe(true);
    expect(matchesHistoryPeriod({ node: "node-01", period: "7d", series: [] }, "30d")).toBe(false);
    expect(matchesHistoryPeriod({ node: "node-01", series: [] }, "30d")).toBe(false);
    expect(matchesHistoryPeriod([], "30d")).toBe(false);
    expect(matchesHistoryPeriod(null, "30d")).toBe(false);

    const constantSeries = (sessions: number, count: number): MetricSample[] =>
      Array.from({ length: count }, (_, idx) => ({
        ts: 1_764_800_000 + idx * 300,
        sessions,
        tokens_per_sec: 30,
        mem_used_bytes: 64 * 1e9,
        mem_total_bytes: 128 * 1e9,
        temp_c: 50,
        disk_used_bytes: 400 * 1e9,
        disk_total_bytes: 1000 * 1e9,
        watts: 70,
      }));

    const { transport } = mockFleet(3);
    const baseRead = transport.read.bind(transport);
    let returnPeriodlessHistory = true;

    transport.read = async (node, action, args) => {
      if (action === "metrics.history") {
        if (returnPeriodlessHistory && node === "node-01") {
          return { node, series: constantSeries(77, 16) };
        }
        if (returnPeriodlessHistory && node === "node-02") {
          return constantSeries(88, 16);
        }
        if (args.period === "30d") {
          const val = node === "primary" ? 3 : node === "node-01" ? 11 : 5;
          return { node, period: "30d", series: constantSeries(val, 24) };
        }
      }
      return baseRead(node, action, args);
    };

    const controller = dashboardFor(transport, 15);
    // Initial 24h load: periodless/bare-array history answers are rejected, while empty-series 24h summary fallback still seeds 8 samples.
    await controller.ensureLoaded();
    expect(controller.snapshot().period).toBe("24h");
    expect(controller.snapshot().series["node-01"]).toHaveLength(8);
    expect(controller.snapshot().series["node-02"]).toHaveLength(8);

    // Load verified 30d samples across all 3 nodes (3 + 11 + 5 = 19).
    returnPeriodlessHistory = false;
    await controller.setPeriod("30d");
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);
    const verifiedHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(verifiedHtml).toContain('aria-label="Node 01 Sessions chart: 11"');
    expect(verifiedHtml).toContain('aria-label="Node 02 Sessions chart: 5"');
    expect(verifiedHtml).toContain('aria-label="Fleet Sessions over 30d: 19"');

    // Current-generation remount refresh returning valid samples without `period` (object on node-01, bare array on node-02) keeps verified 30d intact.
    returnPeriodlessHistory = true;
    await controller.ensureLoaded();
    expect(controller.snapshot().period).toBe("30d");
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    expect(controller.snapshot().series["node-01"][0].sessions).toBe(11);
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);
    expect(controller.snapshot().series["node-02"][0].sessions).toBe(5);
    const afterRemountHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterRemountHtml).toContain('aria-label="Node 01 Sessions chart: 11"');
    expect(afterRemountHtml).toContain('aria-label="Node 02 Sessions chart: 5"');
    expect(afterRemountHtml).toContain('aria-label="Fleet Sessions over 30d: 19"');

    // Current-generation setPeriod("30d") returning periodless object or bare array also leaves verified 30d samples intact.
    await controller.setPeriod("30d");
    expect(controller.snapshot().series["node-01"]).toHaveLength(24);
    expect(controller.snapshot().series["node-01"][0].sessions).toBe(11);
    expect(controller.snapshot().series["node-02"]).toHaveLength(24);
    expect(controller.snapshot().series["node-02"][0].sessions).toBe(5);
    const afterSetPeriodHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(afterSetPeriodHtml).toContain('aria-label="Node 01 Sessions chart: 11"');
    expect(afterSetPeriodHtml).toContain('aria-label="Node 02 Sessions chart: 5"');
    expect(afterSetPeriodHtml).toContain('aria-label="Fleet Sessions over 30d: 19"');
  });

  it("rejects malformed summary, history and alerts payloads", () => {
    const node = { id: "primary", name: "Primary", state: "online" as const };
    expect(() => parseSummaryAnswer(node, "primary", null)).toThrow();
    expect(() => parseSummaryAnswer(node, "primary", { version: 123 })).toThrow();
    expect(() => parseHistoryAnswer({ series: [{ bad: true }] })).toThrow();
    expect(() => parseAlertsAnswer({ alerts: [{ kind: "fire", node: "primary" }] })).toThrow();
  });

  it("X5 + F14: provides clear-filters on filtered/empty views, scopes selection to matching nodes, and marks offline telemetry unavailable with recovery", async () => {
    const { transport, calls } = mockFleet(55, {
      overrides: {
        7: { state: "offline", up: false },
        19: { tags: ["canary"], sessions: 9 },
        42: { tags: ["canary"], sessions: 2 },
      },
    });
    const controller = dashboardFor(transport);
    await controller.load();

    // > 50 nodes pages cleanly at 50 per page and exposes sortable column controls (F14).
    const firstPage = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(firstPage).toContain("Showing 1–50 of 55 nodes");
    expect(firstPage).toContain("Page 1 of 2");
    expect(firstPage).toContain('data-admin-control="dashboard.sort.sessions"');
    controller.setPage(2);
    const secondPage = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(secondPage).toContain("Showing 51–55 of 55 nodes");
    expect(secondPage).toContain("Page 2 of 2");
    controller.setSort("sessions");
    controller.setSort("sessions"); // descending puts 9-session Node 19 first and offline Node 07 last
    const sortedDesc = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(sortedDesc).toContain('aria-sort="descending"');
    expect(sortedDesc.indexOf("Node 19")).toBeLessThan(sortedDesc.indexOf("Node 42"));

    // Offline node row and card use unavailable wording and recovery actions instead of 0 / 0 GB or Off (X5).
    controller.setStateFilter("offline");
    const offlineTable = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(offlineTable).toContain('data-admin-control="dashboard.clear-filters"');
    expect(offlineTable).toContain("Unavailable");
    expect(offlineTable).not.toContain("0 / 0 GB");
    expect(offlineTable).toContain('data-admin-control="dashboard.retry-node.node-07"');
    expect(offlineTable).toContain('data-admin-control="dashboard.open-node.node-07"');

    controller.setViewMode("cards");
    const offlineCard = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(offlineCard).toContain("Live readings are unavailable while this node is offline.");
    expect(offlineCard).not.toContain("0 / 0 GB");
    expect(offlineCard).toContain("Retry check");

    // Empty filtered state offers a clear-filters recovery control that restores the full fleet (X5).
    controller.setViewMode("table");
    controller.setSearch("no-such-machine");
    const emptyFiltered = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(emptyFiltered).toContain("No nodes match the current search and filters.");
    expect(emptyFiltered).toContain('data-admin-control="dashboard.empty-clear-filters"');
    controller.clearFilters();
    expect(controller.snapshot().filtered).toHaveLength(55);

    // Selection is scoped to the active filter and omitted when no bulk action is supported (X5 + F14).
    controller.toggleSelectNode("node-01");
    controller.toggleSelectNode("node-19");
    controller.setTagFilter("canary");
    const scopedHtml = render(h(AdminShell, { session: admin, transport, modes: null }));
    expect(scopedHtml).toContain("1 of 2 matching nodes selected (1 outside filter excluded)");
    expect(scopedHtml).toContain("Run on 1 selected matching node");

    // Without fleet.run in primaryCatalogue, selection checkboxes do not render (F14).
    const noBulkHtml = render(h(DashboardView, {
      state: controller.snapshot(),
      node: transport.nodes[0],
      session: admin,
      phone: false,
      primaryCatalogue: [],
      jobsCount: 0,
      dashboardActions: [],
      transport,
      openJob: () => {},
      handlers: {
        onViewMode: () => {}, onSearch: () => {}, onStateFilter: () => {}, onTagFilter: () => {},
        onMetric: () => {}, onPeriod: () => {}, onToggleSelect: () => {}, onFleetAction: () => {},
        onFleetRun: () => {}, onFix: () => {}, onTagSet: () => {}, onTagRemove: () => {},
        onConfirmPending: () => {}, onCancelPending: () => {}, onCloseOnce: () => {}, openArea: () => {},
      },
    }));
    expect(noBulkHtml).not.toContain('type="checkbox"');
    expect(calls).toHaveLength(0);
  });

  it("clicking Retry check on an offline node card asks that node for a fresh summary and shows its readings", async () => {
    const { transport, readCalls } = mockFleet(3, { overrides: { 2: { state: "offline", up: false, sessions: 7 } } });
    // Set up an isolated DOM so React can mount without disturbing the node-environment tests above.
    const win = new Window({ url: "http://localhost/" });
    const globals = globalThis as Record<string, unknown>;
    const prev: Record<string, unknown> = {};
    for (const key of ["document", "window", "HTMLElement", "Element", "Node", "MouseEvent", "Event"]) {
      prev[key] = globals[key];
    }
    globals.document = win.document;
    globals.window = win;
    globals.HTMLElement = win.HTMLElement;
    globals.Element = win.Element;
    globals.Node = win.Node;
    globals.MouseEvent = win.MouseEvent;
    globals.Event = win.Event;
    globals.IS_REACT_ACT_ENVIRONMENT = true;
    const { act } = await import("react");
    const { createRoot } = await import("react-dom/client");
    const host = win.document.createElement("div");
    win.document.body.appendChild(host);
    const root = createRoot(host as unknown as Parameters<typeof createRoot>[0]);
    await act(async () => {
      root.render(h(DashboardPage, {
        node: transport.nodes.find(item => item.id === "node-02")!,
        session: admin,
        transport,
        openJob: () => {},
        openArea: () => {},
      }));
    });
    // The offline card renders the retry control with its "Down" state and unavailable readings.
    const card = host.querySelector('article[data-node="node-02"]');
    expect(card?.getAttribute("data-status")).toBe("offline");
    const retry = card?.querySelector('button[data-admin-control="dashboard.retry-node.node-02"]');
    expect(retry?.textContent).toBe("Retry check");
    expect(host.innerHTML).toContain("Member · Down");
    expect(host.innerHTML).toContain("Unavailable");
    // The placeholder card shows "Unavailable" for its readings before the fresh summary arrives.
    expect(card?.innerHTML).toContain(">Unavailable<");

    const readBefore = readCalls.length;
    // Click the control; the page-level handler calls the real controller's retryNode for that node only.
    await act(async () => { retry?.dispatchEvent(new win.MouseEvent("click", { bubbles: true })); });
    expect(readCalls.slice(readBefore)).toEqual([{ node: "node-02", action: "dashboard.summary", args: {} }]);

    // The card refreshes from the fresh summary: now showing its real readings instead of "Unavailable".
    const refreshed = host.querySelector('article[data-node="node-02"]');
    expect(refreshed?.getAttribute("data-status")).toBe("offline");
    expect(refreshed?.innerHTML).toContain("Member · Down");
    expect(refreshed?.innerHTML).toContain("0.9.10");
    expect(refreshed?.innerHTML).toContain("qwen3.8-27b-nvfp4-dflash2");
    expect(refreshed?.innerHTML).toContain("74 / 128 GB");
    expect(refreshed?.innerHTML).toContain("NVIDIA GB10 · in use");
    expect(refreshed?.innerHTML).toContain("51 °C");
    expect(refreshed?.innerHTML).toContain("ok (2026-12-04)");
    await act(async () => { root.unmount(); });
    for (const key of ["document", "window", "HTMLElement", "Element", "Node", "MouseEvent", "Event"]) {
      globals[key] = prev[key];
    }
    globals.IS_REACT_ACT_ENVIRONMENT = false;
  });
});

describe("the low-disk problem", () => {
  it("names_the_measured_volume: the node that measured it says which one, an older one does not (#6561)", () => {
    const node = { id: "primary", name: "Primary", state: "online" } as const;
    const said = (problem: object) => buildProblems(
      [parseSummaryAnswer(node, "primary", { version: "1", disk: { freeGb: 3, totalGb: 100 }, problems: [problem] }).card],
      [], () => [],
    ).find(one => one.kind === "disk-full")?.message;
    expect(said({ kind: "disk-full", freeGb: 3, volume: "/" })).toBe("The disk on Primary (/) is nearly full (3 GB free).");
    expect(said({ kind: "disk-full", freeGb: 3 })).toBe("The disk on Primary is nearly full (3 GB free).");
  });
});
