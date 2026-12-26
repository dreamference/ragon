// @vitest-environment happy-dom
// Automations in Scheduled, and what a run left (`[features] scheduled_view`).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AutomationRunBanner } from "./AutomationRunBanner";
import { resolveAutomationPermissions, type AutomationRun } from "./automations";
import { sampleAutomation, sampleRun } from "./automationsamples";
import { AutomationsPanel, type AutomationsPanelProps } from "./AutomationsPanel";
import * as bridge from "./bridge";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let box: HTMLDivElement;
beforeEach(() => {
  box = document.body.appendChild(document.createElement("div"));
  root = createRoot(box);
});
afterEach(() => {
  act(() => root.unmount());
  box.remove();
  vi.restoreAllMocks();
});

const buttons = (text: string) => [...box.querySelectorAll("button")].filter((entry) => entry.textContent === text);
const click = (text: string, at = 0) => act(async () => { buttons(text)[at].click(); });

const finding = sampleRun({ run_id: "run-1" });
const clean = sampleRun({ run_id: "run-2", findings: false, archived: true, final_message: "NO_FINDINGS" });
const active = sampleAutomation({ id: "daily" });

async function show(over: Partial<AutomationsPanelProps> = {}, runs: AutomationRun[] = [finding, clean], automations = [active]) {
  vi.spyOn(bridge.automations, "list").mockResolvedValue({ machine: "node-a", automations });
  vi.spyOn(bridge.automations, "runs").mockResolvedValue({ runs, latest: null });
  const props: AutomationsPanelProps = {
    projects: ["/work/app"], defaultProject: "/work/other", permissions: async () => resolveAutomationPermissions({}),
    onOpenRun: vi.fn(), onRuns: vi.fn(), notice: vi.fn(), ...over,
  };
  await act(async () => root.render(<AutomationsPanel {...props} />));
  return props;
}

describe("the automations", () => {
  it("lists them by state, and changes one at its owner", async () => {
    const paused = { ...sampleAutomation({ id: "lint" }), file: { ...active.file!, id: "lint", name: "Lint", status: "PAUSED" as const } };
    const broken = sampleAutomation({ id: "broken", file: null, valid: false, validation_error: "invalid weekday `MON` in BYDAY" });
    const other = sampleAutomation({ id: "peer", owner: "node-b", foreign: true });
    await show({}, [], [active, paused, broken, other]);
    expect(box.textContent).toContain("Every day at 09:00");
    expect(box.textContent).toContain("Invalid: invalid weekday `MON` in BYDAY");
    expect(box.textContent).toContain("owned by node-b");
    expect(buttons("Pause")).toHaveLength(2);
    expect(buttons("Edit")).toHaveLength(3);
    const patch = vi.spyOn(bridge.automations, "patch").mockResolvedValue({ automation: active });
    await click("Resume");
    expect(patch).toHaveBeenLastCalledWith("lint", { status: "ACTIVE" }, { machine: "node-a", owner: "node-a" });
    expect(box.textContent).toContain("Lint is active.");
    await click("Pause", 1);
    expect(patch).toHaveBeenLastCalledWith("peer", { status: "PAUSED" }, { machine: "node-a", owner: "node-b" });
  });

  it("says that nothing runs them on this computer, and offers no new one, start or resume (#1296)", async () => {
    const paused = { ...sampleAutomation({ id: "lint" }), file: { ...active.file!, id: "lint", name: "Lint", status: "PAUSED" as const } };
    vi.spyOn(bridge.automations, "list").mockResolvedValue({ machine: "node-a", automations: [active, paused], not_run_here: "Scheduled automations run on Linux only." });
    vi.spyOn(bridge.automations, "runs").mockRejectedValue(new Error("Scheduled automations run on Linux only."));
    await act(async () => root.render(<AutomationsPanel projects={[]} defaultProject={null} openCreate permissions={async () => resolveAutomationPermissions({})} onOpenRun={vi.fn()} notice={vi.fn()} />));
    expect([...box.querySelectorAll('[role="status"]')].map((entry) => entry.textContent)).toEqual(["Scheduled automations run on Linux only."]);
    expect(box.textContent!.match(/does not run here/g)).toHaveLength(2);
    expect(box.querySelector('[aria-label="New automation"]')).toBeNull();
    for (const [text, count] of [["New automation", 0], ["Run now", 0], ["Resume", 0], ["Pause", 1], ["Edit", 2], ["Delete", 2]] as const) expect(buttons(text)).toHaveLength(count);
  });

  // Bug #2655: the permissions are known only once the question for the project that is shown was answered.
  it("shows no permission before the answer for the project it shows", async () => {
    const asked: { cwd: string | null; answer: (value: ReturnType<typeof resolveAutomationPermissions>) => void; refuse: (why: Error) => void }[] = [];
    const permissions = (cwd: string | null) => new Promise<ReturnType<typeof resolveAutomationPermissions>>((answer, refuse) => { asked.push({ cwd, answer, refuse }); });
    const open = resolveAutomationPermissions({ requirements: { requirements: null } });
    const shut = resolveAutomationPermissions({ requirements: { requirements: { featureRequirements: { in_app_local_automation: false } } } });
    const props = await show({ openCreate: true, projects: ["/work/app", "/work/lib"], defaultProject: "/work/app", permissions });
    const note = () => box.querySelector('[aria-label="Unattended permissions"]')!.textContent!;
    const toggle = (folder: string) => act(async () => {
      [...box.querySelectorAll("label")].find((label) => label.textContent === folder || label.textContent!.trim() === folder)!.querySelector("input")!.click();
    });
    expect(asked.map((entry) => entry.cwd)).toEqual(["/work/app"]);
    expect(note()).toContain("not known yet");
    expect(note()).not.toContain("never");
    await act(async () => asked[0].answer(open));
    expect(note()).toContain("never");
    // Another project: the old answer does not stand for it, nor does a late one for the project before.
    await toggle("/work/lib");
    await toggle("/work/app");
    expect(asked.map((entry) => entry.cwd)).toEqual(["/work/app", "/work/lib"]);
    expect(note()).toContain("not known yet");
    await toggle("/work/app");
    await toggle("/work/lib");
    expect(asked.map((entry) => entry.cwd)).toEqual(["/work/app", "/work/lib", "/work/app"]);
    await act(async () => asked[2].answer(shut));
    expect(note()).toContain("scheduled runs will not fire");
    await act(async () => asked[1].answer(open));
    expect(note()).toContain("scheduled runs will not fire");
    // A question that fails leaves them unknown.
    await toggle("/work/lib");
    await toggle("/work/app");
    await act(async () => asked[3].refuse(new Error("the agent's server exited")));
    expect(note()).toContain("not known yet");
    expect(props.notice).toHaveBeenCalledTimes(1);
  });

  it("opens on the form for ragon://automations, and closes it", async () => {
    await show({ openCreate: true });
    expect(box.querySelector('[aria-label="New automation"]')).not.toBeNull();
    await click("Cancel");
    expect(box.querySelector('[aria-label="New automation"]')).toBeNull();
  });

  it("says why there are no runs, and still lists the automations", async () => {
    await show();
    vi.spyOn(bridge.automations, "runs").mockRejectedValue(new Error("Automation runs need ragon web on this machine: start it with `ragon web`."));
    act(() => root.unmount());
    root = createRoot(box);
    await act(async () => root.render(<AutomationsPanel projects={[]} defaultProject={null} permissions={async () => resolveAutomationPermissions({})} onOpenRun={vi.fn()} notice={vi.fn()} />));
    expect(box.textContent).toContain("Automation runs need ragon web");
    expect(box.textContent).toContain("Task daily");
  });
});

describe("the runs", () => {
  it("shows those to look at, then all, and gives the badge its runs", async () => {
    const props = await show();
    expect(box.textContent).toContain("Updated vulnerable crate versions.");
    expect(box.textContent).not.toContain("Completed with no findings");
    await click("All runs (2)");
    expect(box.textContent).toContain("Completed with no findings");
    expect(props.onRuns).toHaveBeenLastCalledWith([finding, clean]);
  });

  it("calls what a run opens a chat, never a thread", async () => {
    await show();
    const open = [...box.querySelectorAll<HTMLButtonElement>("tr.night-run td:first-child button")];
    expect(open.map((entry) => entry.title)).toEqual(["Open the run's chat in Work, with what it left"]);
    expect([box.textContent, ...[...box.querySelectorAll("[title]")].map((entry) => entry.getAttribute("title"))].join(" ")).not.toMatch(/thread/i);
  });

  it("opens a run in Work and marks it read; a refused mark leaves the rest marked", async () => {
    const second = sampleRun({ run_id: "run-3" });
    const props = await show({}, [finding, second]);
    const mark = vi.spyOn(bridge.automations, "mark").mockImplementation(async (id) => {
      if (id === "run-3") throw new Error("owned by node-b");
      return { run: { ...finding, read: true } };
    });
    await click("Mark these as read");
    expect(mark).toHaveBeenCalledTimes(2);
    expect(props.notice).toHaveBeenCalledTimes(1);
    expect(box.querySelectorAll("tr.unseen")).toHaveLength(1);
    mark.mockClear();
    await act(async () => { (box.querySelector("tr:not(.unseen) button[title]") as HTMLButtonElement).click(); });
    expect(props.onOpenRun).toHaveBeenCalledWith({ ...finding, read: true }, active);
    expect(mark).not.toHaveBeenCalled();
  });
});

describe("what a run left", () => {
  const banner = (run: AutomationRun, cwd: string | null, notice = vi.fn(), updated = vi.fn()) =>
    act(async () => root.render(<AutomationRunBanner run={run} automation={active} cwd={cwd} notice={notice} onRunUpdated={updated} />));

  it("names no folder for a run with its worktree, else the one on screen when the automation has it", async () => {
    vi.spyOn(bridge.automations, "diff").mockResolvedValue({ run_id: "run-1", branch: null, diff_stat: null, diff: "@@ -1 +1 @@\n-old\n+new" });
    const apply = vi.spyOn(bridge.automations, "apply").mockResolvedValue({ applied: true, message: "Applied.", run: finding });
    await banner({ ...finding, worktree: "/worktrees/1" }, "/work/app");
    await click("Apply");
    expect(apply).toHaveBeenLastCalledWith("run-1", null);
    const branchOnly = { ...finding, worktree: null, branch: "ragon/automation/daily" };
    await banner(branchOnly, "/work/other");
    await click("Apply");
    expect(apply).toHaveBeenLastCalledWith("run-1", null);
    expect(box.textContent).toContain("Applied.");
    await banner(branchOnly, "/work/app");
    await click("Apply");
    expect(apply).toHaveBeenLastCalledWith("run-1", "/work/app");
    await click("Diff");
    expect(box.querySelector("pre.diff .add")?.textContent).toContain("+new");
  });

  it("names the snapshot after Discard, and offers none for a pinned run", async () => {
    vi.spyOn(bridge.automations, "diff").mockResolvedValue({ run_id: "run-1", branch: null, diff_stat: null, diff: null });
    const gone = { ...finding, worktree: null, branch: null };
    vi.spyOn(bridge.automations, "discard").mockResolvedValue({ discarded: true, snapshot: "abc", snapshot_ref: "refs/ragon/snapshots/run-1", run: gone });
    const updated = vi.fn();
    await banner(finding, null, vi.fn(), updated);
    await click("Discard");
    expect(box.textContent).toContain("Snapshot saved at refs/ragon/snapshots/run-1");
    expect(updated).toHaveBeenCalledWith(gone);
    await banner({ ...finding, pinned: true }, null);
    expect(buttons("Discard")[0].disabled).toBe(true);
    await banner(gone, null);
    expect(buttons("Discard")).toHaveLength(0);
    expect(buttons("Apply")).toHaveLength(0);
  });

  it("says when the changes could not be read, not that there are none", async () => {
    vi.spyOn(bridge.automations, "diff").mockRejectedValue(new Error("timeout"));
    await banner({ ...finding, final_message: null }, null);
    expect(box.textContent).toContain("The changes could not be read: timeout");
    expect(box.textContent).not.toContain("No diff changes");
  });
});
