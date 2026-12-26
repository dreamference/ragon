// The automations of Scheduled (`[features] scheduled_view`, specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.5, §4.6, §5).
import { describe, expect, it } from "vitest";

import {
  applyFolder,
  archivableReadRuns,
  automationBadgeState,
  badgeRuns,
  canActOnWorktree,
  filterInboxRuns,
  mutationPathForOwner,
  resolveAutomationPermissions,
  runSummaryLine,
  scheduledViewOn,
  sortAllRuns,
  unreadInboxRuns,
} from "./automations";
import { sampleAutomation, sampleRun } from "./automationsamples";
import switchTable from "../../../ragon-rs/automations-sched/tests/fixtures/automation_switch.json";

describe("the switch", () => {
  it("is on only when config.toml says true, and never in the editor", () => {
    expect(scheduledViewOn({ features: { scheduled_view: true } }, "electron")).toBe(true);
    expect(scheduledViewOn({ features: { scheduled_view: true } }, "web")).toBe(true);
    expect(scheduledViewOn({ features: { scheduled_view: true } }, "ide")).toBe(false);
    for (const config of [null, undefined, {}, { features: {} }, { features: { scheduled_view: false } }, { features: { scheduled_view: "true" } }]) {
      expect(scheduledViewOn(config, "electron")).toBe(false);
    }
  });
});

describe("the inbox and the history", () => {
  const finding = sampleRun({ run_id: "run-finding" });
  const pinned = sampleRun({ run_id: "run-pinned", read: true, pinned: true, ended_at_ms: 1_796_083_100_000 });
  const clean = sampleRun({ run_id: "run-clean", findings: false, archived: true, final_message: "NO_FINDINGS" });
  const skip = sampleRun({ run_id: "run-skip-1", state: "skipped", findings: false, archived: true, skip_reason: "benchmark running" });
  const thirdSkip = sampleRun({ run_id: "run-skip-3", state: "skipped", findings: false, worktree: null, branch: null, error: "skipped 3 times in a row; the last reason: model down" });
  const waiting = sampleRun({ run_id: "run-ask", state: "needs_approval", findings: false, final_message: null });
  const night = sampleRun({ run_id: "night-t1", automation_id: "night-shift", night_task_id: "t1" });
  const running = sampleRun({ run_id: "run-now", state: "running", ended_at_ms: null });
  const runs = [finding, pinned, clean, skip, thirdSkip, waiting, night, running];

  it("keeps findings, approvals and the third skip in the inbox, pinned first, and every run in the history", () => {
    expect(filterInboxRuns(runs).map((run) => run.run_id)).toEqual(["run-pinned", "run-skip-3", "run-finding", "run-ask", "night-t1"]);
    expect(sortAllRuns(runs)).toHaveLength(8);
    expect(archivableReadRuns(runs).map((run) => run.run_id)).toEqual(["run-pinned"]);
  });

  it("leaves Night Shift's tasks to the night's own marks on the badge", () => {
    expect(unreadInboxRuns(runs)).toHaveLength(4);
    expect(badgeRuns(runs).map((run) => run.run_id)).toEqual(["run-finding", "run-skip-3", "run-ask"]);
  });

  it("sums a run up in one line", () => {
    expect(runSummaryLine(finding)).toBe("Updated vulnerable crate versions.");
    expect(runSummaryLine(clean)).toBe("Completed with no findings");
    expect(runSummaryLine(skip)).toBe("Skipped: benchmark running");
    expect(runSummaryLine(waiting)).toBe("Waiting for your approval in Work");
  });

  it("offers Apply and Discard only for an ended run that left a worktree or a branch", () => {
    expect(canActOnWorktree(finding)).toBe(true);
    for (const run of [running, waiting, thirdSkip]) expect(canActOnWorktree(run)).toBe(false);
  });
});

describe("an automation's state", () => {
  it("says active, paused, invalid or another machine's", () => {
    const active = sampleAutomation({ id: "daily" });
    expect(automationBadgeState(active)).toBe("active");
    expect(automationBadgeState({ ...active, file: { ...active.file!, status: "PAUSED" } })).toBe("paused");
    expect(automationBadgeState({ ...active, foreign: true, owner: "node-b" })).toBe("foreign");
    expect(automationBadgeState({ ...active, file: null, valid: false, foreign: true })).toBe("invalid");
  });
});

describe("where a change goes", () => {
  it("names the owner's route only for another machine's automation", () => {
    expect(mutationPathForOwner("node-a", "node-a", "/daily")).toBe("/api/automations/daily");
    expect(mutationPathForOwner("node-a", null, "/daily")).toBe("/api/automations/daily");
    expect(mutationPathForOwner("node-a", "node-b", "/daily/run")).toBe("/api/automations/owners/node-b/entries/daily/run");
    expect(mutationPathForOwner("node-a", "node b")).toBe("/api/automations/owners/node%20b/entries");
    for (const owner of ["..", ".", "a/b", "a%2Fb"]) expect(() => mutationPathForOwner("node-a", owner)).toThrow("invalid automation owner");
  });

  it("names no folder for Apply when the run has its worktree, else the one on screen when it is a project", () => {
    const automation = sampleAutomation({ id: "daily" });
    const branchOnly = sampleRun({ run_id: "run-1", worktree: null, branch: "ragon/automation/daily" });
    expect(applyFolder(automation, sampleRun({ run_id: "run-1", worktree: "/worktrees/1" }), "/work/app")).toBeNull();
    expect(applyFolder(automation, branchOnly, "/work/app")).toBe("/work/app");
    expect(applyFolder(automation, branchOnly, "/work/app/")).toBe("/work/app/");
    expect(applyFolder(automation, branchOnly, "/work/other")).toBeNull();
    expect(applyFolder(automation, branchOnly, null)).toBeNull();
    expect(applyFolder(null, branchOnly, "/work/app")).toBeNull();
  });
});

describe("the permissions of an unattended run", () => {
  it("warns at full access, and says when airgapped refuses it", () => {
    const full = resolveAutomationPermissions({
      config: { config: { sandbox_mode: "danger-full-access", approval_policy: "on-request" } },
      requirements: { requirements: { allowedApprovalPolicies: ["on-request"] } },
      airgappedOn: true,
    });
    expect(full).toMatchObject({ sandbox: "danger-full-access", elevatedRisk: true, airgappedBlocked: true, neverForbiddenByRequirements: true });
    expect(full.approvalPolicy).toContain("on-request");
  });

  it("is workspace-write without network by default, and network off at airgapped on", () => {
    expect(resolveAutomationPermissions({ requirements: { requirements: null } })).toMatchObject({ sandbox: "workspace-write (network off)", approvalPolicy: "never", elevatedRisk: false });
    const net = { config: { sandbox_mode: "workspace-write", sandbox_workspace_write: { network_access: true } } };
    expect(resolveAutomationPermissions({ config: net }).sandbox).toBe("workspace-write (network on)");
    expect(resolveAutomationPermissions({ config: net, airgappedOn: true }).sandbox).toBe("workspace-write (network off)");
    expect(resolveAutomationPermissions({ requirements: { requirements: { featureRequirements: { in_app_local_automation: false } } } }).automationsDisabledByRequirements).toBe(true);
  });
});

describe("the administrator's automation switch (#2655)", () => {
  it("allows nothing while nobody has answered", () => {
    for (const options of [{}, { requirements: undefined }, { requirements: null }]) {
      expect(resolveAutomationPermissions(options)).toMatchObject({ automationsDisabledByRequirements: true, neverForbiddenByRequirements: true });
    }
  });

  it("reads every case of the table the runner is held to", () => {
    for (const [requirements, off] of switchTable.responses) {
      expect(resolveAutomationPermissions({ requirements: { requirements } }).automationsDisabledByRequirements, JSON.stringify(requirements)).toBe(off);
    }
    // The whole answer: one that is not understood allows nothing.
    for (const [answer, off] of switchTable.answers) {
      expect(resolveAutomationPermissions({ requirements: answer }), JSON.stringify(answer)).toMatchObject({ automationsDisabledByRequirements: off, neverForbiddenByRequirements: off });
    }
    for (const [allowedApprovalPolicies, never] of switchTable.approvals) {
      const answer = { requirements: { allowedApprovalPolicies } };
      expect(resolveAutomationPermissions({ requirements: answer }).neverForbiddenByRequirements, JSON.stringify(answer)).toBe(!never);
    }
  });
});

