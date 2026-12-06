// Scheduled view, automations form, inbox filtering/unread dot, Work run banner and actions
// (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§4.5, 4.6, 5, 8, 9; DESKTOP §16 B5).

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AutomationRunBanner } from "./AutomationRunBanner";
import {
  archivableReadRuns,
  automationBadgeState,
  filterInboxRuns,
  mutationPathForOwner,
  resolveAutomationPermissions,
  sortAllRuns,
  unreadInboxCount,
  type AutomationRun,
  type AutomationView,
} from "./automations";
import {
  AutomationForm,
  AutomationRunsSection,
  AutomationsListSection,
  ScheduledView,
  timerWords,
} from "./ScheduledView";
import { SpaceRail } from "./SidebarParts";

const noop = () => {};

function sampleAutomation(overrides: Partial<AutomationView> & { id: string }): AutomationView {
  const { id, ...rest } = overrides;
  return {
    id,
    file: {
      version: 1,
      id,
      kind: "cron",
      name: `Task ${id}`,
      prompt: "Audit dependencies.",
      status: "ACTIVE",
      rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
      cwds: ["/work/app"],
      created_at: 1_796_083_200_000,
      updated_at: 1_796_083_200_000,
    },
    sidecar: { node: "node-a", run_in: "worktree", notify: "findings" },
    owner: "node-a",
    foreign: false,
    valid: true,
    validation_error: null,
    next_due_ms: 1_796_115_600_000,
    ...rest,
  };
}

function sampleRun(overrides: Partial<AutomationRun> & { run_id: string }): AutomationRun {
  const { run_id, ...rest } = overrides;
  return {
    run_id,
    automation_id: "daily-audit",
    scheduled_at_ms: 1_796_083_200_000,
    started_at_ms: 1_796_083_201_000,
    ended_at_ms: 1_796_083_210_000,
    state: "done",
    machine: "node-a",
    thread_id: "019a-thread-1",
    worktree: "/home/u/.ragon/session-worktrees/run-1",
    branch: "automation/daily-audit/run-1",
    diff_stat: "1 file changed, 2 insertions(+)",
    final_message: "Updated vulnerable crate versions.",
    sandbox: "workspace-write (network off)",
    approval_policy: "never",
    findings: true,
    read: false,
    archived: false,
    pinned: false,
    ...rest,
  };
}

describe("the Night Shift timer in words", () => {
  it("says on with its window, off with what to do, or that there is no timer", () => {
    expect(timerWords({ timer: "on", window: "01:00-07:00" })).toBe("Night Shift is on: it works through the queue every night, 01:00-07:00.");
    expect(timerWords({ timer: "on", window: null })).toBe("Night Shift is on: it works through the queue every night.");
    expect(timerWords({ timer: "off", window: null })).toContain("ragon-admin night enable");
    expect(timerWords({ timer: "unsupported", window: null })).toContain("no timer");
  });
});

describe("Scheduled automations list & owner routing (§4.3, §4.6)", () => {
  it("renders active, paused, invalid, foreign and Night Shift automations distinctly", () => {
    const active = sampleAutomation({ id: "daily-audit" });
    const paused = sampleAutomation({
      id: "weekly-lint",
      file: { ...active.file!, id: "weekly-lint", name: "Weekly lint", status: "PAUSED" },
    });
    const invalid = sampleAutomation({
      id: "broken-rule",
      file: null,
      valid: false,
      validation_error: "invalid weekday `MON` in BYDAY",
    });
    const foreign = sampleAutomation({
      id: "peer-check",
      file: { ...active.file!, id: "peer-check", name: "Peer check" },
      owner: "node-b",
      foreign: true,
      sidecar: { node: "node-b" },
    });
    const night = sampleAutomation({
      id: "night-shift",
      file: { ...active.file!, id: "night-shift", name: "Night Shift" },
      sidecar: { node: "node-a", kind: "night", role: "window", window_end: "07:00" },
    });

    expect(automationBadgeState(active)).toBe("active");
    expect(automationBadgeState(paused)).toBe("paused");
    expect(automationBadgeState(invalid)).toBe("invalid");
    expect(automationBadgeState(foreign)).toBe("foreign");

    const html = renderToStaticMarkup(
      createElement(AutomationsListSection, {
        automations: [active, paused, invalid, foreign, night],
        machine: "node-a",
        onEdit: noop,
        onRunNow: noop,
        onToggleStatus: noop,
        onDelete: noop,
      }),
    );

    expect(html).toContain("Task daily-audit");
    expect(html).toContain("Weekly lint");
    expect(html).toContain("Invalid: invalid weekday `MON` in BYDAY");
    expect(html).toContain("owned by <code>node-b</code>");
    expect(html).toContain("Night Shift");
    expect(html).toContain(">Pause<");
    expect(html).toContain(">Resume<");
  });

  it("uses owner-scoped primary routes only when targeting a foreign machine", () => {
    expect(mutationPathForOwner("node-a", "node-a", "/daily-audit")).toBe("/api/automations/daily-audit");
    expect(mutationPathForOwner("node-a", "node-b", "/peer-check/run")).toBe(
      "/api/automations/owners/node-b/entries/peer-check/run",
    );
    expect(mutationPathForOwner("node-a", "node b", "")).toBe("/api/automations/owners/node%20b/entries");
  });
});

describe("Scheduled create/edit form & resolved permissions (§3.3, §5, §9)", () => {
  it("displays resolved permissions, elevated-risk full-access advice, airgapped refusal and next-5 RRULE times", () => {
    const elevated = resolveAutomationPermissions({
      config: { config: { sandbox_mode: "danger-full-access", approval_policy: "on-request" } },
      requirements: { requirements: { allowedApprovalPolicies: ["on-request"] } },
      airgappedOn: true,
    });
    expect(elevated.sandbox).toBe("danger-full-access");
    expect(elevated.approvalPolicy).toContain("on-request");
    expect(elevated.elevatedRisk).toBe(true);
    expect(elevated.airgappedBlocked).toBe(true);

    const formHtml = renderToStaticMarkup(
      createElement(AutomationForm, {
        editing: null,
        machine: "node-a",
        projects: ["/work/app"],
        defaultProject: "/work/app",
        permissions: elevated,
        timezone: "UTC",
        nowMs: Date.parse("2026-06-01T08:00:00Z"),
        onCancel: noop,
        onSaved: noop,
        notice: noop,
      }),
    );

    expect(formHtml).toContain("danger-full-access");
    expect(formHtml).toContain("Elevated risk");
    expect(formHtml).toContain("Lower-risk local automation preset");
    expect(formHtml).toContain("full access is refused");
    expect(formHtml).toContain("Next 5 runs (UTC):");
    expect(formHtml).toContain("2026-06-01T09:00:00Z");
  });

  it("opens the create form automatically when openCreate is true (ragon://automations)", () => {
    const html = renderToStaticMarkup(
      createElement(ScheduledView, {
        projects: ["/work/app"],
        defaultProject: "/work/app",
        seen: null,
        onSeen: noop,
        onClose: noop,
        notice: noop,
        openCreate: true,
      }),
    );
    expect(html).toContain('aria-label="New automation"');
    expect(html).toContain("Create automation");
  });
});

describe("Inbox filtering, unread sidebar dot, 3-skips notice and run actions (§4.5, §4.6)", () => {
  const auto = sampleAutomation({ id: "daily-audit" });
  const findingUnread = sampleRun({ run_id: "run-finding", findings: true, archived: false, read: false });
  const findingReadPinned = sampleRun({
    run_id: "run-pinned",
    findings: true,
    archived: false,
    read: true,
    pinned: true,
    ended_at_ms: 1_796_083_100_000,
  });
  const noFindingArchived = sampleRun({
    run_id: "run-clean",
    findings: false,
    archived: true,
    read: false,
    final_message: "NO_FINDINGS",
  });
  const ordinarySkip = sampleRun({
    run_id: "run-skip-1",
    state: "skipped",
    findings: false,
    archived: true,
    skip_reason: "benchmark running",
  });
  const threeSkipsAlert = sampleRun({
    run_id: "run-skip-3",
    state: "skipped",
    findings: false,
    archived: false,
    read: false,
    worktree: null,
    branch: null,
    error: "skipped 3 times in a row; the last reason: model down",
  });
  const nightRun = sampleRun({
    run_id: "night-t1",
    automation_id: "night-shift",
    night_task_id: "t1",
    read: false,
  });

  const allSampleRuns = [findingUnread, findingReadPinned, noFindingArchived, ordinarySkip, threeSkipsAlert, nightRun];

  it("includes only unarchived findings, needs_approval and 3-skip alerts in Inbox; shows all in All runs", () => {
    const inbox = filterInboxRuns(allSampleRuns);
    expect(inbox.map((r) => r.run_id)).toEqual(["run-pinned", "run-skip-3", "run-finding", "night-t1"]);

    const all = sortAllRuns(allSampleRuns);
    expect(all).toHaveLength(6);

    // Unread count deduplicates Night Shift task IDs already counted by nightUnseen.
    expect(unreadInboxCount(allSampleRuns)).toBe(3);
    expect(unreadInboxCount(allSampleRuns, new Set(["t1"]))).toBe(2);

    // Archive all read selects read Inbox runs.
    expect(archivableReadRuns(allSampleRuns).map((r) => r.run_id)).toEqual(["run-pinned"]);
  });

  it("renders the unread dot on the Scheduled sidebar button and Inbox/All runs actions", () => {
    const railHtml = renderToStaticMarkup(
      createElement(SpaceRail, {
        spaces: [],
        pinned: [],
        onPin: noop,
        onHome: noop,
        onScheduled: noop,
        onCustomize: noop,
        scheduledBadge: 2,
        avatar: null,
        homeActive: true,
      }),
    );
    expect(railHtml).toContain('class="rail-badge unread-dot"');
    expect(railHtml).toContain('aria-label="2 new"');

    const inboxHtml = renderToStaticMarkup(
      createElement(AutomationRunsSection, {
        runs: allSampleRuns,
        automations: [auto],
        tab: "inbox",
        onTabChange: noop,
        expandedRunId: null,
        onToggleExpand: noop,
        defaultCwd: "/work/app",
        onOpenInWork: noop,
        onMarkRead: noop,
        onMarkAllRead: noop,
        onArchiveAllRead: noop,
        onToggleArchive: noop,
        onTogglePin: noop,
        onApply: noop,
        onDiscard: noop,
        onRunUpdated: noop,
        notice: noop,
      }),
    );

    expect(inboxHtml).toContain("Mark inbox read");
    expect(inboxHtml).toContain("Archive all read");
    expect(inboxHtml).toContain("Skipped 3× in a row");
    expect(inboxHtml).toContain("skipped 3 times in a row; the last reason: model down");
    expect(inboxHtml).toContain("Night Shift");
    expect(inboxHtml).toContain(">Apply<");
    expect(inboxHtml).toContain(">Discard<");
    expect(inboxHtml).toContain(">Unpin<");
    expect(inboxHtml).toContain(">Archive<");
    expect(inboxHtml).toContain(">Mark read<");
    expect(inboxHtml).not.toContain("run-clean");

    const allHtml = renderToStaticMarkup(
      createElement(AutomationRunsSection, {
        runs: allSampleRuns,
        automations: [auto],
        tab: "all",
        onTabChange: noop,
        expandedRunId: null,
        onToggleExpand: noop,
        defaultCwd: "/work/app",
        onOpenInWork: noop,
        onMarkRead: noop,
        onMarkAllRead: noop,
        onArchiveAllRead: noop,
        onToggleArchive: noop,
        onTogglePin: noop,
        onApply: noop,
        onDiscard: noop,
        onRunUpdated: noop,
        notice: noop,
      }),
    );
    expect(allHtml).toContain("All runs (6)");
    expect(allHtml).toContain("Completed with no findings");
  });
});

describe("Work thread AutomationRunBanner (§4.6)", () => {
  it("shows final message, diff, branch, permissions and Apply/Discard/Pin/Archive actions", () => {
    const run = sampleRun({ run_id: "run-work-1", pinned: true });
    const auto = sampleAutomation({ id: "daily-audit" });

    const msgHtml = renderToStaticMarkup(
      createElement(AutomationRunBanner, {
        run,
        automation: auto,
        initialDiff: {
          run_id: "run-work-1",
          branch: "automation/daily-audit/run-work-1",
          diff_stat: "1 file changed",
          diff: "@@ -1 +1 @@\n-old\n+new",
        },
        cwd: "/work/app",
        notice: noop,
        onRunUpdated: noop,
        onOpenScheduled: noop,
      }),
    );

    expect(msgHtml).toContain("Task daily-audit");
    expect(msgHtml).toContain("automation/daily-audit/run-1");
    expect(msgHtml).toContain("Updated vulnerable crate versions.");
    expect(msgHtml).toContain("workspace-write (network off)");
    expect(msgHtml).toContain(">Apply<");
    // Pinned run disables Discard.
    expect(msgHtml).toMatch(/<button[^>]*disabled=""[^>]*>Discard<\/button>/);
    expect(msgHtml).toContain(">Unpin<");
    expect(msgHtml).toContain(">Archive<");
  });
});
