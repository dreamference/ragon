import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { ChildProcess, encodeLine, parseLine, restartDelay } from "../../../desktop/shared/server";
import { APP_SERVER_ARGS, RELEASE_PAGE, childEnvironment, findRagon, installLocations, notInstalled } from "./node";

const files = (...present: string[]) => (candidate: string) => present.includes(candidate);

describe("the binary finder (T3, spec 3.2)", () => {
  it("1: the setting wins over PATH and the install places", () => {
    const found = findRagon({ setting: "/opt/r/ragon", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/opt/r/ragon", "/usr/bin/ragon") });
    expect(found).toEqual({ path: "/opt/r/ragon", via: "setting" });
  });
  it("a setting naming no file is not silently replaced by another binary", () => {
    expect(findRagon({ setting: "/nope", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/usr/bin/ragon") })).toBeNull();
    expect(notInstalled("/nope").message).toContain("/nope");
  });
  it("2: PATH of the host, absolute entries only", () => {
    const found = findRagon({ env: { PATH: ":rel/bin:/usr/local/bin:/usr/bin" }, platform: "linux", home: "/h", isFile: files("rel/bin/ragon", "/usr/bin/ragon") });
    expect(found).toEqual({ path: "/usr/bin/ragon", via: "path" });
  });
  it("3: the install places, per platform", () => {
    expect(findRagon({ env: { PATH: "" }, platform: "linux", home: "/h", isFile: files("/h/.local/bin/ragon") })).toEqual({ path: "/h/.local/bin/ragon", via: "install" });
    expect(installLocations("darwin", {}, "/h")).toContain("/Applications/Ragon.app/Contents/Resources/ragon");
    const win = findRagon({ env: { Path: "C:\\x", LOCALAPPDATA: "C:\\Users\\u\\AppData\\Local" }, platform: "win32", isFile: files("C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe") });
    expect(win?.via).toBe("install");
  });
  it("Windows looks for ragon.exe on PATH", () => {
    expect(findRagon({ env: { Path: "C:\\tools" }, platform: "win32", isFile: files("C:\\tools\\ragon.exe") })).toEqual({ path: "C:\\tools\\ragon.exe", via: "path" });
  });
  it("4: nothing found offers the install command and the release page only", () => {
    expect(findRagon({ env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files() })).toBeNull();
    const help = notInstalled();
    expect(help.message).toBe("Ragon is not installed on this machine");
    expect(help.link).toBe(RELEASE_PAGE);
  });
});

describe("the child", () => {
  it("runs the desktop app's command and environment", () => {
    expect(APP_SERVER_ARGS).toEqual(["-c", "features.code_mode_host=true", "app-server"]);
    expect(childEnvironment({ A: "1" })).toEqual({ A: "1", LOG_FORMAT: "json", RUST_LOG: "warn" });
    expect(childEnvironment({ RUST_LOG: "debug" }).RUST_LOG).toBe("debug");
  });
  it("frames JSON lines", () => {
    expect(encodeLine({ a: 1 })).toBe('{"a":1}\n');
    expect(parseLine('{"a":1}')).toEqual({ a: 1 });
    expect(parseLine("not json")).toBeNull();
  });
  it("backs off by doubling, capped", () => {
    const policy = { max: 5, delayMs: 100, maxDelayMs: 350 };
    expect([1, 2, 3, 4].map((n) => restartDelay(policy, n))).toEqual([100, 200, 350, 350]);
  });
  const script = (body: string) => ({ file: process.execPath, args: ["-e", body] });
  const waitFor = async (check: () => boolean) => {
    for (let i = 0; i < 200 && !check(); i++) await new Promise((r) => setTimeout(r, 20));
    expect(check()).toBe(true);
  };

  it("echoes lines both ways and splits a stream into whole lines", async () => {
    const lines: string[] = [];
    const errs: string[] = [];
    const proc = new ChildProcess(
      script(`process.stderr.write("hello\\n"); process.stdout.write('{"a":'); setTimeout(()=>process.stdout.write('1}\\n\\n{"b":2}\\n'),30); process.stdin.on("data",d=>process.stdout.write(d)); setTimeout(()=>{},3000)`),
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: () => undefined },
    );
    proc.start();
    await waitFor(() => lines.length >= 2);
    expect(lines.slice(0, 2)).toEqual(['{"a":1}', '{"b":2}']);
    expect(errs).toContain("hello");
    expect(proc.write({ c: 3 })).toBe(true);
    await waitFor(() => lines.includes('{"c":3}'));
    proc.stop();
    expect(proc.write({ d: 4 })).toBe(false);
  });

  it("reports a missing binary on stderr and as an exit", async () => {
    const errs: string[] = [];
    const exits: Array<number | null> = [];
    const proc = new ChildProcess({ file: "/nonexistent/ragon", args: [] }, { line: () => undefined, stderr: (l) => errs.push(l), exit: (c) => exits.push(c) });
    proc.start();
    await waitFor(() => exits.length === 1);
    expect(errs[0]).toContain("could not start /nonexistent/ragon");
    expect(proc.running).toBe(false);
  });

  it("restarts after an unexpected exit, up to the limit, and not after stop", async () => {
    const exits: Array<number | null> = [];
    const restarts: number[] = [];
    const proc = new ChildProcess(script("process.exit(3)"), { line: () => undefined, stderr: () => undefined, exit: (c) => exits.push(c), restarting: (n) => restarts.push(n) }, { restart: { max: 2, delayMs: 10, stableMs: 60_000 } });
    proc.start();
    await waitFor(() => exits.length === 3);
    await new Promise((r) => setTimeout(r, 100));
    expect(exits).toEqual([3, 3, 3]);
    expect(restarts).toEqual([1, 2]);
    expect(proc.running).toBe(false);
  });

  it("stop cancels a pending restart", async () => {
    const exits: Array<number | null> = [];
    const proc = new ChildProcess(script("process.exit(1)"), { line: () => undefined, stderr: () => undefined, exit: (c) => exits.push(c) }, { restart: { max: 3, delayMs: 200 } });
    proc.start();
    await waitFor(() => exits.length === 1);
    proc.stop();
    await new Promise((r) => setTimeout(r, 350));
    expect(exits).toHaveLength(1);
    expect(proc.running).toBe(false);
  });
});

describe("the ragon.executable setting (spec 3.2)", () => {
  it("is machine scoped, so a workspace cannot name the program that runs", () => {
    const pkg = JSON.parse(readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
    expect(pkg.contributes.configuration.properties["ragon.executable"].scope).toBe("machine");
  });
  it("a set setting that names no file ends the search without falling through", () => {
    const found = findRagon({ setting: "/gone/ragon", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/usr/bin/ragon") });
    expect(found).toBeNull();
  });
});
