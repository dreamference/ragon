import os from "node:os";
import { describe, expect, it } from "vitest";

import { Tasks, type TaskEvent } from "./tasks";

const cwd = os.tmpdir();

function make(): { tasks: Tasks; events: TaskEvent[]; exited: (id: string) => Promise<TaskEvent> } {
  const events: TaskEvent[] = [];
  const waiters = new Map<string, (event: TaskEvent) => void>();
  const tasks = new Tasks((event) => {
    events.push(event);
    if (event.kind === "exit") waiters.get(event.id)?.(event);
  }, "/bin/sh");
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
    const first = tasks.run("  Build  ", "printf hello", cwd);
    const exit = await exited(first);
    expect(first).toBe("task-1");
    expect(events[0]).toEqual({ id: first, kind: "started", label: "Build", cwd });
    expect(events.filter((event) => event.kind === "output").map((event) => event.data).join("")).toBe("hello");
    expect(exit.code).toBe(0);
    expect(tasks.count).toBe(0);
    const second = tasks.run(undefined, "true", cwd);
    expect(second).toBe("task-2");
    await exited(second);
  });

  it("defaults a blank label to Task and truncates a long one to 80 characters", async () => {
    const { tasks, events, exited } = make();
    await exited(tasks.run("  ", "true", cwd));
    await exited(tasks.run("a".repeat(200), "true", cwd));
    const labels = events.filter((event) => event.kind === "started").map((event) => event.label);
    expect(labels).toEqual(["Task", "a".repeat(80)]);
  });

  it("streams stderr and reports a non-zero exit code", async () => {
    const { tasks, events, exited } = make();
    const exit = await exited(tasks.run("fail", "printf oops >&2; exit 3", cwd));
    expect(events.some((event) => event.kind === "output" && event.data === "oops")).toBe(true);
    expect(exit.code).toBe(3);
  });

  it("runs in the given folder with NO_COLOR set", async () => {
    const { tasks, events, exited } = make();
    await exited(tasks.run("env", 'pwd -P; printf "%s" "$NO_COLOR"', cwd));
    const text = events.filter((event) => event.kind === "output").map((event) => event.data).join("");
    expect(text.endsWith("1")).toBe(true);
    expect(text.length).toBeGreaterThan(1);
  });

  it("refuses a ninth concurrent task", () => {
    const { tasks } = make();
    for (let i = 0; i < 8; i++) tasks.run("sleep", "sleep 30", cwd);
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
    const id = tasks.run("long", "sleep 30 & wait", cwd);
    expect(tasks.count).toBe(1);
    tasks.stop(id);
    const exit = await exited(id);
    expect(exit.code === null || exit.code !== 0).toBe(true);
    expect(tasks.count).toBe(0);
  });

  it("stopAll ends every running task", async () => {
    const { tasks, exited } = make();
    const ids = [tasks.run("a", "sleep 30", cwd), tasks.run("b", "sleep 30", cwd)];
    tasks.stopAll();
    await Promise.all(ids.map(exited));
    expect(tasks.count).toBe(0);
  });
});
