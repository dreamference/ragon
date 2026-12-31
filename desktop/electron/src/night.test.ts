// The Scheduled view's reading of Night Shift's files (DESKTOP_PARITY §2.12), in a scratch folder,
// and its queueing through a stand-in `ragon night`.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import { nodeScript } from "./test-ragon";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { nightTimerChip } from "../../ui/src/nighttimer";
import { addRepeating, addTask, dropRepeating, dropTask, listRepeating, nightStatus, nodeName, readReport, readReports, readTasks, runNow } from "./night";
import { taskDetails, transcriptOf } from "./night";
import { applyTask, reportBlock, taskNote } from "./night";

const REPO = path.resolve(__dirname, "..", "..", "..");
const PYTHON = process.env.RAGON_REAL_PYTHON?.trim() || "python3";

it.runIf(process.platform === "linux")("Run now reports the runner lock refusal (bug #5634)", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-startup-"));
  const night = path.join(home, ".ragon", "night");
  const runner = [
    "import contextlib, pathlib, sys",
    "sys.path.insert(0, sys.argv[1])",
    "from dreamference.night_shift import NightShiftQueue, NightShiftRunner, NightShiftSettings",
    "night = pathlib.Path(sys.argv[2])",
    "lock = NightShiftQueue.runner_lock(night) if sys.argv[3] == 'locked' else contextlib.nullcontext(True)",
    "with lock as held:",
    "    assert held",
    "    sys.exit(NightShiftRunner.run(night_dir=night, ragon_bin=sys.executable, vllm_host='unused', settings=NightShiftSettings({})))",
  ].join("\n");
  const admin = (mode: string) => nodeScript(home, mode, `
    const { spawnSync } = require("node:child_process");
    const run = spawnSync(${JSON.stringify(PYTHON)}, ["-I", "-c", ${JSON.stringify(runner)}, ${JSON.stringify(REPO)}, ${JSON.stringify(night)}, ${JSON.stringify(mode)}], {
      cwd: ${JSON.stringify(home)}, stdio: "inherit",
      env: { ...process.env, HOME: ${JSON.stringify(home)}, CODEX_HOME: ${JSON.stringify(path.dirname(night))},
        XDG_CONFIG_HOME: ${JSON.stringify(path.join(home, ".config"))}, DREAMFERENCE_CONFIG_PATH: "", RAGON_AUTOMATION_RUN_ID: "" },
    });
    if (run.error) throw run.error;
    process.exit(run.status ?? 1);
  `);
  try {
    await expect(runNow(admin("locked"))).rejects.toThrow("Another night run holds the runner lock.");
    await expect(runNow(admin("admitted"))).resolves.toBeUndefined();
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});


function writeRealAdmin(dir: string): string {
  const admin = path.join(dir, "ragon-admin");
  fs.writeFileSync(
    admin,
    `#!/usr/bin/env bash\nset -euo pipefail\nexec ${JSON.stringify(PYTHON)} -I -c 'import sys; sys.path.insert(0, sys.argv[1]); sys.argv = ["ragon-admin", *sys.argv[2:]]; from dreamference.cli import main; main()' ${JSON.stringify(REPO)} "$@"\n`,
    { mode: 0o755 },
  );
  return admin;
}

function setRealNightTimer(home: string, codexHome: string, window: string | null): void {
  fs.mkdirSync(codexHome, { recursive: true });
  execFileSync(
    PYTHON,
    [
      "-I",
      "-c",
      [
        "import subprocess, sys",
        "sys.path.insert(0, sys.argv[1])",
        "from dreamference.night_shift import NightShiftScheduler",
        'NightShiftScheduler.systemctl = staticmethod(lambda args: subprocess.CompletedProcess(args, 0, "", ""))',
        "NightShiftScheduler.lingering = classmethod(lambda cls: True)",
        "ok = NightShiftScheduler.enable(sys.argv[2]) if sys.argv[2] else NightShiftScheduler.disable()",
        "assert ok, 'NightShiftScheduler toggle failed'",
      ].join("\n"),
      REPO,
      window ?? "",
    ],
    {
      cwd: home,
      env: { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: codexHome },
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 30_000,
    },
  );
}

describe("Night Shift for the Scheduled view", () => {
  it("reads the tasks newest first and the reports, and refuses a report name that leaves the folder", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-"));
    fs.mkdirSync(path.join(dir, "tasks"));
    fs.mkdirSync(path.join(dir, "reports"));
    const task = (id: string, status: string, at: string) => ({ id, repo: "/w/app", task: `task ${id}`, status, branch: `night/${id}`, test: null, on: null, history: [{ at: "2015-10-16T10:00:00+01:00", status: "queued" }, { at, status }], result: null });
    fs.writeFileSync(path.join(dir, "tasks", "a.json"), JSON.stringify(task("a", "done", "2015-10-17T03:00:00+01:00")));
    fs.writeFileSync(path.join(dir, "tasks", "b.json"), JSON.stringify(task("b", "queued", "2015-10-16T21:00:00+01:00")));
    fs.writeFileSync(path.join(dir, "tasks", "c.json"), "{ half written");
    fs.writeFileSync(path.join(dir, "reports", "2015-10-17.md"), "# Night Shift\n\n## /w/app\n- a: done\n");
    expect(readTasks(dir).map((entry) => [entry.id, entry.status])).toEqual([["a", "done"], ["b", "queued"]]);
    expect(readReports(dir).map((entry) => entry.name)).toEqual(["2015-10-17.md"]);
    expect(readReport(dir, "2015-10-17.md")).toContain("a: done");
    expect(() => readReport(dir, "../tasks/a.json")).toThrow("not a report");
    expect(readTasks(path.join(dir, "none"))).toEqual([]);
  });

  it("bug #5769: keeps the newest tasks regardless of directory order", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-history-"));
    try {
      const tasks = path.join(dir, "tasks");
      fs.mkdirSync(tasks);
      for (let i = 0; i <= 1000; i++) {
        fs.writeFileSync(path.join(tasks, `${i}.json`), JSON.stringify({
          id: String(i), history: [{ at: "2020-01-01T00:00:00Z" }],
        }));
      }
      const [first] = fs.readdirSync(tasks);
      const newest = first.slice(0, -5);
      fs.writeFileSync(path.join(tasks, first), JSON.stringify({
        id: newest, history: [{ at: "2021-01-01T00:00:00Z" }],
      }));

      const history = readTasks(dir);
      expect(history).toHaveLength(1000);
      expect(history[0]?.id).toBe(newest);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // Two runs of the stand-in `ragon` can outlast the suite's 5 s on Linux when the machine is loaded.
  it("queues and drops through ragon night, never writing a task itself", async () => {
    // The real path, as ragon reports where it runs: macOS links /var to /private/var, Windows may hand out a short (8.3) name.
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-cli-")));
    const log = path.join(home, "calls.txt");
    const ragon = nodeScript(home, "ragon", `require("fs").appendFileSync(${JSON.stringify(log)}, process.cwd() + "|" + process.argv.slice(2).join(" ") + "\\n");
console.log("Queued 20151017-0900 on branch night/20151017-0900.");
`);
    await expect(addTask(ragon, home, "Update the changelog", "npm test")).resolves.toContain("Queued");
    await dropTask(ragon, home, "20151017-0900");
    expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual([`${home}|night add --test npm test Update the changelog`, `${home}|night drop 20151017-0900`]);
    await expect(addTask(ragon, "relative", "x", null)).rejects.toThrow("project folder");
    await expect(dropTask(ragon, home, "../x")).rejects.toThrow("not a task");
  }, 45_000);
});

describe("a finished task's details (the owner's decision 7)", () => {
  const log = [
    JSON.stringify({ type: "thread.started", thread_id: "019a-night-1" }),
    JSON.stringify({ type: "item.completed", item: { id: "1", type: "command_execution", command: "pytest -q", exit_code: 1, aggregated_output: "1 failed" } }),
    JSON.stringify({ type: "item.completed", item: { id: "2", type: "file_change", changes: [{ path: "fetcher/client.py", kind: "update" }] } }),
    JSON.stringify({ type: "item.completed", item: { id: "3", type: "agent_message", text: "Fixed the retry." } }),
    "not json",
  ].join("\n");

  it("reads a ragon exec log as a transcript and finds its session", () => {
    const { text, session } = transcriptOf(log);
    expect(session).toBe("019a-night-1");
    expect(text).toBe("$ pytest -q  (exit 1)\n\nChanged fetcher/client.py\n\nRagon: Fixed the retry.");
  });

  it("are the chosen attempt's when best-of-N ran: its message, its diff, its transcript", async () => {
    const night = fs.mkdtempSync(path.join(os.tmpdir(), "night-details-"));
    fs.mkdirSync(path.join(night, "tasks"));
    fs.mkdirSync(path.join(night, "logs"));
    fs.writeFileSync(path.join(night, "tasks", "t1.json"), JSON.stringify({ id: "t1", repo: "/nowhere", base: "abc", task: "Fix it", result: { branch: "night/t1", best_of: { chosen: 2 } } }));
    fs.writeFileSync(path.join(night, "logs", "t1-a2.last.txt"), "Fixed the retry.\n");
    fs.writeFileSync(path.join(night, "logs", "t1-a2.diff"), "+b\n");
    fs.writeFileSync(path.join(night, "logs", "t1-a2.jsonl"), log);
    expect(await taskDetails(night, "t1")).toEqual({ result: "Fixed the retry.", diff: "+b\n", transcript: expect.stringContaining("Fixed the retry."), session: "019a-night-1" });
    await expect(taskDetails(night, "../x")).rejects.toThrow(/not a task/);
    fs.rmSync(night, { recursive: true, force: true });
  });

  it("queues on a node or with a number of attempts, never both, and a node only by its name (DESKTOP §16 B5)", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-on-")));
    const log = path.join(home, "calls.txt");
    const ragon = nodeScript(home, "ragon", `require("fs").appendFileSync(${JSON.stringify(log)}, process.argv.slice(2).join(" ") + "\\n");
console.log("Queued.");
`);
    await addTask(ragon, home, "Bump the lock file", null, "second-node", null);
    await addTask(ragon, home, "Fix the flaky test", "npm test", null, 3);
    expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual(["night add --on second-node Bump the lock file", "night add --test npm test --best-of 3 Fix the flaky test"]);
    await expect(addTask(ragon, home, "x", null, "second-node", 3)).rejects.toThrow("not both");
    await expect(addTask(ragon, home, "x", null, "10.0.0.7", null)).rejects.toThrow("not an address");
    await expect(addTask(ragon, home, "x", null, "a node", null)).rejects.toThrow("not an address");
    await expect(addTask(ragon, home, "x", null, null, 0)).rejects.toThrow("best-of");
    await expect(addTask(ragon, home, "x", null, null, 2.5)).rejects.toThrow("best-of");
    expect(nodeName(" spark-2 ")).toBe("spark-2");
    expect(nodeName("-x")).toBeNull();
    expect(nodeName("fe80::1")).toBeNull();
  });

  it("says whether the timer is on and its window, from the unit file only", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-timer-"));
    expect(await nightStatus(home, "linux")).toEqual({ timer: "off", window: null });
    expect(await nightStatus(home, "darwin")).toEqual({ timer: "unsupported", window: null });
    const units = path.join(home, ".config", "systemd", "user");
    fs.mkdirSync(units, { recursive: true });
    fs.writeFileSync(path.join(units, "ragon-night.timer"), "[Unit]\nDescription=Night Shift\n# Night Shift window: 01:00-07:00\n[Timer]\nOnCalendar=*-*-* 01:00:00\n");
    expect(await nightStatus(home, "linux")).toEqual({ timer: "on", window: "01:00-07:00" });
    fs.writeFileSync(path.join(units, "ragon-night.timer"), "[Timer]\nOnCalendar=daily\n");
    expect(await nightStatus(home, "linux")).toEqual({ timer: "on", window: null });
  });
});

describe("Night Shift inside a thread (DESKTOP §16 B40)", () => {
  it("reads a task's attempts and when it was applied", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-b40-"));
    fs.mkdirSync(path.join(dir, "tasks"));
    fs.writeFileSync(path.join(dir, "tasks", "a.json"), JSON.stringify({ id: "a", repo: "/w/app", task: "t", status: "done", attempts: 3, applied: { at: "2015-10-28T09:00:00+01:00", into: "/w/app" }, history: [] }));
    fs.writeFileSync(path.join(dir, "tasks", "b.json"), JSON.stringify({ id: "b", repo: "/w/app", task: "t", status: "queued", history: [] }));
    const tasks = readTasks(dir);
    expect(tasks.find((task) => task.id === "a")).toMatchObject({ attempts: 3, applied: "2015-10-28T09:00:00+01:00" });
    expect(tasks.find((task) => task.id === "b")).toMatchObject({ attempts: null, applied: null });
  });

  it("finds a task's block in the newest report that names it, and only that block", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-note-"));
    fs.mkdirSync(path.join(dir, "reports"));
    const report = "# Night Shift — 2015-10-28\n\n## /w/app\n\n### 20151027-2200-abc — done\n\n- Task: Make the retry test deterministic\n- Branch: `night/20151027-2200-abc`, not merged\n- Attempts: 1, nudges: 0, wall time: 4 min 2 s\n- Best of 3: 3 of 3 attempts ran; chose attempt 2 by judge\n  - Attempt 1: done\n\n### 20151027-2300-def — stalled\n\n- Task: other\n\n## Review\n\n- No branch to review.\n";
    expect(reportBlock(report, "20151027-2200-abc")).toBe(report.split("\n").slice(4, 12).join("\n").trim());
    expect(reportBlock(report, "20151027-2300-def")).toBe("### 20151027-2300-def — stalled\n\n- Task: other");
    expect(reportBlock(report, "20151027-2200")).toBeNull();
    fs.writeFileSync(path.join(dir, "reports", "2015-10-27.md"), "## /w/app\n\n### 20151027-2200-abc — interrupted\n\n- cut off\n");
    fs.utimesSync(path.join(dir, "reports", "2015-10-27.md"), new Date("2015-10-27T07:00:00Z"), new Date("2015-10-27T07:00:00Z"));
    fs.writeFileSync(path.join(dir, "reports", "2015-10-28.md"), report);
    expect(taskNote(dir, "20151027-2200-abc")).toEqual({ report: "2015-10-28.md", text: expect.stringContaining("chose attempt 2") });
    expect(taskNote(dir, "nothing-here")).toBeNull();
    expect(() => taskNote(dir, "../x")).toThrow("not a task");
  });

  it("applies through ragon night apply in the thread's folder, refusing a bad id or folder", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-apply-")));
    const log = path.join(home, "calls.txt");
    const ragon = nodeScript(home, "ragon", `require("fs").appendFileSync(${JSON.stringify(log)}, process.cwd() + "|" + process.argv.slice(2).join(" ") + "\\n");
console.log("Applied night/20151027-2200-abc here as uncommitted changes.");
`);
    await expect(applyTask(ragon, home, "20151027-2200-abc")).resolves.toContain("Applied");
    expect(fs.readFileSync(log, "utf8").trim()).toBe(`${home}|night apply 20151027-2200-abc`);
    await expect(applyTask(ragon, home, "a b")).rejects.toThrow("not a task");
    await expect(applyTask(ragon, "relative", "x")).rejects.toThrow("folder");
    await expect(applyTask(ragon, path.join(home, "missing"), "x")).rejects.toThrow("folder");
  });
});

describe("repeating tasks on chosen weekdays, every N nights or a day of the month (DESKTOP §16 B42)", () => {
  it("passes each cadence's checked flags to ragon-admin and reads its templates back", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-every-")));
    const log = path.join(home, "calls.txt");
    const admin = nodeScript(home, "ragon-admin", `require("fs").appendFileSync(${JSON.stringify(log)}, process.cwd() + "|" + process.argv.slice(2).join(" ") + "\\n");
if (process.argv[4] === "list") {
  console.log(JSON.stringify({ id: "r000000000001", repo: "/w/app", task: "Audit", test: null, cadence: "days", weekday: null, days: ["mon", "wed"], every: null, day: null, last_queued: null, last_error: null }));
  console.log(JSON.stringify({ id: "r000000000002", repo: "/w/app", task: "Backup", test: "pytest", cadence: "every", weekday: null, days: null, every: 3, day: null, last_queued: "2015-10-27", last_error: null }));
  console.log(JSON.stringify({ id: "r000000000003", repo: "/w/app", task: "Clean", test: null, cadence: "monthly", weekday: null, days: null, every: null, day: 31, last_queued: null, last_error: null }));
  console.log(JSON.stringify({ id: "r000000000004", repo: "/w/app", task: "Later", test: null, cadence: "hourly", last_queued: null, last_error: null }));
} else {
  console.log("OK");
}
`);
    await addRepeating(admin, home, "Audit", null, "days", { days: ["mon", "wed"] });
    await addRepeating(admin, home, "Backup", "pytest", "every", { every: 3 });
    await addRepeating(admin, home, "Clean", null, "monthly", { day: 31 });
    for (const [cadence, options] of [["every", { every: 0 }], ["every", { every: "3; rm" }], ["monthly", { day: 32 }], ["days", { days: "mon,--test" }], ["days", "mon"], ["hourly", {}]] as const) {
      await expect(addRepeating(admin, home, "Bad", null, cadence, options)).rejects.toThrow();
    }
    expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual([
      `${home}|night every add --days mon,wed -- Audit`,
      `${home}|night every add --every 3 --test pytest -- Backup`,
      `${home}|night every add --monthly 31 -- Clean`,
    ]);

    const tasks = await listRepeating(admin);
    expect(tasks.map((entry) => entry.id)).toEqual(["r000000000001", "r000000000002", "r000000000003"]);
    expect(tasks[0]).toMatchObject({ cadence: "days", days: ["mon", "wed"], every: null, day: null });
    expect(tasks[1]).toMatchObject({ cadence: "every", every: 3, test: "pytest", lastQueued: "2015-10-27" });
    expect(tasks[2]).toMatchObject({ cadence: "monthly", day: 31, days: null });
  });

  it("lists and drops from the home folder `ragon` takes, not from another one a shell named (#2973)", async () => {
    const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-home-")));
    const [first, second] = ["first", "second"].map((name) => path.join(root, name));
    for (const folder of [first, second]) fs.mkdirSync(folder);
    const log = path.join(root, "calls.txt");
    const admin = nodeScript(root, "ragon-admin", `require("fs").appendFileSync(${JSON.stringify(log)}, process.cwd() + "|" + process.argv[4] + "\\n");`);
    // Windows goes by the profile folder, the others by HOME; without it, or with it empty, by the other of the two.
    const [name, other] = process.platform === "win32" ? ["USERPROFILE", "HOME"] : ["HOME", "USERPROFILE"];
    const saved = { [name]: process.env[name], [other]: process.env[other] };
    try {
      process.env[other] = second;
      for (const value of [first, ""]) {
        process.env[name] = value;
        await listRepeating(admin);
        await dropRepeating(admin, "r000000000001");
      }
    } finally {
      for (const [key, value] of Object.entries(saved)) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
    }
    expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual([`${first}|list`, `${first}|drop`, `${second}|list`, `${second}|drop`]);
  });

  it("reads the night-shift automation `ragon-admin night enable` writes now, not only the old timer", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-auto-"));
    const codex = path.join(home, ".ragon");
    fs.mkdirSync(path.join(codex, "automations", "night-shift"), { recursive: true });
    fs.mkdirSync(path.join(codex, "ragon-automations", "night-shift"), { recursive: true });
    const write = (status: string) => {
      fs.writeFileSync(path.join(codex, "automations", "night-shift", "automation.toml"), `id = "night-shift"\nkind = "cron"\nstatus = "${status}"\nrrule = "RRULE:FREQ=DAILY;BYHOUR=1;BYMINUTE=30"\n`);
      fs.writeFileSync(path.join(codex, "ragon-automations", "night-shift", "ragon.toml"), 'kind = "night"\nrole = "window"\nwindow_end = "06:15"\n');
    };
    // The file the scheduler writes today (tests/test_night_shift_timer.py asserts it); no timer unit exists.
    write("ACTIVE");
    expect(await nightStatus(home, "linux", codex)).toEqual({ timer: "on", window: "01:30-06:15" });
    write("PAUSED");
    expect(await nightStatus(home, "linux", codex)).toEqual({ timer: "off", window: null });
  });

  it.runIf(process.platform === "linux")("calls the real ragon-admin night status --json on a scratch home with the timer on and off, and the chip follows", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-real-admin-")));
    const codexHome = path.join(home, ".ragon");
    const binDir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-real-bin-"));
    try {
      const admin = writeRealAdmin(binDir);

      const initial = await nightStatus(home, "linux", codexHome, admin);
      expect(initial).toEqual({ timer: "off", window: null });
      expect(nightTimerChip(initial)).toEqual({
        className: "night-timer off",
        text: "Night Shift is off: queued tasks wait until Run now, or until it is turned on with ragon-admin night enable.",
      });

      setRealNightTimer(home, codexHome, "01:30-06:15");
      const enabled = await nightStatus(home, "linux", codexHome, admin);
      expect(enabled).toEqual({ timer: "on", window: "01:30-06:15" });
      expect(nightTimerChip(enabled)).toEqual({
        className: "night-timer on",
        text: "Night Shift is on: it works through the queue every night, 01:30-06:15.",
      });

      setRealNightTimer(home, codexHome, null);
      const disabled = await nightStatus(home, "linux", codexHome, admin);
      expect(disabled).toEqual({ timer: "off", window: null });
      expect(nightTimerChip(disabled)).toEqual({
        className: "night-timer off",
        text: "Night Shift is off: queued tasks wait until Run now, or until it is turned on with ragon-admin night enable.",
      });
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(binDir, { recursive: true, force: true });
    }
  }, 30_000);

  it.runIf(process.platform === "linux")("reads the timer's files when the installed ragon-admin is too old for --json, and reports any other failure", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-night-old-admin-")));
    const codexHome = path.join(home, ".ragon");
    const admin = path.join(home, "ragon-admin");
    const answer = (stderr: string) => fs.writeFileSync(admin, `#!/bin/sh\nprintf '%s\\n' ${JSON.stringify(stderr)} >&2\nexit 2\n`, { mode: 0o755 });
    try {
      answer("usage: ragon-admin [-h] {night} ...\nragon-admin: error: unrecognized arguments: --json");
      expect(await nightStatus(home, "linux", codexHome, admin)).toEqual({ timer: "off", window: null });
      setRealNightTimer(home, codexHome, "01:30-06:15");
      expect(await nightStatus(home, "linux", codexHome, admin)).toEqual({ timer: "on", window: "01:30-06:15" });
      answer("ragon-admin: error: the queue cannot be read");
      await expect(nightStatus(home, "linux", codexHome, admin)).rejects.toThrow("the queue cannot be read");
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  }, 30_000);
});
