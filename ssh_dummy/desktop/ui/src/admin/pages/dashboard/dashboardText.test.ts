import { afterEach, describe, expect, it } from "vitest";
import { formatDateTime, setAdminLocale } from "../../../i18n";
import { dashboardText } from "./dashboardText";

afterEach(() => {
  setAdminLocale("en");
});

describe("dashboardText", () => {
  it("exposes static labels and lookup tables for metrics, periods, fixes, and tiles", () => {
    expect(dashboardText.problemsTitle).toBe("Problems");
    expect(dashboardText.up).toBe("Up");
    expect(dashboardText.down).toBe("Down");
    expect(dashboardText.tileLocalAdmin).toBe("Local admin");
    expect(dashboardText.tileAudit).toBe("Admin action log");
    expect(dashboardText.metrics).toEqual({
      sessions: "Sessions",
      speed: "Tokens/s",
      memory: "Memory",
      temperature: "Temperature",
      disk: "Disk",
      watts: "Watts",
    });
    expect(dashboardText.periods).toEqual({
      "24h": "24 hours",
      "7d": "7 days",
      "30d": "30 days",
    });
    expect(dashboardText.fixLabels).toEqual({
      "disk-full": "Clean caches",
      "memory-pressure": "Stop server",
      "backup-failed": "Back up now",
      "update-failed": "Update node",
      "older-version": "Update node",
    });
    expect(dashboardText.tileNames.nodes).toBe("Nodes");
    expect(dashboardText.tileNames.remote).toBe("Remote access");
    expect(dashboardText.tileNames.host).toBe("Warnings");
  });

  it("formats telemetry, GPU, temperature, and unpaired command strings", () => {
    expect(dashboardText.noProblems(1)).toBe("No active problems across 1 node.");
    expect(dashboardText.noProblems(3)).toBe("No active problems across 3 nodes.");
    expect(dashboardText.unpairedCommand("node-a")).toBe("ragon-admin node add node-a");
    expect(dashboardText.memoryValue(48, 128)).toBe("48 / 128 GB");
    expect(dashboardText.gpuValue(null, false)).toBe("None");
    expect(dashboardText.gpuValue(null, true)).toBe("None");
    expect(dashboardText.gpuValue("GB10", true)).toBe("GB10 · in use");
    expect(dashboardText.gpuValue("GB10", false)).toBe("GB10 · free");
    expect(dashboardText.temperatureValue(null)).toBe("—");
    expect(dashboardText.temperatureValue(0)).toBe("0 °C");
    expect(dashboardText.temperatureValue(62)).toBe("62 °C");
  });

  it("formats backup status across states and locales", () => {
    const iso = "2026-03-10T14:30:00Z";
    expect(dashboardText.backupValue("none", null)).toBe("None");
    expect(dashboardText.backupValue("none", iso)).toBe("None");
    expect(dashboardText.backupValue("ok", null)).toBe("ok");
    expect(dashboardText.backupValue("ok", iso)).toBe(`ok (${iso})`);
    expect(dashboardText.backupValue("failed", null)).toBe("failed");
    expect(dashboardText.backupValue("failed", iso)).toBe(`failed (${iso})`);

    setAdminLocale("fr");
    const expected = formatDateTime(Date.parse(iso));
    expect(dashboardText.backupValue("ok", iso)).toBe(`ok (${expected} UTC)`);
    expect(dashboardText.backupValue("failed", "invalid-date")).toBe("failed (invalid-date)");
  });

  it("formats fleet paging, selection scopes, batch actions, tags, and chart labels", () => {
    expect(dashboardText.removeTag("prod")).toBe("Remove tag prod");
    expect(dashboardText.removeTagOn("prod", "node-a")).toBe("Remove tag prod on node-a");
    expect(dashboardText.newTagFor("node-a")).toBe("New tag for node-a");
    expect(dashboardText.showingNodes(1, 1)).toBe("Showing 1 of 1 node");
    expect(dashboardText.showingNodes(2, 5)).toBe("Showing 2 of 5 nodes");
    expect(dashboardText.showingNodesPaged(0, 0, 0, 8)).toBe("Showing 0 of 8 nodes");
    expect(dashboardText.showingNodesPaged(1, 3, 3, 8)).toBe("Showing 3 of 8 nodes");
    expect(dashboardText.showingNodesPaged(1, 4, 8, 8)).toBe("Showing 1–4 of 8 nodes");
    expect(dashboardText.showingNodesPaged(5, 6, 6, 10)).toBe("Showing 5–6 of 6 matching nodes (10 total)");

    expect(dashboardText.selectNode("node-a")).toBe("Select node-a");
    expect(dashboardText.selectVisibleNodes(1)).toBe("Select 1 visible node");
    expect(dashboardText.selectVisibleNodes(4)).toBe("Select 4 visible nodes");
    expect(dashboardText.selectedScoped(0, 4, false, 0)).toBe("");
    expect(dashboardText.selectedScoped(0, 4, true, 0)).toBe("");
    expect(dashboardText.selectedScoped(1, 1, false, 0)).toBe("1 of 1 fleet node selected");
    expect(dashboardText.selectedScoped(2, 5, false, 0)).toBe("2 of 5 fleet nodes selected");
    expect(dashboardText.selectedScoped(0, 1, true, 2)).toBe("0 of 1 matching node selected (2 outside filter excluded)");
    expect(dashboardText.selectedScoped(2, 4, true, 1)).toBe("2 of 4 matching nodes selected (1 outside filter excluded)");
    expect(dashboardText.selectedScoped(1, 1, true, 0)).toBe("1 of 1 matching node selected");
    expect(dashboardText.selectedScoped(2, 3, true, 0)).toBe("2 of 3 matching nodes selected");

    expect(dashboardText.runOnTag("gpu")).toBe("Run on tag gpu");
    expect(dashboardText.runOnSelected(3)).toBe("Run on 3 selected");
    expect(dashboardText.runOnSelectedScoped(1, false)).toBe("Run on 1 selected node");
    expect(dashboardText.runOnSelectedScoped(3, false)).toBe("Run on 3 selected nodes");
    expect(dashboardText.runOnSelectedScoped(1, true)).toBe("Run on 1 selected matching node");
    expect(dashboardText.runOnSelectedScoped(3, true)).toBe("Run on 3 selected matching nodes");
    expect(dashboardText.fleetChartLabel("Memory", "24 hours")).toBe("Fleet Memory over 24 hours");
    expect(dashboardText.nodeChartLabel("node-a", "Watts")).toBe("node-a Watts chart");
  });

  it("formats summary tiles, navigation labels, and problem descriptions", () => {
    expect(dashboardText.tileOnline(3, 4)).toBe("3 of 4 online");
    expect(dashboardText.tileServing(1, 1)).toBe("1 serving · 1 session");
    expect(dashboardText.tileServing(2, 5)).toBe("2 serving · 5 sessions");
    expect(dashboardText.tileJobs(1)).toBe("1 job");
    expect(dashboardText.tileJobs(0)).toBe("0 jobs");
    expect(dashboardText.tileSignedIn("operator")).toBe("Signed in: operator");
    expect(dashboardText.tileEndpoints(1)).toBe("1 fleet endpoint");
    expect(dashboardText.tileEndpoints(2)).toBe("2 fleet endpoints");
    expect(dashboardText.tileWarnings(1)).toBe("1 active warning");
    expect(dashboardText.tileWarnings(3)).toBe("3 active warnings");
    expect(dashboardText.openArea("Nodes")).toBe("Open Nodes");

    expect(dashboardText.problemText["node-down"]("node-a")).toBe("node-a is down.");
    expect(dashboardText.problemText["disk-full"]("node-a")).toBe("The disk on node-a is nearly full.");
    expect(dashboardText.problemText["disk-full"]("node-a", 0)).toBe("The disk on node-a is nearly full (0 GB free).");
    expect(dashboardText.problemText["memory-pressure"]("node-a")).toBe("node-a is short of memory.");
    expect(dashboardText.problemText["backup-failed"]("node-a")).toBe("The last backup on node-a failed.");
    expect(dashboardText.problemText["update-failed"]("node-a")).toBe("The last update on node-a failed.");
    expect(dashboardText.problemText["older-version"]("node-a", "0.9.9", "0.9.11")).toBe("node-a runs 0.9.9; newest in the fleet is 0.9.11.");
    expect(dashboardText.problemText["cert-expiring"]("node-a", 1)).toBe("The certificate on node-a expires in 1 day.");
    expect(dashboardText.problemText["cert-expiring"]("node-a", 7)).toBe("The certificate on node-a expires in 7 days.");
    expect(dashboardText.problemText["small-memory"]("node-a", 16)).toContain("node-a has 16 GB of memory, below the 36 GB");
    expect(dashboardText.problemText["unpaired"]("node-a")).toBe("Pair node-a from the primary first.");
  });
});
