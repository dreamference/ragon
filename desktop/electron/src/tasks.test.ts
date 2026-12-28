import { copyFileSync, existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Tasks, type TaskEvent } from "./tasks";

const cwd = os.tmpdir();
const windows = process.platform === "win32";
const succeed = windows ? "exit /b 0" : "true";
const hold = windows ? "powershell -NoProfile -Command Start-Sleep -Seconds 30" : "sleep 30";

function make(): { tasks: Tasks; events: TaskEvent[]; exited: (id: string) => Promise<TaskEvent> } {
  const events: TaskEvent[] = [];
  const waiters = new Map<string, (event: TaskEvent) => void>();
  const tasks = new Tasks((event) => {
    events.push(event);
    if (event.kind === "exit") waiters.get(event.id)?.(event);
  }, windows ? null : "/bin/sh");
  const exited = (id: string) =>
    new Promise<TaskEvent>((resolve) => {
      const done = events.find((event) => event.id === id && event.kind === "exit");
      if (done) resolve(done);
      else waiters.set(id, resolve);
    });
  return { tasks, events, exited };
}

describe("Tasks.run validation", () => {
  it("rejects a missing or blank script", () => {
    const { tasks } = make();
    expect(() => tasks.run("x", undefined, cwd)).toThrow("a task needs a script");
    expect(() => tasks.run("x", "   ", cwd)).toThrow("a task needs a script");
    expect(() => tasks.run("x", 42, cwd)).toThrow("a task needs a script");
  });

  it("rejects a relative or non-string folder", () => {
    const { tasks } = make();
    expect(() => tasks.run("x", "true", "relative/dir")).toThrow("absolute folder");
    expect(() => tasks.run("x", "true", null)).toThrow("absolute folder");
    expect(tasks.count).toBe(0);
  });
});

describe("Tasks.run execution", () => {
  it("emits started, output and exit events with sequential ids", async () => {
    const { tasks, events, exited } = make();
    const first = tasks.run("  Build  ", windows ? "echo hello" : "printf hello", cwd);
    const exit = await exited(first);
    expect(first).toBe("task-1");
    expect(events[0]).toEqual({ id: first, kind: "started", label: "Build", cwd });
    const text = events.filter((event) => event.kind === "output").map((event) => event.data).join("");
    expect(text).toBe(windows ? "hello\r\n" : "hello");
    expect(exit.code).toBe(0);
    expect(tasks.count).toBe(0);
    const second = tasks.run(undefined, succeed, cwd);
    expect(second).toBe("task-2");
    await exited(second);
  });

  it.runIf(windows)("runs a quoted project task in cmd.exe (#4546)", async () => {
    const work = mkdtempSync(path.join(cwd, "quoted task "));
    const script = path.join(work, "test script.cjs");
    const { tasks, events, exited } = make();
    try {
      writeFileSync(script, "console.log(process.argv[2])");
      const id = tasks.run("Quoted", `"${process.execPath}" "${script}" "a quoted argument"`, work);
      expect((await exited(id)).code).toBe(0);
      expect(events.filter((event) => event.kind === "output").map((event) => event.data).join("").trim()).toBe("a quoted argument");
    } finally {
      tasks.stopAll();
      rmSync(work, { recursive: true, force: true });
    }
  });

  it("defaults a blank label to Task and truncates a long one to 80 characters", async () => {
    const { tasks, events, exited } = make();
    await exited(tasks.run("  ", succeed, cwd));
    await exited(tasks.run("a".repeat(200), succeed, cwd));
    const labels = events.filter((event) => event.kind === "started").map((event) => event.label);
    expect(labels).toEqual(["Task", "a".repeat(80)]);
  });

  it("streams stderr and reports a non-zero exit code", async () => {
    const { tasks, events, exited } = make();
    const script = windows ? "echo oops>&2&exit /b 3" : "printf oops >&2; exit 3";
    const exit = await exited(tasks.run("fail", script, cwd));
    const text = events.filter((event) => event.kind === "output").map((event) => event.data).join("");
    expect(text).toBe(windows ? "oops\r\n" : "oops");
    expect(exit.code).toBe(3);
  });

  it("runs in the given folder with NO_COLOR set", async () => {
    const { tasks, events, exited } = make();
    const script = windows ? "cd&echo %NO_COLOR%" : 'pwd -P; printf "%s" "$NO_COLOR"';
    await exited(tasks.run("env", script, cwd));
    const text = events.filter((event) => event.kind === "output").map((event) => event.data).join("");
    const [folder, noColor] = text.trimEnd().split(/\r?\n/);
    expect(realpathSync.native(folder)).toBe(realpathSync.native(cwd));
    expect(noColor).toBe("1");
  });

  it("refuses a ninth concurrent task", () => {
    const { tasks } = make();
    for (let i = 0; i < 8; i++) tasks.run("sleep", hold, cwd);
    expect(tasks.count).toBe(8);
    expect(() => tasks.run("one more", "true", cwd)).toThrow("eight tasks are running already");
    tasks.stopAll();
  });
});

describe("Tasks.stop", () => {
  it("ignores unknown ids and non-string ids", () => {
    const { tasks } = make();
    expect(() => tasks.stop("task-99")).not.toThrow();
    expect(() => tasks.stop(undefined)).not.toThrow();
  });

  it("ends a running task and its children, leaving a null exit code", async () => {
    const { tasks, exited } = make();
    const id = tasks.run("long", windows ? hold : "sleep 30 & wait", cwd);
    expect(tasks.count).toBe(1);
    tasks.stop(id);
    const exit = await exited(id);
    expect(exit.code === null || exit.code !== 0).toBe(true);
    expect(tasks.count).toBe(0);
  });

  it("stopAll ends every running task", async () => {
    const { tasks, exited } = make();
    const ids = [tasks.run("a", hold, cwd), tasks.run("b", hold, cwd)];
    tasks.stopAll();
    await Promise.all(ids.map(exited));
    expect(tasks.count).toBe(0);
  });
});

// A `taskkill` in the app's own working folder: Windows looks for a bare name there before PATH.
describe("Tasks.stop on Windows", () => {
  const started = process.cwd();
  const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
  const folders: string[] = [];
  const folder = () => {
    const made = realpathSync(mkdtempSync(path.join(os.tmpdir(), "ragon-tasks-")));
    folders.push(made);
    return made;
  };
  afterEach(() => {
    vi.unstubAllEnvs();
    Object.defineProperty(process, "platform", platform);
    process.chdir(started);
    for (const made of folders.splice(0)) rmSync(made, { recursive: true, force: true, maxRetries: 5 });
  });

  // The holder that started the task ends it with all it started (`Hold`): no taskkill is looked up or started.
  it.skipIf(windows)("starts no taskkill, neither the system's nor one of the working folder", async () => {
    const [root, work] = [folder(), folder()];
    const said = path.join(root, "said");
    const program = (name: string) => `#!/bin/sh\necho "${name} $*" >> '${said}'\nkill "$2"\n`;
    // One file whose name has the backslashes of the Windows path in it.
    const system = `${root}\\System32\\taskkill.exe`;
    folders.push(system);
    writeFileSync(system, program("system"), { mode: 0o755 });
    for (const name of ["taskkill", "taskkill.exe"]) writeFileSync(path.join(work, name), program("planted"), { mode: 0o755 });
    process.chdir(work);
    vi.stubEnv("SystemRoot", root);
    vi.stubEnv("PATH", `${work}${path.delimiter}${process.env.PATH}`);
    const { tasks, exited } = make();
    const id = tasks.run("long", "exec sleep 30", cwd);
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    tasks.stop(id);
    expect((await exited(id)).kind).toBe("exit");
    expect(existsSync(said)).toBe(false);
  });

  it.runIf(windows)("does not start a taskkill.exe of the working folder", async () => {
    const work = folder();
    const planted = path.join(work, "taskkill.exe");
    // Node itself: it ends at once on taskkill's arguments, and nothing is stopped.
    copyFileSync(process.execPath, planted);
    process.chdir(work);
    const { tasks, exited } = make();
    const id = tasks.run("long", hold, cwd);
    await new Promise((resolve) => setTimeout(resolve, 500));
    const from = Date.now();
    tasks.stop(id);
    await exited(id);
    expect(Date.now() - from).toBeLessThan(15_000);
    expect(existsSync(planted)).toBe(true);
  }, 40_000);
});
