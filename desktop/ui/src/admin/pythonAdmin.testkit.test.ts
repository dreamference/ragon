// Choice of Python for the real Admin runner UI tests: skips without one, except under
// RAGON_REQUIRE_REAL=1 (release-build.yml), where a missing or unusable Python fails the run.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { findPython, pythonCandidates, removeFolder, runnerEnv, stopChild } from "./pythonAdmin.testkit";

let root = "";

function script(folder: string, name: string, code: number): string {
  const dir = path.join(root, folder);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, name);
  fs.writeFileSync(file, `#!/bin/sh\nexit ${code}\n`);
  fs.chmodSync(file, 0o755);
  return file;
}

beforeAll(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "python-admin-"));
});
afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

// No second try: the cases share one folder, and a second one would find the .venv that the first made.
describe("findPython", { retry: 0 }, () => {
  it("returns undefined when absent unless RAGON_REQUIRE_REAL=1 demands a failure", () => {
    const empty = path.join(root, "empty");
    fs.mkdirSync(empty, { recursive: true });
    expect(findPython({ PATH: empty }, empty)).toBeUndefined();
    expect(() => findPython({ PATH: empty, RAGON_REQUIRE_REAL: "1" }, empty)).toThrow(/RAGON_REQUIRE_REAL=1/);
  });

  it.skipIf(process.platform === "win32")("takes a usable Python on PATH or .venv, and refuses an unusable RAGON_PYTHON without falling back", () => {
    const repo = path.join(root, "repo");
    const good = script("good-bin", "python3", 0);
    const bad = script("bad-bin", "python3", 1);
    expect(findPython({ PATH: path.dirname(good) }, repo)).toBe("python3");
    expect(findPython({ PATH: path.dirname(good), RAGON_PYTHON: bad }, repo)).toBeUndefined();
    expect(() => findPython({ PATH: path.dirname(good), RAGON_PYTHON: bad, RAGON_REQUIRE_REAL: "1" }, repo))
      .toThrow(/RAGON_REQUIRE_REAL=1/);
    const venvPython = script("repo/.venv/bin", "python", 0);
    expect(findPython({ PATH: path.dirname(bad) }, repo)).toBe(venvPython);
  });
});

// The search order and the Windows layout, with a probe that records what was tried: needs no
// executable stand-in, so it runs the same on Windows as on Linux and macOS.
describe("findPython order (#3777)", () => {
  const repo = path.join("work", "repo");
  const tried = (platform: NodeJS.Platform, usable: (name: string) => boolean, env: NodeJS.ProcessEnv = {}) => {
    const seen: string[] = [];
    const found = findPython(env, repo, (name) => { seen.push(name); return usable(name); }, platform);
    return { found, seen };
  };
  const posix = path.join(repo, ".venv", "bin", "python");
  const windows = path.join(repo, ".venv", "Scripts", "python.exe");

  it("tries the Windows venv python first on Windows, the POSIX one first elsewhere, then PATH", () => {
    expect(tried("win32", () => false).seen).toEqual([windows, posix, "python3", "python"]);
    expect(tried("linux", () => false).seen).toEqual([posix, windows, "python3", "python"]);
  });

  it("takes the Windows venv python when it is the usable one", () => {
    expect(tried("win32", (name) => name === windows).found).toBe(windows);
    expect(tried("win32", (name) => name === "python").seen).toEqual([windows, posix, "python3", "python"]);
  });

  it("tries only RAGON_PYTHON when it is named, and never falls back", () => {
    expect(pythonCandidates({ RAGON_PYTHON: " mine " }, repo, "win32")).toEqual(["mine"]);
    expect(tried("win32", (name) => name === "python3", { RAGON_PYTHON: "mine" })).toEqual({ found: undefined, seen: ["mine"] });
  });

  it("refuses a real, unusable interpreter on every platform (the node binary cannot import the runner)", () => {
    expect(findPython({ RAGON_PYTHON: process.execPath }, repo)).toBeUndefined();
    expect(() => findPython({ RAGON_PYTHON: process.execPath, RAGON_REQUIRE_REAL: "1" }, repo))
      .toThrow(/RAGON_REQUIRE_REAL=1/);
  });
});

describe("runnerEnv (#3779)", () => {
  const person = { PATH: "/bin", SystemRoot: "C:\\Windows", windir: "C:\\Windows", TEMP: "C:\\Users\\user\\Temp",
    RAGON_TOKEN: "secret", AWS_SECRET_ACCESS_KEY: "k", HOME: "/home/user" } as NodeJS.ProcessEnv;
  const home = path.join("scratch", "home");

  it("passes the few variables Windows needs, by name, and points TEMP at the scratch home", () => {
    const env = runnerEnv(person, home, "win32");
    expect(env.SystemRoot).toBe("C:\\Windows");
    expect(env.windir).toBe("C:\\Windows");
    expect(env.TEMP).toBe(home);
    expect(env.TMP).toBe(home);
    expect(env.HOME).toBe(home);
  });

  it("matches Windows names whatever their case", () => {
    expect(runnerEnv({ SYSTEMROOT: "C:\\W" } as NodeJS.ProcessEnv, home, "win32").SYSTEMROOT).toBe("C:\\W");
    const mixed = runnerEnv({ Path: "C:\\Python" } as NodeJS.ProcessEnv, home, "win32");
    expect(mixed.PATH).toBe("C:\\Python");
    expect(Object.keys(mixed).filter((key) => key.toLowerCase() === "path")).toEqual(["PATH"]);
    // Elsewhere `Path` is another variable.
    expect(runnerEnv({ Path: "/elsewhere" } as NodeJS.ProcessEnv, home, "linux").PATH).toBe("");
  });

  it("never lets the person's own setup through, on any platform", () => {
    for (const platform of ["win32", "linux"] as const) {
      const env = runnerEnv(person, home, platform);
      expect(Object.keys(env)).not.toContain("RAGON_TOKEN");
      expect(Object.keys(env)).not.toContain("AWS_SECRET_ACCESS_KEY");
      expect(env.HOME).toBe(home);
    }
    expect(Object.keys(runnerEnv(person, home, "linux"))).not.toContain("SystemRoot");
  });
});

describe("stopChild (#3779)", () => {
  const idle = (extra = "") => spawn(process.execPath, ["-e", `${extra}setInterval(() => {}, 1000)`], { stdio: "ignore" });
  const running = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };

  it("removes the folder only after the child has exited", async () => {
    const child = idle();
    await new Promise((resolve) => child.once("spawn", resolve));
    let aliveAtRemove: boolean | undefined;
    await stopChild(child, () => { aliveAtRemove = running(child.pid!); });
    expect(aliveAtRemove).toBe(false);
  });

  it("does not wait forever for a child that will not end: kills it hard after the limit, then removes", async () => {
    if (process.platform === "win32") return; // Windows kill() is always hard
    const child = idle('process.on("SIGTERM", () => {});');
    await new Promise((resolve) => child.once("spawn", resolve));
    await new Promise((resolve) => setTimeout(resolve, 300)); // let the handler install
    let removed = false;
    const started = Date.now();
    await stopChild(child, () => { removed = true; }, 400);
    expect(removed).toBe(true);
    expect(Date.now() - started).toBeLessThan(4000);
  });

  it("removes at once for a child that has already exited", async () => {
    const child = spawn(process.execPath, ["-e", "0"], { stdio: "ignore" });
    await new Promise((resolve) => child.once("exit", resolve));
    let removed = false;
    await stopChild(child, () => { removed = true; });
    expect(removed).toBe(true);
  });
});

describe("removeFolder", () => {
  it("waits for a program that still works in the folder", async () => {
    const folder = fs.mkdtempSync(path.join(root, "held-"));
    const child = spawn(process.execPath, ["-e", "console.log(1); setTimeout(() => {}, 3000)"], { cwd: folder, stdio: ["ignore", "pipe", "ignore"] });
    await new Promise((resolve) => child.stdout!.once("data", resolve));
    await removeFolder(folder);
    expect(fs.existsSync(folder)).toBe(false);
  }, 15_000);
});
