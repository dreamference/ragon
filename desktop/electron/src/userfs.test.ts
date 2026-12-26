// The main process's reads of the user's folders never hold up the main thread (userfs.ts): a
// folder whose reads never answer (a macOS access prompt nobody has answered yet) leaves the event
// loop free, so IPC replies keep coming, and the call itself gives up after its time limit.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { environments } from "./environments";
import { repositories } from "./git";
import * as userFs from "./userfs";

const never = <T>() => new Promise<T>(() => {});

afterEach(() => userFs.setUserFs(null));

/** Resolves with how many 10 ms ticks the event loop ran while `work` was pending. */
async function ticksDuring<T>(work: Promise<T>): Promise<{ result: T | Error; ticks: number }> {
  let ticks = 0;
  const timer = setInterval(() => ticks++, 10);
  try {
    return { result: await work.catch((error: Error) => error), ticks };
  } finally {
    clearInterval(timer);
  }
}

describe("reads of the user's folders", () => {
  it("leave the event loop running while a folder does not answer, and give up after the limit", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-userfs-"));
    fs.mkdirSync(path.join(home, "work-demo", "app"), { recursive: true });
    // The walk below a folder that is not a repository: readdir never answers.
    userFs.setUserFs({ readdir: never }, 300);
    const walk = await ticksDuring(repositories(path.join(home, "work-demo")));
    expect(walk.result).toEqual([]);
    expect(walk.ticks).toBeGreaterThan(5);

    // A folder whose very stat never answers: the check refuses in time, with the reason.
    userFs.setUserFs({ stat: never }, 200);
    const checked = await ticksDuring(userFs.isDirectory(home));
    expect(checked.result).toBeInstanceOf(userFs.UserFsTimeout);
    expect(String(checked.result)).toMatch(/did not answer within .*folder-access prompt/);
    expect(checked.ticks).toBeGreaterThan(5);
    const read = await ticksDuring(environments(home));
    expect(read.result).toBeInstanceOf(userFs.UserFsTimeout);

    // The reads that timed out are still with the file system: main.ts quits hard while any is.
    expect(userFs.pendingCalls()).toBeGreaterThan(0);

    // With the real calls, the same folder reads at once.
    userFs.setUserFs(null);
    expect(await userFs.isDirectory(home)).toBe(true);
    expect(await userFs.exists(path.join(home, "missing"))).toBe(false);
    expect(await userFs.samePath(path.join(home, "work-demo", ".."), home)).toBe(true);
    // The disk says which names are one folder, not their letters (tracker #2803).
    const upper = path.join(home, "Same");
    const lower = path.join(home, "same");
    fs.mkdirSync(upper);
    const oneFolder = fs.existsSync(lower);
    if (!oneFolder) fs.mkdirSync(lower);
    expect(await userFs.sameFolders(lower, [upper, path.join(home, "gone"), "relative", 7])).toEqual(oneFolder ? [upper] : []);
    expect(await userFs.sameFolders(lower, [path.join(upper, "..", "same")])).toHaveLength(1);
    expect(await userFs.sameFolders(path.join(home, "gone"), [path.join(home, "gone")])).toEqual([]);
    fs.rmSync(home, { recursive: true, force: true });
  });
});

describe("a folder by its 8.3 short name (tracker #2561)", () => {
  // Windows only: the short alias is the volume's, so the disk is asked for it and nothing else can make one.
  it.skipIf(process.platform !== "win32")("is the same folder as its long name, and no other", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-short-")));
    try {
      const long = path.join(home, "Documents and Settings", "Ragon Folder");
      const other = path.join(home, "Documents and Settings", "Ragon Other");
      fs.mkdirSync(long, { recursive: true });
      fs.mkdirSync(other);
      const short = execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "(New-Object -ComObject Scripting.FileSystemObject).GetFolder($env:RAGON_PROBE).ShortPath"], {
        env: { ...process.env, RAGON_PROBE: long },
        encoding: "utf8",
      }).trim();
      // The folder two names apart from `long` is never this one, whatever the volume does with short names.
      expect(await userFs.sameFolders(long, [other])).toEqual([]);
      if (short.toLowerCase() === long.toLowerCase()) {
        // 8.3 names are switched off on this volume (fsutil 8dot3name query): there is no short name to follow, which is the other branch.
        console.warn(`8.3 short names are off on the volume of ${home}: the short-name branch was not run`);
        expect(await userFs.sameFolders(long, [long])).toEqual([long]);
        return;
      }
      expect(short).toContain("~");
      expect(await userFs.sameFolders(long, [short, other])).toEqual([short]);
      expect(await userFs.sameFolders(short, [long, other])).toEqual([long]);
      expect(await userFs.samePath(short, long)).toBe(true);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});
