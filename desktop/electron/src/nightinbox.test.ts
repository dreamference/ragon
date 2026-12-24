// Night Shift's results in the inbox and its archive (DESKTOP §16 B41).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { isUnread, nightUnread, searchArchive, unreadAsRuns, unreadRuns } from "./nightinbox";

const task = (night: string, id: string, fields: Record<string, unknown>) => {
  fs.mkdirSync(path.join(night, "tasks"), { recursive: true });
  fs.writeFileSync(path.join(night, "tasks", `${id}.json`), JSON.stringify({ id, repo: "/w/app", task: `Task ${id}`, status: "done", branch: `night/${id}`, history: [], ...fields }));
};

describe("Night Shift's unread results as runs (night_in_scheduled)", () => {
  const at = "2015-10-20T03:00:00+01:00";
  const tasks = [{ id: "a", status: "done", at }, { id: "b", status: "done", at }];
  const run = (id: string, over: Record<string, unknown> = {}) => ({ automation_id: "night-shift", night_task_id: id, ended_at_ms: Date.parse(at), read: false, archived: false, findings: true, state: "done", ...over });

  it("counts by the run's own mark, whatever the window's older marks say", () => {
    const marks = { nightSeen: "2015-10-21T08:00:00Z", nightRead: ["a"] };
    expect(unreadAsRuns(tasks, marks, { runs: [run("a"), run("b", { read: true })] })).toBe(1);
    expect(unreadAsRuns(tasks, {}, { runs: [run("a", { archived: true }), run("b", { findings: false })] })).toBe(0);
    expect(unreadAsRuns(tasks, {}, { runs: [run("a", { state: "running" }), run("b", { findings: false, state: "needs_approval" })] })).toBe(1);
  });

  it("counts a finished task without a run by the window's marks, and no other automation's run", () => {
    expect(unreadAsRuns(tasks, {}, { runs: [run("a", { read: true }), { read: false, findings: true, state: "done" }] })).toBe(1);
    expect(unreadAsRuns(tasks, { nightRead: ["b"] }, { runs: [run("a", { read: true })] })).toBe(0);
  });

  it("counts a task by the window's marks when its run only queued it, or ended before it did", () => {
    expect(unreadAsRuns(tasks, {}, { runs: [run("a", { automation_id: "weekly-check", findings: false, archived: true }), run("b", { read: true })] })).toBe(1);
    expect(unreadAsRuns(tasks, {}, { runs: [run("a", { read: true, ended_at_ms: Date.parse(at) - 1 }), run("b", { read: true })] })).toBe(1);
  });

  it("does not take an answer without runs for none", () => {
    for (const answer of [null, {}, { runs: null }]) expect(() => unreadAsRuns(tasks, {}, answer)).toThrow(/could not be read/);
  });
});

describe("Night Shift's unread results", () => {
  it("counts a finished run unread until it is opened or everything is marked read", () => {
    const done = { id: "a", status: "done", at: "2015-10-20T03:00:00+01:00" };
    expect(isUnread(done, null, [])).toBe(true);
    expect(isUnread(done, null, ["a"])).toBe(false);
    expect(isUnread(done, "2015-10-21T08:00:00Z", [])).toBe(false);
    expect(isUnread(done, "2015-10-19T08:00:00Z", [])).toBe(true);
    expect(isUnread({ ...done, status: "queued" }, null, [])).toBe(false);
    expect(isUnread({ ...done, status: "no-change" }, null, [])).toBe(true);
    expect(unreadRuns([done, { ...done, id: "b" }, { ...done, id: "c", status: "running" }], null, ["b"])).toBe(1);
    // Night Shift writes local time with its offset, Mark all as read UTC: compared as times.
    expect(isUnread({ ...done, at: "2015-10-20T10:50:00-05:00" }, "2015-10-20T15:45:00.000Z", [])).toBe(true);
    expect(isUnread({ ...done, at: "2015-10-20T16:40:00+01:00" }, "2015-10-20T15:45:00.000Z", [])).toBe(false);
    // Preferences of the wrong shape count as no marks.
    expect(unreadRuns([done], 5, "a")).toBe(1);
  });

  it("counts from the files and the window's preferences, for the tray", () => {
    const night = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-inbox-"));
    task(night, "20151020-0100-aaa", { history: [{ at: "2015-10-20T03:00:00+01:00", status: "done" }] });
    task(night, "20151020-0200-bbb", { status: "failed", history: [{ at: "2015-10-20T04:00:00+01:00", status: "failed" }] });
    task(night, "20151021-2200-ccc", { status: "queued" });
    expect(nightUnread(night, { nightSeen: null, nightRead: [] })).toBe(2);
    expect(nightUnread(night, { nightSeen: null, nightRead: ["20151020-0100-aaa"] })).toBe(1);
    expect(nightUnread(path.join(night, "missing"), {})).toBe(0);
  });
});

describe("Night Shift's archive", () => {
  it("finds archived runs and reports by every word, newest first, and lists the newest with no words", () => {
    const night = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-archive-"));
    const archive = path.join(night, "archive");
    task(archive, "20150901-0100-aaa", { task: "Make the retry test table-driven", history: [{ at: "2015-09-01T03:00:00+01:00", status: "done" }] });
    task(archive, "20150902-0100-bbb", { task: "Add type hints", status: "stalled", history: [{ at: "2015-09-02T03:00:00+01:00", status: "stalled" }] });
    task(night, "20151020-0100-ccc", { task: "Retry the fetch" });
    fs.mkdirSync(path.join(archive, "reports"));
    fs.writeFileSync(path.join(archive, "reports", "2015-09-01.md"), "# Night Shift\n\n### 20150901-0100-aaa — done\n\n- Task: Make the retry test table-driven\n- Tests: passed\n");
    fs.writeFileSync(path.join(archive, "reports", "2015-09-02.md"), "# Night Shift\n\n- Type hints stalled\n");

    const found = searchArchive(night, "RETRY table");
    expect(found.tasks.map((entry) => entry.id)).toEqual(["20150901-0100-aaa"]);
    expect(found.reports).toEqual([{ name: "2015-09-01.md", lines: ["- Task: Make the retry test table-driven"] }]);
    expect(searchArchive(night, "stalled").tasks.map((entry) => entry.id)).toEqual(["20150902-0100-bbb"]);
    const all = searchArchive(night, "");
    expect(all.tasks.map((entry) => entry.id)).toEqual(["20150902-0100-bbb", "20150901-0100-aaa"]);
    expect(all.reports.map((entry) => entry.name).sort()).toEqual(["2015-09-01.md", "2015-09-02.md"]);
    expect(searchArchive(path.join(night, "none"), "x")).toEqual({ tasks: [], reports: [] });
    expect(() => searchArchive(night, 5)).toThrow("search the archive");
    expect(() => searchArchive(night, "x".repeat(201))).toThrow("search the archive");
  });
});
