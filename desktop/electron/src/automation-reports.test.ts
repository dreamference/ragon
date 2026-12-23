// Notifications of automation runs while the app is open (automation-reports.ts).
import { describe, expect, it, vi } from "vitest";

import { AutomationReports, type AutomationReport } from "./automation-reports";

function reports(answers: Array<unknown>) {
  let at = 1_000;
  let on = true;
  const shown: AutomationReport[] = [];
  const read = vi.fn(async (_path: string) => {
    const next = answers.shift();
    if (next instanceof Error) throw next;
    return next;
  });
  const poll = new AutomationReports({ enabled: () => on, read, show: (report) => shown.push(report), now: () => at });
  return { poll, read, shown, paths: () => read.mock.calls.map(([path]) => path), at: (ms: number) => { at = ms; }, turn: (value: boolean) => { on = value; } };
}
const one = (run: string, extra = {}) => ({ run_id: run, automation_id: "daily", name: "Deps", project: "app", summary: "Two old crates.", ...extra });

describe("notifications of automation runs", () => {
  it("asks for what ended since the app opened, and each run once", async () => {
    const t = reports([{ reports: [one("run-1")], latest: 1_500 }, { reports: [], latest: 1_500 }]);
    await t.poll.look();
    await t.poll.look();
    expect(t.paths()).toEqual(["/api/automations/reports?after=1000&desktop=1", "/api/automations/reports?after=1500&desktop=1"]);
    expect(t.shown).toEqual([{ run_id: "run-1", title: "Deps (app)", body: "Two old crates." }]);
  });

  it("asks nothing while the switch is off, and does not tell later what ended then", async () => {
    const t = reports([{ reports: [], latest: 0 }]);
    t.turn(false);
    t.at(2_000);
    await t.poll.look();
    expect(t.read).not.toHaveBeenCalled();
    t.turn(true);
    t.at(3_000);
    await t.poll.look();
    expect(t.paths()).toEqual(["/api/automations/reports?after=2000&desktop=1"]);
  });

  it("does not tell later what ended while airgapped was on", async () => {
    const t = reports([{ reports: [], latest: 1_000, airgapped: true }, { reports: [], latest: 0 }]);
    t.at(4_000);
    await t.poll.look();
    await t.poll.look();
    expect(t.paths()[1]).toBe("/api/automations/reports?after=4000&desktop=1");
    expect(t.shown).toEqual([]);
  });

  it("asks again for the same time after ragon web did not answer, and shows at most five", async () => {
    const many = Array.from({ length: 8 }, (_, index) => one(`run-${index}`, { name: null, project: "", summary: "" }));
    const t = reports([new Error("ragon web is not running"), { reports: [...many, { run_id: "../x" }], latest: 9_000 }]);
    t.at(5_000);
    await t.poll.look();
    await t.poll.look();
    expect(t.paths()).toEqual(["/api/automations/reports?after=1000&desktop=1", "/api/automations/reports?after=1000&desktop=1"]);
    expect(t.shown.map((entry) => entry.run_id)).toEqual(["run-4", "run-5", "run-6", "run-7"]);
    expect(t.shown[0]).toMatchObject({ title: "daily", body: "A run ended with something to look at." });
  });
});
