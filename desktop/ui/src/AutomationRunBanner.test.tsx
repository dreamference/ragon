// @vitest-environment happy-dom
// What a run left and the state badges of Scheduled: where the staged snapshot is, the reader's language,
// the reader's own time (#1264).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AutomationRunBanner } from "./AutomationRunBanner";
import { resolveAutomationPermissions, type AutomationDiscardResult, type AutomationRun, type AutomationView } from "./automations";
import { sampleAutomation, sampleRun } from "./automationsamples";
import { AutomationsPanel } from "./AutomationsPanel";
import * as bridge from "./bridge";
import type { AdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";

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

const click = (text: string) => act(async () => {
  [...box.querySelectorAll("button")].find((entry) => entry.textContent === text)!.click();
});
const states = () => [...box.querySelectorAll(".night-status")].map((entry) => entry.textContent);

const banner = (run: AutomationRun, locale: AdminLocale | null = null) => act(async () => root.render(
  <DesktopLanguage.Provider value={locale}>
    <AutomationRunBanner run={run} automation={sampleAutomation({ id: "daily" })} initialDiff={null} notice={vi.fn()} onRunUpdated={vi.fn()} onOpenScheduled={vi.fn()} onDismiss={vi.fn()} />
  </DesktopLanguage.Provider>,
));

async function panel(runs: AutomationRun[], automations: AutomationView[], locale: AdminLocale | null) {
  vi.spyOn(bridge.automations, "list").mockResolvedValue({ machine: "node-a", automations });
  vi.spyOn(bridge.automations, "runs").mockResolvedValue({ runs, latest: null });
  await act(async () => root.render(
    <DesktopLanguage.Provider value={locale}>
      <AutomationsPanel projects={["/work/app"]} defaultProject={null} permissions={async () => resolveAutomationPermissions({})} onOpenRun={vi.fn()} notice={vi.fn()} />
    </DesktopLanguage.Provider>,
  ));
}

describe("what a run left", () => {
  it("names the snapshot of what was staged after Discard, beside the one of the files", async () => {
    const run = sampleRun({ run_id: "run-1" });
    vi.spyOn(bridge.automations, "discard").mockResolvedValue({
      discarded: true, snapshot: "abc", snapshot_ref: "refs/ragon/snapshots/run-1", staged_snapshot_ref: "refs/ragon/snapshots/run-1-staged", run,
    } as AutomationDiscardResult);
    await banner(run);
    await click("Discard");
    const said = box.querySelector(".night-card-said")!.textContent;
    expect(said).toContain("Snapshot saved at refs/ragon/snapshots/run-1.");
    expect(said).toContain("What was staged is saved at refs/ragon/snapshots/run-1-staged.");
  });

  it("is in the reader's language, with codes, folders and refs as they are", async () => {
    await banner(sampleRun({ run_id: "run-1", state: "needs_approval", pinned: true }), "de");
    expect(states()).toEqual(["braucht Freigabe", "Angeheftet"]);
    expect([...box.querySelectorAll("button")].map((entry) => entry.textContent)).toEqual([
      "", "Letzte Nachricht", "Änderungen", "Lösen", "Archivieren", "„Geplant“ öffnen",
    ]);
    const facts = box.querySelector(".night-card-state")!.textContent;
    expect(facts).toContain("Lauf run-1");
    expect(facts).toContain("Zweig automation/daily/run-1");
    expect(facts).toContain("Arbeitsbaum /work/.worktrees/run-1");
    expect(facts).toContain("Berechtigungen: workspace-write (network off) / never");
  });

  it("offers what to do with a finished run in the reader's language", async () => {
    await banner(sampleRun({ run_id: "run-1", state: "done" }), "de");
    expect(states()).toEqual(["fertig"]);
    expect([...box.querySelectorAll(".buttons button")].map((entry) => entry.textContent)).toEqual([
      "Übernehmen", "Verwerfen", "Anheften", "Archivieren", "„Geplant“ öffnen",
    ]);
  });

  it("says each state in words, and a state it does not know as it came", async () => {
    for (const [state, words] of [["needs_approval", "needs approval"], ["timed_out", "timed out"], ["done", "done"], ["parked", "parked"]]) {
      await banner(sampleRun({ run_id: "run-1", state: state as AutomationRun["state"] }));
      expect(states()).toEqual([words]);
    }
  });
});

describe("the lists of Scheduled", () => {
  const paused = sampleAutomation({ id: "lint" });
  paused.file = { ...paused.file!, status: "PAUSED" };
  const all = [
    sampleAutomation({ id: "daily" }), paused,
    sampleAutomation({ id: "broken", file: null, valid: false, validation_error: "bad" }),
    sampleAutomation({ id: "peer", owner: "node-b", foreign: true }),
  ];

  it("have their state badges in the reader's language", async () => {
    await panel([sampleRun({ run_id: "run-1", state: "skipped", error: "skipped 3 times in a row" })], all, "de");
    expect([...box.querySelectorAll(".automation-badge")].map((entry) => entry.textContent)).toEqual(["aktiv", "pausiert", "ungültig", "von anderem Rechner"]);
    expect([...box.querySelectorAll(".night-run .night-status")].map((entry) => entry.textContent)).toEqual(["3-mal hintereinander übersprungen", "übersprungen"]);
  });

  it("give the next run and the last one in the reader's own time", async () => {
    const run = sampleRun({ run_id: "run-1" });
    await panel([run], [all[0]], "de");
    const own = (ms: number) => new Intl.DateTimeFormat("de", { dateStyle: "medium", timeStyle: "short" }).format(ms);
    expect(box.querySelector(".automation-row")!.textContent).toContain(own(all[0].next_due_ms!));
    expect(box.querySelector(".night-run")!.textContent).toContain(own(run.ended_at_ms!));
    expect(box.textContent).not.toContain("UTC");
  });

  it("say where the files of a deleted automation are, and for how long", async () => {
    await panel([], [all[0]], null);
    vi.spyOn(bridge.automations, "remove").mockResolvedValue({} as never);
    await click("Delete");
    expect(box.textContent).toContain("Task daily is deleted; its files stay in ~/.ragon/automations-trash/ for 30 days.");
  });
});
