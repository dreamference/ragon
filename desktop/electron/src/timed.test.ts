// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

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

  /** A `.cmd` that starts `script` with node, leaves it running with its output, and ends with 0. */
  const leaving = (script: string) => {
    const ragon = path.join(dir, "leaves.cmd");
    fs.writeFileSync(ragon, `@start "" /b "${process.execPath}" "${script}"\r\n@exit /b 0\r\n`);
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
      expect(await within(40_000, timed(leaving(hang.replace(/\.cmd$/, ".js")), 5000))).toBe("error");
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
    const between = path.join(dir, "between.js");
    // Ends long after the shell did, and long before the limit.
    fs.writeFileSync(between, `require("child_process").spawn(process.execPath, [${JSON.stringify(hang)}], { stdio: "inherit" }).unref(); setTimeout(() => process.exit(0), 12000);\n`);
    expect(await within(60_000, timed(leaving(between), 20_000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 80_000);
});
