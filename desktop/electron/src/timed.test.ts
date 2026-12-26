// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import { execFile, execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import ts from "typescript";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LET_GO, NOT_HELD, quoteArgument, windowsOutcome } from "../../shared/leader";
import { execTimed } from "../../shared/server";
import { advise, advisorStatus } from "./advisor";
import { airgappedOn, setDefault } from "./airgapped";
import { listSnapshots } from "./desk-undo";
import { command } from "./platform";
import { nodeScript } from "./test-ragon";

// The program that holds a Windows call, as it is started: a test may change its script, or refuse its start.
const holder = vi.hoisted(() => ({ change: (script: string) => script }));
vi.mock("node:child_process", async (original) => {
  const real = await original<typeof import("node:child_process")>();
  const start = (file: string, args: string[], options: object) =>
    real.spawn(file, args?.map?.((arg) => (arg.includes("RagonLeader") ? holder.change(arg) : arg)) ?? args, options);
  return { ...real, spawn: start, default: { ...real, spawn: start } };
});
afterEach(() => { holder.change = (script) => script; });

const ROOT = path.join(__dirname, "..", "..", "..");

const running = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};
/** Whether `pid` is gone, waiting up to 5 s for the system to clear it away. */
const gone = async (pid: number) => {
  for (let i = 0; i < 250 && running(pid); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  return !running(pid);
};

describe("a time limit on a call through a shell", () => {
  const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
  afterEach(() => Object.defineProperty(process, "platform", platform));

  // There is no PowerShell here to hold the program in a job, as on a Windows that forbids it.
  it.skipIf(process.platform === "win32").each([
    ["does not find", (script: string) => script],
    // What Node throws where a policy forbids the start: that refusal has no name of its own.
    ["forbids", () => { throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" }); }],
  ])("starts nothing where Windows %s the program that would hold it, and says what to do", async (_what, change) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    holder.change = change;
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      const error = await new Promise<(Error & { code?: unknown }) | null>((resolve) =>
        execTimed("/bin/sh", ["-c", `echo x >> '${dir}/ran'; echo ready`], { timeout: 5000, shell: false }, (failed) => resolve(failed)));
      expect(error).toMatchObject({ code: "ERR_NOT_HELD", message: NOT_HELD });
      await new Promise((resolve) => setTimeout(resolve, 300));
      expect(fs.readdirSync(dir)).toEqual([]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 10_000);

  describe("a caller, where Windows does not hold the program", () => {
    let dir = "";
    let ragon = "";
    beforeEach(() => {
      dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
      // It would answer each of them well.
      ragon = nodeScript(dir, "ragon", `process.stdout.write(process.argv[2] === "airgapped" ? '{"level":"off","source":"default"}' : process.argv[2] === "desk" ? "[]" : "level: off\\n");\n`);
      holder.change = () => { throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" }); };
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    });
    afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

    it("counts the air gap as on", async () => {
      expect(await airgappedOn(ragon, null, null)).toBe(true);
    });

    it("does not know the advisor's state, and says why there is no advice", async () => {
      const chat = { cwd: null, thread: null };
      expect((await advisorStatus(ragon, chat)).state).toBe("unknown");
      expect(await advise(ragon, "why?", chat)).toEqual({ ok: false, reason: NOT_HELD });
    });

    it("says why nothing can be undone", async () => {
      const [home, work] = [path.join(dir, "home"), path.join(dir, "work")];
      fs.mkdirSync(home);
      fs.mkdirSync(work);
      const store = path.join(home, ".ragon");
      const record = path.join(store, "desk", "undo", createHash("sha256").update(fs.realpathSync.native(work)).digest("hex"));
      fs.mkdirSync(record, { recursive: true });
      fs.writeFileSync(path.join(record, "snapshots.json"), "[]");
      await expect(listSnapshots(ragon, work, home, { ...process.env, CODEX_HOME: store })).rejects.toThrow(NOT_HELD);
    });
  });

  it("reports failure past the limit after the launcher already ended well", async () => {
    // Started by Node: it holds the output, and has no console window on Windows.
    const start = `require("child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 20000)"], { stdio: ["ignore", "inherit", "inherit"], detached: true, windowsHide: true }).unref(); console.log("ready");`;
    const { error, stdout } = await new Promise<{ error: { killed?: boolean; message: string } | null; stdout: string }>((resolve) =>
      execTimed(process.execPath, ["-e", start], { timeout: 6000, shell: false, windowsHide: true }, (failed, out) => resolve({ error: failed, stdout: out })));
    expect(stdout.trim()).toBe("ready");
    expect(error?.killed).toBe(true);
    expect(error?.message).toContain("within 6000 ms");
  }, 20_000);

  // Linux and macOS, nothing stood in: the shell prints the process id of what it started.
  describe.skipIf(process.platform === "win32")("ends what the launcher started", () => {
    const timed = (script: string, timeout: number) =>
      new Promise<{ error: { killed?: boolean } | null; pid: number }>((resolve) =>
        execTimed("/bin/sh", ["-c", script], { timeout, shell: false }, (error, stdout) => resolve({ error, pid: Number(stdout) })));

    it.each([
      ["while the launcher still runs", "sleep 30 & echo $!; wait"],
      ["after the launcher ended well", "sleep 30 & echo $!"],
      ["behind a program between that ended at once", "(sleep 30 & echo $!) &"],
    ])("%s", async (_when, script) => {
      const { error, pid } = await timed(script, 500);
      try {
        expect(error?.killed).toBe(true);
        expect(pid).toBeGreaterThan(0);
        expect(await gone(pid)).toBe(true);
      } finally {
        if (running(pid)) process.kill(pid, "SIGKILL");
      }
    }, 15_000);

    it("also what was started long after the launcher ended", async () => {
      // Each link starts the next one and ends: none of them lives as long as the launcher's group.
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
      const link = path.join(dir, "link.sh");
      const pids = path.join(dir, "pids");
      fs.writeFileSync(link, `echo $$ >> '${pids}'\nsleep 0.1\n/bin/sh '${link}' &\n`);
      const last = () => Number(fs.readFileSync(pids, "utf8").trim().split("\n").pop());
      try {
        const { error } = await timed(`/bin/sh '${link}' &`, 6000);
        expect(error?.killed).toBe(true);
        const [count, pid] = [fs.readFileSync(pids, "utf8").length, last()];
        expect(await gone(pid)).toBe(true);
        await new Promise((resolve) => setTimeout(resolve, 500));
        expect(fs.readFileSync(pids, "utf8")).toHaveLength(count);
      } finally {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }, 15_000);

    it("and signals no group whose leader it has seen end", async () => {
      // The program ends its leader, so the number may be another program's before the limit.
      const kill = vi.spyOn(process, "kill");
      let pid = 0;
      try {
        const answer = await timed(`[ $PPID = ${process.pid} ] || kill -9 $PPID; sleep 30 & echo $!`, 1000);
        pid = answer.pid;
        expect(answer.error).not.toBeNull();
        expect(kill.mock.calls.filter(([target]) => target < 0)).toEqual([]);
      } finally {
        kill.mockRestore();
        if (pid && running(pid)) process.kill(pid, "SIGKILL");
      }
    }, 15_000);

    it("and nothing where the shell that holds the group is gone", async () => {
      // The program ends that shell, the only other one of its group, and then itself: the group's number is free.
      const kill = vi.spyOn(process, "kill");
      let pid = 0;
      try {
        const answer = await timed(`for p in $(ps -A -o pid=,pgid= | awk -v g=$$ '$2 == g && $1 != g { print $1 }'); do kill -9 $p 2>/dev/null; done; sleep 30 & echo $!`, 1000);
        pid = answer.pid;
        expect(answer.error?.killed).toBe(true);
        expect(pid).toBeGreaterThan(0);
        expect(kill.mock.calls.filter(([target]) => target < 0)).toEqual([]);
        expect(running(pid)).toBe(true);
      } finally {
        kill.mockRestore();
        if (pid && running(pid)) process.kill(pid, "SIGKILL");
      }
    }, 15_000);

    it("but nothing of a run that answered in time", async () => {
      const { error, pid } = await timed("sleep 30 >/dev/null 2>&1 & echo $!", 10_000);
      try {
        expect(error).toBeNull();
        expect(running(pid)).toBe(true);
      } finally {
        process.kill(pid, "SIGKILL");
      }
    }, 15_000);
  });

  it("leaves a run that answers in time alone", async () => {
    const kill = vi.spyOn(process, "kill");
    try {
      const out = await new Promise<string>((resolve, reject) => {
        execTimed(process.execPath, ["-e", "process.stdout.write('done')"], { timeout: 10_000, shell: false },
          (error, stdout) => (error ? reject(error) : resolve(stdout)));
      });
      expect(out).toBe("done");
      expect(kill).not.toHaveBeenCalled();
    } finally {
      kill.mockRestore();
    }
  });

  it("leaves a program alone that a run in time started", async () => {
    // Started by Node, which hands it none of the outputs: through cmd.exe it would hold them past the limit.
    const start = `const child = require("child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { detached: true, stdio: "ignore", windowsHide: true });
      child.unref(); process.stdout.write(String(child.pid));`;
    const { error, pid } = await new Promise<{ error: Error | null; pid: number }>((resolve) =>
      execTimed(process.execPath, ["-e", start], { timeout: 20_000, shell: false, windowsHide: true }, (failed, stdout) => resolve({ error: failed, pid: Number(stdout) })));
    try {
      expect(error).toBeNull();
      expect(pid).toBeGreaterThan(0);
      await new Promise((resolve) => setTimeout(resolve, 1000));
      expect(running(pid)).toBe(true);
    } finally {
      if (pid && running(pid)) process.kill(pid, "SIGKILL");
    }
  }, 30_000);

  it("leaves it alone too when the app ends after the call", async () => {
    // The app is a Node of its own here: it makes one call, prints the answer and ends.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    for (const name of ["leader", "server"]) {
      const source = fs.readFileSync(path.join(ROOT, "desktop", "shared", `${name}.ts`), "utf8");
      fs.writeFileSync(path.join(dir, `${name}.js`), ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true } }).outputText);
    }
    const start = `const child = require("child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { detached: true, stdio: "ignore", windowsHide: true });
      child.unref(); process.stdout.write(String(child.pid));`;
    fs.writeFileSync(path.join(dir, "app.js"), `require("./server").execTimed(process.execPath, ["-e", ${JSON.stringify(start)}], { timeout: 20000, shell: false, windowsHide: true },
      (error, stdout) => { process.stdout.write(error ? "error: " + error.message : stdout); });\n`);
    let pid = 0;
    try {
      const said = await new Promise<string>((resolve, reject) =>
        execFile(process.execPath, [path.join(dir, "app.js")], { timeout: 30_000, windowsHide: true }, (error, stdout) => (error ? reject(error) : resolve(stdout))));
      expect(said).toMatch(/^\d+$/);
      pid = Number(said);
      await new Promise((resolve) => setTimeout(resolve, 1500));
      expect(running(pid)).toBe(true);
    } finally {
      if (pid && running(pid)) process.kill(pid, "SIGKILL");
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  }, 40_000);

  it("is what every call with a shell and a time limit uses", () => {
    const offenders: string[] = [];
    for (const folder of ["desktop/electron/src", "desktop/shared", "ide/vscode/src"]) {
      for (const name of fs.readdirSync(path.join(ROOT, folder))) {
        if (!name.endsWith(".ts") || /\.(test|testkit)\./.test(name)) continue;
        const text = fs.readFileSync(path.join(ROOT, folder, name), "utf8");
        for (const call of text.matchAll(/\bexecFile\(/g)) {
          const head = text.slice(call.index, call.index + 600).split("=>")[0];
          if (/\bshell: [\w.]*shell\b/.test(head) && head.includes("timeout:")) offenders.push(`${folder}/${name}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });
});

it("takes the program's end only from what its holder said, and only in full", () => {
  expect(windowsOutcome("started\nexit 143\nreleased\n")).toEqual({ code: 143, signal: null });
  // Neither the holder's silence nor a job it could not make has started anything.
  for (const said of ["", "unheld\n", "failed 87\n", "failed 50\n"]) expect(windowsOutcome(said)).toMatchObject({ code: null, unheld: NOT_HELD });
  // Windows did not take the limit off, or the holder was ended: what the run left has ended with it.
  for (const said of ["started\n", "started\nexit 0\n", "started\nexit 0\nkept\n", "started\nlost\n"]) expect(windowsOutcome(said)).toMatchObject({ code: null, unheld: LET_GO });
  expect([2, 5, 193].map((error) => windowsOutcome(`failed ${error}\n`).failed)).toEqual(["ENOENT", "EACCES", "UNKNOWN"]);
});

it("quotes an argument as Windows programs read it", () => {
  expect(["a", "", "a b", 'q"x', "end\\", "a b\\", 'x\\"y'].map(quoteArgument)).toEqual(["a", '""', '"a b"', '"q\\"x"', "end\\", '"a b\\\\"', '"x\\\\\\"y"']);
});

describe("the answer of a call with a time limit", () => {
  const answer = (script: string, options: { maxBuffer?: number; file?: string } = {}) =>
    new Promise<{ error: (Error & { code?: unknown; killed?: boolean }) | null; stdout: string; stderr: string }>((resolve) =>
      execTimed(options.file ?? process.execPath, ["-e", script], { timeout: 10_000, shell: false, maxBuffer: options.maxBuffer }, (error, stdout, stderr) => resolve({ error, stdout, stderr })));

  it("has the exit status and both outputs of a run that failed", async () => {
    const { error, stdout, stderr } = await answer("process.stdout.write('é'); process.stderr.write('why'); process.exitCode = 3");
    expect(error).toMatchObject({ code: 3, killed: false });
    expect(error!.message).toMatch(/^Command failed: .*\nwhy$/s);
    expect([stdout, stderr]).toEqual(["é", "why"]);
  });

  // 143 is a shell's word for SIGTERM, and 0x52480000 was the holder's own on Windows.
  it.each(process.platform === "win32" ? [143, 0x5248_0000, 0x5247_0002] : [129, 137, 143])("keeps the exit status %i, of one run", async (status) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    try {
      const { error, stdout } = await answer(`require("fs").appendFileSync(${JSON.stringify(path.join(dir, "ran"))}, "x"); process.stdout.write("out"); process.exitCode = ${status}`);
      expect(error).toMatchObject({ code: status, signal: undefined, killed: false });
      expect(stdout).toBe("out");
      expect(fs.readFileSync(path.join(dir, "ran"), "utf8")).toBe("x");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 20_000);

  it("names a program that is not there", async () => {
    expect((await answer("", { file: path.join(ROOT, "no-such-program") })).error).toMatchObject({ code: "ENOENT" });
  });

  it.skipIf(process.platform === "win32")("names a file that may not be run, and the signal that ended a program", async () => {
    expect((await answer("", { file: path.join(ROOT, "AGENTS.md") })).error).toMatchObject({ code: "EACCES" });
    const { error } = await answer("process.kill(process.pid, 'SIGTERM'); setInterval(() => {}, 1000)");
    expect(error).toMatchObject({ code: undefined, signal: "SIGTERM", killed: false });
    // Above 128, but no signal's number.
    expect((await answer("process.exitCode = 255")).error).toMatchObject({ code: 255, killed: false });
  });

  it.each(["stdout", "stderr"] as const)("counts the bytes of %s, not its characters (#4082)", async (name) => {
    const print = (times: number) => `process.${name}.write('é'.repeat(${times}))`;
    const over = await answer(print(60), { maxBuffer: 100 });
    // As `execFile` answers.
    const node = await new Promise<{ code?: unknown } | null>((resolve) =>
      execFile(process.execPath, ["-e", print(60)], { maxBuffer: 100 }, (error) => resolve(error)));
    expect(node?.code).toBe("ERR_CHILD_PROCESS_STDIO_MAXBUFFER");
    expect(over.error?.code).toBe(node?.code);
    expect(over[name]).toBe("é".repeat(50));
    expect((await answer(print(60), { maxBuffer: 99 }))[name]).toBe("é".repeat(49));
    const full = await answer(print(50), { maxBuffer: 100 });
    expect([full.error, full[name]]).toEqual([null, "é".repeat(50)]);
  }, 60_000);

  it("is an error when there is more output than asked for", async () => {
    const { error, stdout } = await answer("process.stdout.write('x'.repeat(5000)); setInterval(() => {}, 1000)", { maxBuffer: 100 });
    expect(error).toMatchObject({ code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER" });
    expect(stdout).toHaveLength(100);
  });
});

// Windows' own shell and process tree: nothing stands in for either.
describe.runIf(process.platform === "win32")("the time limit of a call to a real .cmd (#3743)", () => {
  let dir = "";
  let pidFile = "";
  const childPid = () => (fs.existsSync(pidFile) ? Number(fs.readFileSync(pidFile, "utf8")) : 0);
  /** A `ragon.cmd` whose child writes its process id and never ends. */
  const hanging = () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    pidFile = path.join(dir, "pid");
    return nodeScript(dir, "ragon", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
  };
  afterEach(async () => {
    const pid = childPid();
    if (pid && running(pid)) process.kill(pid);
    if (pid) await gone(pid);
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
  });

  /** The answer, or "none" when the call is still waiting `ms` later. */
  const within = <T>(ms: number, answer: Promise<T>) =>
    Promise.race([answer, new Promise<"none">((resolve) => setTimeout(() => resolve("none"), ms))]);

  it("returns an error to a caller and leaves no child", async () => {
    const ragon = hanging();
    // `setDefault` allows 10 s.
    const answer = setDefault(ragon, "on").then(() => "success", () => "error");
    expect(await within(25_000, answer)).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 40_000);

  it("leaves no program where its holder is ended as it starts it", async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    pidFile = path.join(dir, "pid");
    // A name of its own: a program that never ran its first instruction is still in the list.
    const name = `held-${process.pid}.exe`;
    const program = path.join(dir, name);
    fs.copyFileSync(process.execPath, program);
    const listed = () => execFileSync("tasklist.exe", ["/fi", `IMAGENAME eq ${name}`, "/fo", "csv", "/nh"], { encoding: "utf8" }).split("\n").filter((line) => line.includes(name));
    // The moment right after the start, made long: the limit falls into it.
    let changed = 0;
    holder.change = (script) => script.replace(/out started\)\)[^;]*;/, (start) => { changed++; return `${start} System.Threading.Thread.Sleep(60000);`; });
    try {
      const error = await new Promise<{ killed?: boolean } | null>((resolve) => {
        execTimed(program, ["-e", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000)`],
          { timeout: 12_000, shell: false, windowsHide: true }, (failed) => resolve(failed));
      });
      expect(changed).toBe(1);
      expect(error?.killed).toBe(true);
      for (let i = 0; i < 20 && listed().length > 0; i++) await new Promise((resolve) => setTimeout(resolve, 200));
      expect(listed()).toEqual([]);
      // It had been started: nothing here is green because there was no program.
      expect(childPid()).toBeGreaterThan(0);
    } finally {
      if (listed().length > 0) execFileSync("taskkill.exe", ["/f", "/im", name]);
    }
  }, 60_000);

  /** A `.cmd` that starts `started`, leaves it running with its output, and ends with 0. */
  const leaving = (started: string) => {
    const ragon = path.join(dir, "leaves.cmd");
    fs.writeFileSync(ragon, `@start "" /b ${started}\r\n@exit /b 0\r\n`);
    return command(ragon, []);
  };
  const timed = (run: ReturnType<typeof command>, timeout: number) =>
    new Promise<string>((resolve) => {
      execTimed(run.file, run.args, { timeout, shell: run.shell, windowsHide: true }, (error) => resolve(error?.killed ? "error" : "success"));
    });

  it("reports failure and leaves no child after the shell already ended well", async () => {
    const hang = hanging();
    // Not the launcher's: it must outlive the deadline.
    const other = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore", windowsHide: true });
    try {
      expect(await within(40_000, timed(leaving(`"${process.execPath}" "${hang.replace(/\.cmd$/, ".js")}"`), 5000))).toBe("error");
      const pid = childPid();
      expect(pid).toBeGreaterThan(0);
      expect(await gone(pid)).toBe(true);
      expect(running(other.pid!)).toBe(true);
    } finally {
      other.kill();
    }
  }, 60_000);

  it("leaves no grandchild where the program between has ended too", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    // cmd.exe, as a program started by Node ends with it. It lives about 10 s: long after the shell, and well within the limit.
    fs.writeFileSync(between, `@start "" /b "${process.execPath}" "${hang}"\r\n@ping -n 11 127.0.0.1 >nul\r\n@exit\r\n`);
    expect(await within(50_000, timed(leaving(`cmd.exe /d /c "${between}"`), 16_000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 70_000);

  it("leaves no grandchild where the program between ended at once", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    fs.writeFileSync(between, `@start "" /b "${process.execPath}" "${hang}"\r\n@exit\r\n`);
    expect(await within(40_000, timed(leaving(`cmd.exe /d /c "${between}"`), 8000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 60_000);

  it("leaves no grandchild that was started long after the shell ended", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    fs.writeFileSync(between, `@ping -n 4 127.0.0.1 >nul\r\n@start "" /b "${process.execPath}" "${hang}"\r\n@exit\r\n`);
    expect(await within(40_000, timed(leaving(`cmd.exe /d /c "${between}"`), 9000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 60_000);

  it("leaves nothing that was started just before the limit, long after the shell ended", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const link = path.join(dir, "link.cmd");
    const log = path.join(dir, "log");
    // Each link starts the next one and ends at once, up to the limit and past it: no list of programs holds the next one.
    fs.writeFileSync(link, `@if not exist "${link}" exit\r\n@echo x>>"${log}"\r\n@start "" /b cmd.exe /d /c "${link}"\r\n@exit\r\n`);
    try {
      // The links hold no output; the program that hangs does.
      const run = leaving(`cmd.exe /d /c "${link}" >nul 2>&1\r\n@start "" /b "${process.execPath}" "${hang}"`);
      expect(await within(40_000, timed(run, 9000))).toBe("error");
      const written = fs.readFileSync(log, "utf8").length;
      expect(written).toBeGreaterThan(3);
      await new Promise((resolve) => setTimeout(resolve, 4000));
      expect(fs.readFileSync(log, "utf8")).toHaveLength(written);
    } finally {
      // Ends the chain where the limit did not.
      fs.rmSync(link, { force: true });
    }
  }, 70_000);

  it("gives the program its arguments, folder, environment and input, and its answer back", async () => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon timed é-")));
    const args = ["", "a b", 'q"uote', "back\\", 'slash\\"q', "é%PATH%", "^&|<>"];
    const script = path.join(dir, "say.js");
    fs.writeFileSync(script, `let n = 0; process.stdin.on("data", (d) => { n += d.length; }).on("end", () => {
      process.stdout.write(JSON.stringify([process.argv.slice(2), process.cwd(), process.env.RAGON_TIMED, process.env.PSModulePath ?? null, n]));
      process.stderr.write("why é"); process.exitCode = 3; });\n`);
    const env: NodeJS.ProcessEnv = { ...process.env, RAGON_TIMED: "é b" };
    for (const name of Object.keys(env)) if (name.toUpperCase() === "PSMODULEPATH") delete env[name];
    env.PSModulePath = "C:\\only here";
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(process.execPath, [script, ...args], { timeout: 30_000, shell: false, windowsHide: true, cwd: dir, env, stdin: "ignore" },
        (error, stdout, stderr) => resolve([error?.code, stdout, stderr])));
    expect(said).toEqual([3, JSON.stringify([args, dir, "é b", "C:\\only here", 0]), "why é"]);
  }, 40_000);

  it.each(["does not start", "gives no job to"])("does not run the program where Windows %s the one that would hold it", async (what) => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const root = process.env.SystemRoot;
    const env = { ...process.env };
    if (what === "does not start") process.env.SystemRoot = dir;
    // As a policy does it for every script: PowerShell then refuses Add-Type.
    else holder.change = (script) => `$ExecutionContext.SessionState.LanguageMode = 'ConstrainedLanguage'; ${script}`;
    try {
      const said = await new Promise<unknown[]>((resolve) =>
        execTimed(process.execPath, ["-e", `require("fs").writeFileSync(${JSON.stringify(path.join(dir, "ran"))}, "x"); process.exitCode = 3`], { timeout: 20_000, shell: false, windowsHide: true, env },
          (error) => resolve([error?.code, error?.message])));
      expect(said).toEqual(["ERR_NOT_HELD", NOT_HELD]);
      await new Promise((resolve) => setTimeout(resolve, 1000));
      expect(fs.readdirSync(dir)).toEqual([]);
    } finally {
      process.env.SystemRoot = root;
    }
  }, 30_000);

  it("holds a call with the system's own modules, whatever the caller's environment names", async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const module = path.join(dir, "modules", "Microsoft.PowerShell.Utility");
    const loaded = path.join(dir, "loaded");
    fs.mkdirSync(module, { recursive: true });
    fs.writeFileSync(path.join(module, "Microsoft.PowerShell.Utility.psm1"), `Set-Content -Path '${loaded}' -Value x\r\nfunction Add-Type { }\r\nExport-ModuleMember -Function Add-Type\r\n`);
    const env: NodeJS.ProcessEnv = { ...process.env };
    for (const name of Object.keys(env)) if (name.toUpperCase() === "PSMODULEPATH") delete env[name];
    env.PSModulePath = path.join(dir, "modules");
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(process.execPath, ["-e", "process.stdout.write(process.env.PSModulePath)"], { timeout: 30_000, shell: false, windowsHide: true, env }, (error, stdout) => resolve([error, stdout])));
    expect(said).toEqual([null, env.PSModulePath]);
    expect(fs.existsSync(loaded)).toBe(false);
  }, 40_000);

  it("gives a .cmd its arguments as they are", async () => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon 100% %OS% é-")));
    const ragon = nodeScript(dir, "ragon", "process.stdout.write(JSON.stringify(process.argv.slice(2)));\n");
    const args = ["%OS%", "100%", "%", "%%", "a %PATH% b", "%OS", "%cd%", "%cd:~,%", 'say "%OS%"', "^&|<>", "plain", ""];
    const run = command(ragon, args);
    expect(run.shell).toBe(true);
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(run.file, run.args, { timeout: 30_000, shell: run.shell, windowsHide: true }, (error, stdout) => resolve([error, stdout])));
    expect(said).toEqual([null, JSON.stringify(args)]);
    // As every other call of a .cmd: Node's own shell.
    expect(execFileSync(run.file, run.args, { shell: true, encoding: "utf8" })).toBe(JSON.stringify(args));
  }, 40_000);
});
