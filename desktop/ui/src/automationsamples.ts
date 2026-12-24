// An automation and a run as `/api/automations` answers them, for the tests of Scheduled.
import type { AutomationRun, AutomationView } from "./automations";

export function sampleAutomation(overrides: Partial<AutomationView> & { id: string }): AutomationView {
  return {
    file: {
      version: 1,
      id: overrides.id,
      kind: "cron",
      name: `Task ${overrides.id}`,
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
    ...overrides,
  };
}

export function sampleRun(overrides: Partial<AutomationRun> & { run_id: string }): AutomationRun {
  return {
    automation_id: "daily",
    scheduled_at_ms: 1_796_083_200_000,
    started_at_ms: 1_796_083_201_000,
    ended_at_ms: 1_796_083_210_000,
    state: "done",
    machine: "node-a",
    thread_id: "019a-thread-1",
    worktree: "/work/.worktrees/run-1",
    branch: "automation/daily/run-1",
    diff_stat: "1 file changed, 2 insertions(+)",
    final_message: "Updated vulnerable crate versions.",
    sandbox: "workspace-write (network off)",
    approval_policy: "never",
    findings: true,
    read: false,
    archived: false,
    pinned: false,
    ...overrides,
  };
}
