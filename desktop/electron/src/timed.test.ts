// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import fs from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { execTimed } from "../../shared/server";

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
