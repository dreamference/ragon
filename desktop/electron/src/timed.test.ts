// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { execTimed } from "../../shared/server";
import { descendants, groupLeft, parseListed } from "../../shared/tree";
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

  it.skipIf(process.platform === "win32")("asks for the whole tree to be ended on Windows", async () => {
    const killTree = vi.fn((pid: number) => {
      process.kill(pid, "SIGKILL");
      return true;
    });
    const answered = new Promise<{ killed?: boolean } | null>((resolve) => {
      execTimed("sleep 30", [], { timeout: 100, shell: true }, (error) => resolve(error), killTree);
      // The shell is already started; only the way it is ended is Windows'.
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    });
    expect((await answered)?.killed).toBe(true);
    expect(killTree).toHaveBeenCalledTimes(1);
  }, 10_000);

  // The launcher ends with 0 but something it started still holds its output: no error from `execFile`.
  it.skipIf(process.platform === "win32")("reports failure past the limit after the shell already ended well", async () => {
    const killTree = vi.fn(() => true);
    const answered = new Promise<{ error: { killed?: boolean; message: string } | null; stdout: string }>((resolve) => {
      execTimed("sleep 5 & echo ready", [], { timeout: 500, shell: true }, (error, stdout) => resolve({ error, stdout }), killTree);
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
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

describe("what an ended launcher left", () => {
  const second = 1_000_000;
  // The launcher had the id 100 from second 10 to second 20.
  const launcher = { pid: 100, from: 10 * second, to: 20 * second };
  const one = (pid: number, parent: number, start: number) => ({ pid, parent, start: start * second });
  const ids = (...args: Parameters<typeof descendants>) => descendants(...args).map(({ pid }) => pid);

  it("is found through the parent's id, and through each child's", () => {
    expect(ids([one(203, 202, 40), one(202, 201, 30), one(201, 100, 11), one(300, 4, 12)], launcher)).toEqual([201, 202, 203]);
  });

  it("is not what a later or an earlier program with the same id started", () => {
    expect(ids([one(100, 4, 25), one(201, 100, 26), one(202, 100, 5)], launcher)).toEqual([]);
    // The id was given away at once: the later program's own start is the bound.
    expect(ids([one(100, 4, 20.005), one(201, 100, 20.01), one(202, 100, 19)], launcher)).toEqual([202]);
    // A child whose own id was an older program's, which had started 301.
    expect(ids([one(201, 100, 15), one(301, 201, 12)], launcher)).toEqual([201]);
  });

  it("is still known when the program between has ended, but not by its number alone", () => {
    const known = [one(201, 100, 11), one(202, 201, 12)];
    expect(ids([one(202, 201, 12), one(203, 202, 30)], launcher, known)).toEqual([202, 203]);
    expect(ids([one(201, 4, 50), one(202, 4, 50)], launcher, known)).toEqual([]);
  });

  it("reads the list Windows prints", () => {
    expect(parseListed("4 0 1798254000000000\r\nnoise\r\n201 100 1798254000123456\r\n")).toEqual([
      { pid: 4, parent: 0, start: 1798254000000000 }, { pid: 201, parent: 100, start: 1798254000123456 },
    ]);
  });

  it("is a group only while a member is as old as the launcher and none has its id", () => {
    const ended = Date.parse("Sat Dec 26 03:00:10 2026");
    const old = "  201   100 Sat Dec 26 03:00:09 2026\n";
    expect(groupLeft(old + "  202   100 Sat Dec 26 03:05:00 2026\n", 100, ended)).toBe(true);
    expect(groupLeft("  201   999 Sat Dec 26 03:00:09 2026\n", 100, ended)).toBe(false);
    expect(groupLeft("  202   100 Sat Dec 26 03:05:00 2026\n", 100, ended)).toBe(false);
    expect(groupLeft(old + "  100   100 Sat Dec 26 03:04:00 2026\n", 100, ended)).toBe(false);
    expect(groupLeft("", 100, ended)).toBe(false);
  });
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
});
