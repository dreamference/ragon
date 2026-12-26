// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import { execFile, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { quoteArgument } from "../../shared/leader";
import { execTimed } from "../../shared/server";
import { setDefault } from "./airgapped";
import { command } from "./platform";
import { nodeScript } from "./test-ragon";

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
  const windows = () => Object.defineProperty(process, "platform", { ...platform, value: "win32" });

  it.skipIf(process.platform === "win32")("asks for the whole tree to be ended where Windows does not hold it", async () => {
    const killTree = vi.fn((pid: number) => {
      process.kill(pid, "SIGKILL");
      return true;
    });
    windows();
    const answered = new Promise<{ killed?: boolean } | null>((resolve) => {
      execTimed("/bin/sleep", ["30"], { timeout: 500, shell: false }, (error) => resolve(error), killTree);
    });
    expect((await answered)?.killed).toBe(true);
    expect(killTree).toHaveBeenCalledTimes(1);
  }, 10_000);

  // The launcher ends with 0 but something it started still holds its output: no error from `execFile`.
  it.skipIf(process.platform === "win32")("reports failure past the limit after the shell already ended well", async () => {
    const killTree = vi.fn(() => true);
    windows();
    const answered = new Promise<{ error: { killed?: boolean; message: string } | null; stdout: string }>((resolve) => {
      execTimed("/bin/sh", ["-c", "sleep 5 & echo ready"], { timeout: 500, shell: false }, (error, stdout) => resolve({ error, stdout }), killTree);
    });
    const { error, stdout } = await answered;
    expect(stdout.trim()).toBe("ready");
    expect(error?.killed).toBe(true);
    expect(error?.message).toContain("within 500 ms");
    // The shell is gone, so its process id may already be another program's.
    expect(killTree).not.toHaveBeenCalled();
  }, 10_000);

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
    const killTree = vi.fn(() => true);
    const out = await new Promise<string>((resolve, reject) => {
      execTimed(process.execPath, ["-e", "process.stdout.write('done')"], { timeout: 10_000, shell: false },
        (error, stdout) => (error ? reject(error) : resolve(stdout)), killTree);
    });
    expect(out).toBe("done");
    expect(killTree).not.toHaveBeenCalled();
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

  it("still runs the program where Windows does not start the one that would hold it", async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const root = process.env.SystemRoot;
    const env = { ...process.env };
    process.env.SystemRoot = dir;
    try {
      const said = await new Promise<unknown[]>((resolve) =>
        execTimed(process.execPath, ["-e", "process.stdout.write('ran'); process.exitCode = 3"], { timeout: 10_000, shell: false, windowsHide: true, env },
          (error, stdout) => resolve([error?.code, stdout])));
      expect(said).toEqual([3, "ran"]);
    } finally {
      process.env.SystemRoot = root;
    }
  }, 20_000);
});
