// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { execTimed } from "../../shared/server";
import { setDefault } from "./airgapped";
import { command } from "./platform";
import { nodeScript } from "./test-ragon";

const ROOT = path.join(__dirname, "..", "..", "..");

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
  const running = (pid: number) => {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  };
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
    for (let i = 0; i < 250 && pid && running(pid); i++) await new Promise((resolve) => setTimeout(resolve, 20));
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
    for (let i = 0; i < 250 && running(pid); i++) await new Promise((resolve) => setTimeout(resolve, 20));
    expect(running(pid)).toBe(false);
  }, 40_000);

  it("reports failure past the limit after the shell already ended well", async () => {
    const hang = hanging();
    const ragon = path.join(dir, "leaves.cmd");
    fs.writeFileSync(ragon, `@start "" /b "${process.execPath}" "${hang.replace(/\.cmd$/, ".js")}"\r\n@exit /b 0\r\n`);
    const run = command(ragon, []);
    const answer = new Promise<string>((resolve) => {
      execTimed(run.file, run.args, { timeout: 5000, shell: run.shell, windowsHide: true }, (error) => resolve(error?.killed ? "error" : "success"));
    });
    expect(await within(20_000, answer)).toBe("error");
    expect(childPid()).toBeGreaterThan(0);
  }, 30_000);
});
