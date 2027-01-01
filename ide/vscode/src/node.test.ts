import { execFileSync, spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { randomUUID } from "node:crypto";
import { EventEmitter, once } from "node:events";
import fs, { readFileSync } from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { runInNewContext } from "node:vm";
import { describe, expect, it } from "vitest";

import { shellFixtureDirectory, shellStandIn } from "../../../desktop/electron/src/test-ragon";
import { HOLDER_MS } from "../../../desktop/shared/leader";
import { ChildProcess, encodeLine, parseLine, restartDelay, type ChildEvents } from "../../../desktop/shared/server";
import {
  APP_SERVER_ARGS,
  AppServer,
  HOST_ID_PREFIX,
  INSTALL_COMMAND,
  RELEASE_PAGE,
  WINDOWS_INSTALL_COMMAND,
  appServer,
  childEnvironment,
  findRagon,
  installLocations,
  notInstalled,
} from "./node";
import { MAX_PENDING, STATE_LIMIT } from "./policy";
import { STRINGS, stringsFor } from "./strings";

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
  it("reads paths by the rules of the platform it is given, whatever it runs on (#4179)", () => {
    const asked: string[] = [];
    const none = (candidate: string) => { asked.push(candidate); return false; };
    // A backslash is a letter of a name here, and the drive is nobody's.
    findRagon({ env: { PATH: "/opt/a\\b:C:\\tools:\\tools" }, platform: "linux", home: "/h", isFile: none });
    expect(asked).toEqual(["/opt/a\\b/ragon", "/h/.local/bin/ragon"]);
    asked.length = 0;
    findRagon({ env: { PATH: "/usr/bin" }, platform: "darwin", home: "/h", isFile: none });
    expect(asked).toEqual(["/usr/bin/ragon", "/h/.local/bin/ragon", "/Applications/Ragon.app/Contents/Resources/ragon", "/h/Applications/Ragon.app/Contents/Resources/ragon"]);
    asked.length = 0;
    findRagon({ env: { Path: "rel;C:x;D:\\a b;\\\\srv\\share", LOCALAPPDATA: "E:\\local" }, platform: "win32", isFile: none });
    expect(asked).toEqual(["D:\\a b\\ragon.exe", "\\\\srv\\share\\ragon.exe", "E:\\local\\Programs\\Ragon\\bin\\ragon.exe"]);
    // A path without a drive is refused, also where there are drives (#4181).
    asked.length = 0;
    expect(findRagon({ setting: "\\tools\\ragon.exe", env: {}, platform: "win32", isFile: none })).toBeNull();
    expect(findRagon({ env: { Path: "\\tools" }, platform: "win32", isFile: none })).toBeNull();
    expect(asked).toEqual([]);
  });
  it("4: nothing found offers the install command and the release page only", () => {
    expect(findRagon({ env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files() })).toBeNull();
    const posix = notInstalled(undefined, "linux");
    expect(posix.message).toBe("Ragon is not installed on this machine");
    expect(posix.command).toBe(INSTALL_COMMAND);
    expect(posix.command).not.toMatch(/https?:\/\//i);
    expect(posix.link).toBe(RELEASE_PAGE);
    const win = notInstalled(undefined, "win32");
    expect(win.command).toBe(WINDOWS_INSTALL_COMMAND);
    expect(win.command).not.toMatch(/https?:\/\//i);
    expect(win.link).toBe(RELEASE_PAGE);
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

  // Node's own `shell: true` takes ComSpec as it stands, from the folder the child runs in.
    it("starts a .cmd through the system's shell, whatever ComSpec says", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-shell-"));
    const lines: string[] = [];
    const errs: string[] = [];
    const shell = shellStandIn(shellFixtureDirectory(dir), "ragon", "console.log('{\"a\":1}'); setTimeout(() => {}, 3000);\n");
    const proc = appServer({ path: shell.script, via: "setting" }, { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: () => undefined }, { restart: null, env: shell.env });
    try {
      shell.within(() => proc.start());
      await expect.poll(() => lines.length + errs.length, { timeout: 15_000 }).toBeGreaterThan(0);
      expect([lines, errs]).toEqual([['{"a":1}'], []]);
    } finally {
      proc.stop();
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  }, 20_000);

  it("reports a program its launcher refuses as a missing one, and starts it once it is back", async () => {
    const [errs, exits, lines] = [[] as string[], [] as Array<number | null>, [] as string[]];
    let there = false;
    const launcher = (file: string, args: string[]) => {
      if (!there) throw Object.assign(new Error(`spawn ${file} ENOENT`), { code: "ENOENT" });
      return { file, args, shell: false };
    };
    const proc = new ChildProcess(script("console.log(1); setTimeout(() => {}, 3000)"), { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: (c) => { exits.push(c); there = true; } }, { launcher, restart: { max: 2, delayMs: 10 } });
    try {
      proc.start();
      expect(exits).toEqual([]);
      await waitFor(() => lines.length === 1);
      expect(exits).toEqual([null]);
      expect(errs).toEqual([`could not start ${process.execPath}: spawn ${process.execPath} ENOENT`]);
      // Stopped before it is said: nothing is.
      proc.stop();
      there = false;
      errs.length = 0;
      proc.start();
      proc.stop();
      await new Promise((r) => setTimeout(r, 50));
      expect([errs, proc.running]).toEqual([[], false]);
    } finally {
      proc.stop();
    }
  });

  it("counts a program that went missing against the limit, however long the last one had run", async () => {
    const restarts: number[] = [];
    let [clock, starts] = [0, 0];
    const launcher = (file: string, args: string[]) => {
      if (++starts > 1) throw new Error(`spawn ${file} ENOENT`);
      return { file, args, shell: false };
    };
    const proc = new ChildProcess(script("process.exit(3)"), { line: () => undefined, stderr: () => undefined, exit: () => { if (starts === 1) clock = 3_600_000; }, restarting: (n) => restarts.push(n) }, { launcher, now: () => clock, restart: { max: 2, delayMs: 5 } });
    proc.start();
    await waitFor(() => restarts.length >= 2);
    await new Promise((r) => setTimeout(r, 100));
    expect([restarts, starts]).toEqual([[1, 2], 3]);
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

  // On Windows each of the three starts goes through the holder, which was measured at 2.1 s: their sum is no fault.
  const threeStarts = process.platform === "win32" ? 3 * HOLDER_MS : 4_000;
  it("restarts after an unexpected exit, up to the limit, and not after stop", async () => {
    const exits: Array<number | null> = [];
    const restarts: number[] = [];
    const proc = new ChildProcess(script("process.exit(3)"), { line: () => undefined, stderr: () => undefined, exit: (c) => exits.push(c), restarting: (n) => restarts.push(n) }, { restart: { max: 2, delayMs: 10, stableMs: 60_000 } });
    proc.start();
    for (const until = Date.now() + threeStarts; Date.now() < until && exits.length < 3; ) await new Promise((r) => setTimeout(r, 20));
    await new Promise((r) => setTimeout(r, 100));
    expect(exits).toEqual([3, 3, 3]);
    expect(restarts).toEqual([1, 2]);
    expect(proc.running).toBe(false);
  }, threeStarts + 1_000);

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

  function fakeChild() {
    const emitter = new EventEmitter();
    const stdin = new PassThrough();
    const stdout = new PassThrough();
    const stderr = new PassThrough();
    return Object.assign(emitter, {
      pid: 4242,
      stdin,
      stdout,
      stderr,
      kill: () => true,
    }) as unknown as ChildProcessWithoutNullStreams & {
      stdin: PassThrough;
      stdout: PassThrough;
      stderr: PassThrough;
    };
  }

  it("delivers trailing stdout and stderr lines flushed after exit before stdio close", async () => {
    const fake = fakeChild();
    const lines: string[] = [];
    const errs: string[] = [];
    const exits: Array<number | null> = [];
    const proc = new ChildProcess(
      { file: "/bin/ragon", args: [] },
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: (c) => exits.push(c) },
      { spawn: (() => fake) as unknown as typeof import("node:child_process").spawn },
    );
    proc.start();
    // Process exit fires before the OS pipe buffers flush and close.
    fake.emit("exit", 1, null);
    expect(exits).toEqual([1]);
    expect(proc.running).toBe(false);
    expect(lines).toEqual([]);
    expect(errs).toEqual([]);

    fake.stdout.write('{"jsonrpc":"2.0","method":"last"}\n{"jsonrpc":"2.0","method":"eof"}');
    fake.stdout.end();
    fake.stderr.write("fatal: model gate unreachable\n");
    fake.stderr.end();
    fake.emit("close", 1, null);

    await waitFor(() => lines.length === 2 && errs.length === 1);
    expect(lines).toEqual(['{"jsonrpc":"2.0","method":"last"}', '{"jsonrpc":"2.0","method":"eof"}']);
    expect(errs).toEqual(["fatal: model gate unreachable"]);
  });

  it("ignores late stdout and stderr lines from a stopped or superseded child", async () => {
    const spawned = [fakeChild(), fakeChild(), fakeChild()];
    let index = 0;
    const lines: string[] = [];
    const errs: string[] = [];
    const proc = new ChildProcess(
      { file: "/bin/ragon", args: [] },
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: () => undefined },
      { spawn: (() => spawned[index++]) as unknown as typeof import("node:child_process").spawn },
    );

    // Stopped child: late buffered lines after stop() are dropped.
    proc.start();
    proc.stop();
    spawned[0].stdout.write('{"stale":"stopped"}\n');
    spawned[0].stdout.end();
    spawned[0].stderr.write("stopped-err\n");
    spawned[0].stderr.end();
    await new Promise((r) => setTimeout(r, 30));
    expect(lines).toEqual([]);
    expect(errs).toEqual([]);

    // Superseded child: once a new spawn starts, late lines from the previous child are dropped.
    proc.start();
    spawned[1].emit("exit", 1, null);
    proc.start();
    spawned[1].stdout.write('{"stale":"superseded"}\n');
    spawned[1].stdout.end();
    spawned[1].stderr.write("superseded-err\n");
    spawned[1].stderr.end();
    spawned[2].stdout.write('{"live":true}\n');
    spawned[2].stderr.write("live-err\n");
    await waitFor(() => lines.length === 1 && errs.length === 1);
    expect(lines).toEqual(['{"live":true}']);
    expect(errs).toEqual(["live-err"]);
    proc.stop();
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
    expect(notInstalled("/gone/ragon", "linux").message).toBe(`${STRINGS.executableNotRunnable}: /gone/ragon`);
  });
  it("rejects relative and ~/... paths without probing cwd or falling through (I2-f2)", () => {
    for (const bad of ["ragon", "./ragon", "../bin/ragon", "bin/ragon", "~/ragon", "~/.local/bin/ragon"]) {
      const probed: string[] = [];
      const found = findRagon({
        setting: bad,
        env: { PATH: "/usr/bin" },
        platform: "linux",
        home: "/h",
        isFile: (candidate) => {
          probed.push(candidate);
          return true;
        },
      });
      expect(found, bad).toBeNull();
      expect(probed, bad).toEqual([]);
      const help = notInstalled(bad, "linux");
      expect(help.message).toBe(`${STRINGS.executableMustBeAbsolute}: ${bad}`);
    }
  });
  it("rejects relative and ~/... paths on Windows while accepting drive and UNC paths (I2-f2)", () => {
    for (const bad of ["ragon.exe", ".\\ragon.exe", "..\\ragon.exe", "bin\\ragon.exe", "C:ragon.exe", "~\\ragon.exe", "~/ragon.exe"]) {
      const probed: string[] = [];
      const found = findRagon({
        setting: bad,
        env: { Path: "C:\\tools" },
        platform: "win32",
        isFile: (candidate) => {
          probed.push(candidate);
          return true;
        },
      });
      expect(found, bad).toBeNull();
      expect(probed, bad).toEqual([]);
      expect(notInstalled(bad, "win32").message).toBe(`${STRINGS.executableMustBeAbsolute}: ${bad}`);
    }
    expect(findRagon({ setting: "C:\\Tools\\ragon.exe", platform: "win32", isFile: files("C:\\Tools\\ragon.exe") })).toEqual({
      path: "C:\\Tools\\ragon.exe",
      via: "setting",
    });
    expect(findRagon({ setting: "\\\\srv\\share\\ragon.exe", platform: "win32", isFile: files("\\\\srv\\share\\ragon.exe") })).toEqual({
      path: "\\\\srv\\share\\ragon.exe",
      via: "setting",
    });
  });
  it("starts the file named with its drive, and takes no name without one, on Windows (#4181)", () => {
    const isFile = files("D:\\r\\ragon.exe", "D:\\r\\ragon", "\\r\\ragon.exe", "\\r\\ragon");
    const find = (input: Parameters<typeof findRagon>[0], from: string) => findRagon({ env: {}, platform: "win32", from, isFile, ...input })?.path ?? null;
    const inputs = (folder: string) => [{ setting: `${folder}\\ragon.exe` }, { env: { Path: folder } }, { env: { RAGON_INSTALL_DIR: folder } }];
    for (const from of ["D:\\work", "\\work"]) {
      for (const input of inputs("D:\\r")) expect(find(input, from), JSON.stringify(input)).toBe("D:\\r\\ragon.exe");
      for (const input of inputs("\\r")) expect(find(input, from), JSON.stringify(input)).toBeNull();
    }
  });
  it("is that file or none, whatever lies beside it", () => {
    for (const setting of ["C:\\r\\ragon.run", "C:\\r\\ragon", "C:\\r\\ragon.exe", "C:\\r\\ragon.cmd"]) {
      expect(findRagon({ setting, env: { Path: "C:\\r" }, platform: "win32", isFile: files(`${setting}.exe`, `${setting}.com`) }), setting).toBeNull();
    }
    expect(findRagon({ setting: "C:\\r\\ragon.run", platform: "win32", isFile: files("C:\\r\\ragon.run") })?.path).toBe("C:\\r\\ragon.run");
  });
  it("never produces relative install locations when HOME or Windows install vars are empty or relative", () => {
    expect(installLocations("linux", {}, "")).toEqual([]);
    expect(installLocations("linux", {}, "rel/home")).toEqual([]);
    expect(installLocations("darwin", {}, "")).toEqual(["/Applications/Ragon.app/Contents/Resources/ragon"]);
    expect(installLocations("win32", { LOCALAPPDATA: "rel\\AppData", RAGON_INSTALL_DIR: ".\\bin" }, "")).toEqual([]);
  });
});

describe("POSIX executable check on candidate binaries (I2-f1)", () => {
  it.skipIf(process.platform === "win32")(
    "skips a directory or non-executable file early on PATH and picks a later executable binary",
    () => {
      const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-node-xok-"));
      try {
        const dirEntry = path.join(root, "dir-entry");
        const nonExecDir = path.join(root, "nonexec");
        const execDir = path.join(root, "exec");
        const home = path.join(root, "home");
        fs.mkdirSync(path.join(dirEntry, "ragon"), { recursive: true, mode: 0o755 });
        fs.mkdirSync(nonExecDir, { recursive: true });
        fs.mkdirSync(execDir, { recursive: true });
        fs.mkdirSync(path.join(home, ".local", "bin"), { recursive: true });

        const nonExecBin = path.join(nonExecDir, "ragon");
        const execBin = path.join(execDir, "ragon");
        fs.writeFileSync(nonExecBin, "#!/bin/sh\nexit 0\n", { mode: 0o644 });
        fs.chmodSync(nonExecBin, 0o644);
        fs.writeFileSync(execBin, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
        fs.chmodSync(execBin, 0o755);

        expect(findRagon({ env: { PATH: `${dirEntry}:${nonExecDir}:${execDir}` }, home })).toEqual({
          path: execBin,
          via: "path",
        });

        // Falls through a non-executable PATH entry to a symlinked install location too.
        const linkBin = path.join(home, ".local", "bin", "ragon");
        fs.symlinkSync(execBin, linkBin);
        expect(findRagon({ env: { PATH: `${dirEntry}:${nonExecDir}` }, home })).toEqual({
          path: linkBin,
          via: "install",
        });

        // An explicit ragon.executable naming a non-executable file is refused without falling through.
        expect(findRagon({ setting: nonExecBin, env: { PATH: execDir }, home })).toBeNull();
        expect(findRagon({ setting: execBin, env: { PATH: "" }, home })).toEqual({
          path: execBin,
          via: "setting",
        });

        // Even a real executable file is refused when passed as a path relative to process.cwd().
        const relExec = path.relative(process.cwd(), execBin);
        expect(path.isAbsolute(relExec)).toBe(false);
        expect(findRagon({ setting: relExec, env: { PATH: "" }, home })).toBeNull();

        // Windows checks isFile() without POSIX execute bits.
        const winFile = path.join(nonExecDir, "ragon.exe");
        fs.writeFileSync(winFile, "MZ", { mode: 0o644 });
        fs.chmodSync(winFile, 0o644);
        // `//tmp/x` is the same file here, and a full name by the rules of Windows too.
        const full = process.platform === "win32" ? winFile : `/${winFile}`;
        expect(findRagon({ setting: full, platform: "win32" })).toEqual({
          path: full,
          via: "setting",
        });
      } finally {
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
  );
});

describe("AppServer (Requester + PolicyFilter)", () => {
  // bug #4730: Windows keeps the account fixture's SQLite files locked until the child closes.
  it.fails("waits for the app-server child to close before fixture cleanup (#4730)", async () => {
    const proc = spawn(process.execPath, ["-e", "process.stdin.resume()"]);
    let closed = false;
    const close = new Promise<void>((resolve) => {
      proc.once("close", () => {
        closed = true;
        resolve();
      });
    });
    const server = new AppServer(
      { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
      {
        spawn: (found, events) => new ChildProcess({ file: found.path, args: [] }, events, { spawn: () => proc }),
      },
    );
    try {
      server.start({ path: process.execPath, via: "setting" });
      await once(proc, "spawn");
      await server.stop();
      expect(closed, "the app-server child must be closed before its fixture is removed").toBe(true);
    } finally {
      if (!proc.killed) proc.kill();
      await close;
    }
  });

  function fakeSpawn(pid?: number) {
    const written: unknown[] = [];
    let eventsRef: ChildEvents | null = null;
    let isRunning = false;
    let stoppedCount = 0;
    const spawn = (_found: { path: string; via: "setting" | "path" | "install" }, events: typeof eventsRef) => {
      eventsRef = events;
      return {
        get running() {
          return isRunning;
        },
        start() {
          isRunning = true;
          if (pid !== undefined) eventsRef?.started?.(pid);
        },
        write(message: unknown) {
          if (!isRunning) return false;
          written.push(message);
          return true;
        },
        stop() {
          if (!isRunning) return;
          isRunning = false;
          stoppedCount += 1;
          eventsRef?.exit(null);
        },
      };
    };
    return {
      spawn,
      written,
      stopped: () => stoppedCount,
      emitLine: (obj: unknown) => eventsRef?.line(typeof obj === "string" ? obj : JSON.stringify(obj)),
      emitExit: (code: number | null) => {
        isRunning = false;
        eventsRef?.exit(code);
      },
    };
  }

  /** A started server over the stand-in child, and what it reported. */
  function started(options: Record<string, unknown> = {}) {
    const errors: string[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      { message: () => undefined, protocolError: (l) => errors.push(l), stderr: () => undefined, exit: () => undefined },
      { spawn: child.spawn as never, env: { CODEX_HOME: "/tmp/no-home" }, ...options },
    );
    server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
    return { server, child, errors };
  }

  it("a running turn keeps the night busy marker (#6072)", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-busy-"));
    const pid = 12345;
    const marker = path.join(home, "night", "busy", String(pid));
    const child = fakeSpawn(pid);
    const server = new AppServer(
      { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
      { spawn: child.spawn, env: { CODEX_HOME: home } },
    );
    try {
      server.start({ path: "/fixture/ragon", via: "setting" });
      expect(fs.existsSync(marker)).toBe(false);
      child.emitLine({ method: "turn/started", params: { threadId: "work", turn: { id: "turn" } } });
      expect(fs.existsSync(marker)).toBe(true);
      expect(JSON.parse(fs.readFileSync(marker, "utf8"))).toEqual({ threads: ["work"] });
      child.emitLine({ method: "turn/completed", params: { threadId: "work", turn: { id: "turn" } } });
      expect(fs.existsSync(marker)).toBe(false);
      child.emitLine({ method: "turn/started", params: { threadId: "work", turn: { id: "second" } } });
      expect(fs.existsSync(marker)).toBe(true);
      child.emitExit(1);
      expect(fs.existsSync(marker)).toBe(false);
    } finally {
      server.stop();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("ends the session when the child passes a state limit, not on another unreadable line", () => {
    const { server, child, errors } = started();
    child.emitLine(STATE_LIMIT);
    expect(errors).toEqual([STATE_LIMIT]);
    expect(server.running).toBe(true);
    for (let i = 0; i <= MAX_PENDING; i++) child.emitLine({ id: i, method: "item/tool/call", params: {} });
    expect(errors.at(-1)).toBe(STATE_LIMIT);
    expect(server.running).toBe(false);
  });

  it("refuses a host request beyond 256 unanswered ones", async () => {
    const { server, child } = started();
    const waiting = Array.from({ length: 256 }, () => server.request("account/logout", undefined).catch(() => undefined));
    await expect(server.request("account/logout", undefined)).rejects.toThrow("too many pending requests");
    expect(child.written).toHaveLength(256);
    server.stop();
    await Promise.all(waiting);
  });

  it("does not hand a message to a child that replaced the one it was checked for", async () => {
    let release: (on: boolean) => void = () => undefined;
    const { server, child } = started({ airgappedOn: () => new Promise<boolean>((resolve) => (release = resolve)) });
    const sending = server.send({ id: 1, method: "thread/start", params: {} });
    server.stop();
    server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
    release(false);
    await expect(sending).rejects.toThrow("the session changed");
    expect(child.written).toEqual([]);
  });

  it("does not deliver a checked send across an automatic child restart", async () => {
    const procs = [0, 1].map(() => Object.assign(new EventEmitter(), {
      stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(), kill: () => true,
    }));
    const replacementWrites: Buffer[] = [];
    procs[1]!.stdin.on("data", (chunk: Buffer) => replacementWrites.push(chunk));
    let spawned = 0;
    let didRestart!: () => void;
    const restarted = new Promise<void>((resolve) => { didRestart = resolve; });
    let checked!: (enabled: boolean) => void;
    const waiting = new Promise<boolean>((resolve) => { checked = resolve; });
    const server = new AppServer(
      { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
      {
        airgappedOn: () => waiting,
        spawn: (found, events) => new ChildProcess({ file: found.path, args: [] }, events, {
          restart: { max: 1, delayMs: 1 },
          spawn: (() => {
            const proc = procs[spawned++]!;
            if (spawned === 2) didRestart();
            return proc;
          }) as unknown as typeof import("node:child_process").spawn,
        }),
      },
    );
    try {
      server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
      const sending = server.send({ id: 1, method: "thread/start", params: {} });
      procs[0]!.emit("exit", 1, null);
      await restarted;
      checked(false);
      await expect(sending).rejects.toThrow("the session changed");
      expect(replacementWrites).toEqual([]);
    } finally {
      server.stop();
      for (const proc of procs) {
        proc.stdout.end();
        proc.stderr.end();
      }
    }
  });

  describe("an answer that allows a host while airgapped is on", () => {
    interface HostCase { name: string; method?: string; answer: { decision: unknown }; allows: boolean }
    const { hosts } = JSON.parse(readFileSync(new URL("../../../ragon-rs/web/vectors/approval-answers.json", import.meta.url), "utf8")) as { hosts: HostCase[] };
    const rule = hosts.find(({ allows, method }) => allows && !method)!.answer;
    const params = (method?: string) => method
      ? { conversationId: "t1", callId: "c1", approvalId: null, command: ["curl"], cwd: "/work", reason: null, parsedCmd: [] }
      : { threadId: "t1", turnId: "u1", itemId: "c1", command: "curl", proposedExecpolicyAmendment: ["curl"], proposedNetworkPolicyAmendments: ["allow", "deny"].map((action) => ({ host: "example.com", action })) };
    /** A server with one command request that waits, and the answer its card gives. */
    const asked = (options: Record<string, unknown>, method?: string) => {
      const child = fakeSpawn();
      const shown: Record<string, unknown>[] = [];
      const server = new AppServer(
        { message: (m) => shown.push(m as Record<string, unknown>), protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
        { spawn: child.spawn as never, env: { CODEX_HOME: "/tmp/no-home" }, ...options },
      );
      server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
      child.emitLine({ method: "thread/started", params: { thread: { id: "t1", cwd: "/work" } } });
      child.emitLine({ id: 7, method: method ?? "item/commandExecution/requestApproval", params: params(method) });
      const { arrival, method: named, params: sent } = shown.at(-1)!;
      return { server, child, answer: (result: unknown) => ({ id: 7, result, seen: { arrival, method: named, params: sent, item: null } }) };
    };

    it.each(hosts)("$name", async ({ method, answer, allows }) => {
      const levels: unknown[][] = [];
      const { server, child, answer: say } = asked({ airgappedOn: async (...args: unknown[]) => (levels.push(args), true) }, method);
      const sending = server.send(say(answer));
      if (allows) {
        await expect(sending).rejects.toThrow(/airgapped/);
        expect(child.written).toEqual([]);
        // The level is the one of the request's own thread, in its own folder.
        expect(levels.map(([, thread, folder]) => [thread, folder])).toEqual([["t1", "/work"]]);
        await server.send({ id: 7, result: { decision: method ? { denied: { rejection: "no" } } : "decline" } });
        expect(child.written).toHaveLength(1);
      } else {
        await sending.catch((error: Error) => expect(error.message).not.toMatch(/airgapped/));
      }
    });

    it("is sent while airgapped is off, and refused when the level cannot be asked", async () => {
      const off = asked({ airgappedOn: async () => false });
      await off.server.send(off.answer(rule));
      expect(off.child.written).toEqual([{ id: 7, result: rule }]);
      const broken = asked({ airgappedOn: async () => { throw new Error("no level"); } });
      await expect(broken.server.send(broken.answer(rule))).rejects.toThrow("no level");
      expect(broken.child.written).toEqual([]);
    });

    it("is refused when the request was withdrawn while the level was asked", async () => {
      let release: (on: boolean) => void = () => undefined;
      const { server, child, answer } = asked({ airgappedOn: () => new Promise<boolean>((resolve) => (release = resolve)) });
      const sending = server.send(answer(rule));
      child.emitLine({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } });
      release(false);
      await expect(sending).rejects.toThrow();
      expect(child.written).toEqual([]);
    });
  });

  it.skipIf(process.platform === "win32")("counts a workspace folder that is gone as airgapped on", async () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-gone-"));
    try {
      const ragon = path.join(root, "ragon");
      fs.writeFileSync(ragon, '#!/bin/sh\necho \'{"level":"off","source":"test"}\'\n', { mode: 0o755 });
      const sent = async (cwd: string) => {
        const child = fakeSpawn();
        const server = new AppServer(
          { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
          { spawn: child.spawn as never, env: { CODEX_HOME: root }, cwd },
        );
        server.start({ path: ragon, via: "path" });
        await server.send({ id: 1, method: "thread/start", params: {} });
        server.stop();
        return JSON.stringify(child.written[0]);
      };
      const present = await sent(root);
      expect(await sent(path.join(root, "gone"))).not.toBe(present);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("correlates host requests without delivering their answers to the panel, and rejects when stopped", async () => {
    const delivered: unknown[] = [];
    const exits: (number | null)[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: () => undefined,
        exit: (c) => exits.push(c),
      },
      { spawn: child.spawn as never, env: { HOME: "/tmp/no-home" } },
    );

    await expect(server.request("account/logout", undefined)).rejects.toThrow("not running");

    expect(server.start({ path: "/opt/ragon/bin/ragon", via: "setting" }).started).toBe(true);
    expect(server.start({ path: "/opt/ragon/bin/ragon", via: "setting" }).started).toBe(false);

    const pending = server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" });
    expect(child.written).toHaveLength(1);
    const sent = child.written[0] as { id: string; method: string; params: unknown };
    expect(sent.id.startsWith(HOST_ID_PREFIX)).toBe(true);
    expect(sent.method).toBe("account/ragon/signIn");

    // A server notification passes to the panel; the host request's own response stays inside AppServer.
    child.emitLine({ method: "account/updated", params: {} });
    child.emitLine({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } });
    expect(await pending).toEqual({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } });
    expect(delivered).toEqual([{ method: "account/updated", params: {} }]);

    // Reserved host request ids cannot be forged from the panel.
    await expect(server.send({ id: `${HOST_ID_PREFIX}1`, method: "thread/list", params: {} })).rejects.toThrow(
      "reserved",
    );

    // Unexpected child exit rejects in-flight host requests immediately.
    const doomed = server.request("account/logout", undefined);
    child.emitExit(1);
    await expect(doomed).rejects.toThrow("exited");
    expect(exits).toEqual([1]);

    server.stop();
    expect(server.running).toBe(false);
  });

  it("drops late host-owned replies after request() times out without delivering them to the webview (F1a)", async () => {
    const delivered: unknown[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: () => undefined,
        exit: () => undefined,
      },
      { spawn: child.spawn as never, env: { CODEX_HOME: "/tmp/no-home" }, requestTimeoutMs: 10 },
    );

    server.start({ path: "/opt/ragon/bin/ragon", via: "setting" });

    await expect(
      server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" }),
    ).rejects.toThrow("did not answer");
    await expect(server.request("account/logout", undefined)).rejects.toThrow("did not answer");

    const signInReq = child.written[0] as { id: string };
    const logoutReq = child.written[1] as { id: string };
    expect(signInReq.id.startsWith(HOST_ID_PREFIX)).toBe(true);
    expect(logoutReq.id.startsWith(HOST_ID_PREFIX)).toBe(true);

    // Late replies (both result and error) arrive after own entries timed out: neither reaches the webview.
    child.emitLine({ id: signInReq.id, result: { type: "ragon", username: "ada", role: "admin" } });
    child.emitLine({ id: logoutReq.id, error: { code: -32003, message: "accounts unreachable" } });
    expect(delivered).toHaveLength(0);

    server.stop();
  });

  it("drops post-exit flushed host-owned replies arriving before stdio close without delivering them to the webview (F1b)", async () => {
    const emitter = new EventEmitter();
    const stdin = new PassThrough();
    const stdout = new PassThrough();
    const stderr = new PassThrough();
    const fake = Object.assign(emitter, {
      pid: 4343,
      stdin,
      stdout,
      stderr,
      kill: () => true,
    }) as unknown as ChildProcessWithoutNullStreams & {
      stdin: PassThrough;
      stdout: PassThrough;
      stderr: PassThrough;
    };

    const stdinChunks: Buffer[] = [];
    stdin.on("data", (chunk: Buffer) => stdinChunks.push(chunk));

    const delivered: unknown[] = [];
    const stderrLines: string[] = [];
    const exits: (number | null)[] = [];
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: (l) => stderrLines.push(l),
        exit: (c) => exits.push(c),
      },
      {
        env: { CODEX_HOME: "/tmp/no-home" },
        restart: null,
        spawn: (found, events, opts) =>
          new ChildProcess({ file: found.path, args: [], env: opts.env }, events, {
            spawn: (() => fake) as unknown as typeof import("node:child_process").spawn,
          }),
      },
    );

    server.start({ path: "/opt/ragon/bin/ragon", via: "setting" });
    const inFlight = server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" });

    const sent = JSON.parse(Buffer.concat(stdinChunks).toString("utf8").trim()) as { id: string };
    expect(sent.id.startsWith(HOST_ID_PREFIX)).toBe(true);

    // Child exit fires first, clearing AppServer.own while ChildProcess's generation guard stays open until close.
    fake.emit("exit", 1, null);
    await expect(inFlight).rejects.toThrow("exited");
    expect(exits).toEqual([1]);

    // Trailing stdout reply flushes between exit and stdio close: dropped as host-owned, never delivered.
    fake.stdout.write(encodeLine({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } }));
    fake.stdout.end();
    fake.stderr.write("post-exit-flushed\n");
    fake.stderr.end();
    fake.emit("close", 1, null);

    for (let i = 0; i < 100 && stderrLines.length === 0; i++) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(stderrLines).toEqual(["post-exit-flushed"]);
    expect(delivered).toHaveLength(0);
  });
});

it("the finder's refusals follow the language handed to it", () => {
  expect(notInstalled(undefined, "linux", "de").message).toBe(stringsFor("de").notInstalled);
  expect(notInstalled("rel/ragon", "linux", "de").message).toBe(`${stringsFor("de").executableMustBeAbsolute}: rel/ragon`);
  expect(notInstalled("/gone/ragon", "linux", "de").message).toBe(`${stringsFor("de").executableNotRunnable}: /gone/ragon`);
  expect(stringsFor("de").executableNotRunnable).not.toBe(STRINGS.executableNotRunnable);
});

const REAL_RAGON = (process.env.RAGON_REAL_BIN ?? process.env.RAGON_BIN ?? "").trim();
const REAL_GATE = process.env.RAGON_RELEASE_GATE === "1";
const realDescribe = REAL_RAGON !== "" || REAL_GATE ? describe : describe.skip;

function freeLoopbackPort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

async function waitHttp200(url: string, timeoutMs = 15_000): Promise<void> {
  const stop = Date.now() + timeoutMs;
  while (Date.now() < stop) {
    const ok = await new Promise<boolean>((resolve) => {
      const req = http.get(url, (res) => {
        res.resume();
        resolve(res.statusCode === 200);
      });
      req.on("error", () => resolve(false));
      req.setTimeout(1_000, () => {
        req.destroy();
        resolve(false);
      });
    });
    if (ok) return;
    await new Promise((r) => setTimeout(r, 40));
  }
  throw new Error(`stub model server did not answer 200 at ${url}`);
}

function makeScratchEnv(root: string, vllmUrl: string): {
  workspace: string;
  codexHome: string;
  env: NodeJS.ProcessEnv;
} {
  const userHome = path.join(root, "user-home");
  const codexHome = path.join(root, "codex-home");
  const workspace = path.join(root, "workspace");
  const runtimeDir = path.join(root, "runtime");
  fs.mkdirSync(path.join(userHome, ".config"), { recursive: true });
  fs.mkdirSync(path.join(userHome, ".local", "share"), { recursive: true });
  fs.mkdirSync(codexHome, { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });
  fs.mkdirSync(runtimeDir, { recursive: true, mode: 0o700 });
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: userHome,
    USERPROFILE: userHome,
    CODEX_HOME: codexHome,
    XDG_CONFIG_HOME: path.join(userHome, ".config"),
    XDG_DATA_HOME: path.join(userHome, ".local", "share"),
    XDG_RUNTIME_DIR: runtimeDir,
    DREAMFERENCE_VLLM_HOST: vllmUrl,
    RAGON_API_KEY: "sk-ragon-fixture",
  };
  delete env.DREAMFERENCE_RAGON_AIRGAPPED;
  delete env.DREAMFERENCE_CONFIG_PATH;
  return { workspace, codexHome, env };
}

realDescribe("real ragon app-server + CI mock model through extension host (tracker #152 / b-ide-02)", () => {
  const repoRoot = path.resolve(__dirname, "../../..");
  const stubScript = path.join(repoRoot, ".github", "scripts", "stub_model_server.py");
  const preloadSource = readFileSync(path.resolve(__dirname, "../media/preload.js"), "utf8");
  const pythonBin = process.env.PYTHON && fs.existsSync(process.env.PYTHON)
    ? process.env.PYTHON
    : process.platform === "win32"
      ? "python"
      : "python3";

  it(
    "sends a message, renders the CI mock model answer, and toggles air-gap through the built ragon launcher",
    async () => {
      expect(REAL_RAGON, "RAGON_REAL_BIN or RAGON_BIN must name the built ragon binary").not.toBe("");
      expect(fs.existsSync(REAL_RAGON), `missing built ragon at ${REAL_RAGON}`).toBe(true);
      expect(fs.existsSync(stubScript), `missing stub_model_server.py at ${stubScript}`).toBe(true);

      const { FakeWebviewView, Uri, registered, reset } = await import("../test/mocks/vscode");
      const { activate, deactivate } = await import("./extension");
      const { RpcClient } = await import("../../../desktop/ui/src/rpc");
      const { SERVER_EXITED, initialState, reduce } = await import("../../../desktop/ui/src/store");
      const { readAirgapped } = await import("./node");

      const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-real-node-")));
      const recordFile = path.join(root, "stub-requests.jsonl");
      const port = await freeLoopbackPort();
      const stubUrl = `http://127.0.0.1:${port}`;
      const stub = spawn(pythonBin, [stubScript, String(port), "--record", recordFile], {
        cwd: repoRoot,
        stdio: ["ignore", "ignore", "pipe"],
      });
      const subscriptions: { dispose(): void }[] = [];

      try {
        await waitHttp200(`${stubUrl}/v1/models`);
        reset();
        const { workspace, env } = makeScratchEnv(root, stubUrl);
        activate(
          { extensionUri: new Uri("/ext"), subscriptions } as never,
          {
            env,
            workspaceFolder: () => workspace,
            executableSetting: () => REAL_RAGON,
            restart: null,
          },
        );

        const view = new FakeWebviewView();
        (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);

        // Wire the shipped media/preload.js + desktop/ui RpcClient and Work reducer to the extension surface.
        const listeners: ((event: { data: unknown }) => void)[] = [];
        const windowObj: Record<string, unknown> = {
          addEventListener: (_name: string, listener: (event: { data: unknown }) => void) => {
            listeners.push(listener);
          },
        };
        let seen = view.webview.posted.length;
        const origPost = view.webview.postMessage.bind(view.webview);
        let state = initialState;
        let serverExits = 0;
        const client = new RpcClient({
          send: (message: object) =>
            (windowObj.electronBridge as { sendMessageFromView(m: unknown): Promise<unknown> })
              .sendMessageFromView({ type: "work/send", message })
              .then(() => undefined),
        });
        client.onNotification = (notification) => {
          state = reduce(state, { type: "notification", notification });
        };
        client.onServerRequest = (request) => {
          state = reduce(state, { type: "serverRequest", request });
        };

        view.webview.postMessage = (data: unknown) => {
          const p = origPost(data);
          while (seen < view.webview.posted.length) {
            const next = view.webview.posted[seen++];
            if (next && typeof next === "object" && "channel" in (next as Record<string, unknown>)) {
              const evt = next as { channel: string; payload: unknown };
              if (evt.channel === "work://message") client.receive(evt.payload);
              else if (evt.channel === "work://exit") {
                serverExits += 1;
                client.fail(SERVER_EXITED);
                state = reduce(state, { type: "server", status: "exited", error: SERVER_EXITED });
              }
            }
            for (const listener of listeners) listener({ data: next });
          }
          return p;
        };

        runInNewContext(preloadSource, {
          window: windowObj,
          acquireVsCodeApi: () => ({ postMessage: (msg: unknown) => view.webview.receive(msg) }),
        });
        const bridge = windowObj.electronBridge as { sendMessageFromView(msg: unknown): Promise<unknown> };

        const started = (await bridge.sendMessageFromView({ type: "work/start" })) as {
          started: boolean;
          served_model: string | null;
        };
        expect(started.started).toBe(true);

        await client.request("initialize", {
          clientInfo: { name: "ragon_vscode", title: "Ragon for VS Code", version: "0.9.10" },
          capabilities: { experimentalApi: true, requestAttestation: false },
        });
        await client.initialized();
        state = reduce(state, { type: "server", status: "ready" });

        const opened = await client.request("thread/start", {
          cwd: workspace,
          model: started.served_model,
        } as never);
        const threadId = opened.thread.id;
        state = reduce(state, { type: "opened", thread: opened.thread });

        const prompt = `Real extension turn ${randomUUID()}`;
        await client.request("turn/start", {
          threadId,
          input: [{ type: "text", text: prompt, text_elements: [] }],
        });

        const stopWait = Date.now() + 25_000;
        while (Date.now() < stopWait) {
          expect(serverExits, "app-server disconnected unexpectedly during turn").toBe(0);
          const turns = state.threads[threadId]?.turns ?? [];
          if (turns.length > 0 && turns[turns.length - 1].status === "completed") break;
          await new Promise((r) => setTimeout(r, 40));
        }

        const turns = state.threads[threadId]?.turns ?? [];
        expect(turns.length).toBeGreaterThan(0);
        expect(turns[turns.length - 1].status).toBe("completed");
        const renderedAnswers = turns[turns.length - 1].items
          .filter((item) => item.type === "agentMessage")
          .map((item) => (item.type === "agentMessage" ? item.text : ""));
        expect(renderedAnswers).toContain("pong");

        const recorded = fs.readFileSync(recordFile, "utf8");
        expect(recorded).toContain(prompt);

        // Air-gap toggle reaches the built `ragon airgapped` launcher and gates PolicyFilter.
        const initialAirgap = (await bridge.sendMessageFromView({
          type: "work/airgapped",
          thread: threadId,
        })) as { level: string };
        expect(initialAirgap.level).toBe("off");
        expect((await readAirgapped(REAL_RAGON, threadId, env, workspace)).level).toBe("off");

        await bridge.sendMessageFromView({ type: "work/airgapped-default", level: "on" });
        const afterOn = (await bridge.sendMessageFromView({
          type: "work/airgapped",
          thread: threadId,
        })) as { level: string };
        expect(afterOn.level).toBe("on");
        expect((await readAirgapped(REAL_RAGON, threadId, env, workspace)).level).toBe("on");
        const cliOn = JSON.parse(
          execFileSync(REAL_RAGON, ["airgapped", "--json"], { cwd: workspace, env, encoding: "utf8" }).trim(),
        ) as { level: string };
        expect(cliOn.level).toBe("on");

        await expect(
          bridge.sendMessageFromView({
            type: "work/send",
            message: { id: 404, method: "thread/shellCommand", params: { threadId, command: "echo no" } },
          }),
        ).rejects.toThrow(/airgapped|refused|not allowed|shell/i);

        await bridge.sendMessageFromView({ type: "work/airgapped-default", level: "off" });
        const afterOff = (await bridge.sendMessageFromView({
          type: "work/airgapped",
          thread: threadId,
        })) as { level: string };
        expect(afterOff.level).toBe("off");
        expect((await readAirgapped(REAL_RAGON, threadId, env, workspace)).level).toBe("off");
      } finally {
        for (const sub of subscriptions) sub.dispose();
        deactivate();
        stub.kill("SIGKILL");
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
    60_000,
  );

  it(
    "fails an in-flight turn when the real ragon app-server disconnects mid-turn",
    async () => {
      expect(REAL_RAGON, "RAGON_REAL_BIN or RAGON_BIN must name the built ragon binary").not.toBe("");
      expect(fs.existsSync(REAL_RAGON), `missing built ragon at ${REAL_RAGON}`).toBe(true);

      const { RpcClient } = await import("../../../desktop/ui/src/rpc");
      const { SERVER_EXITED, initialState, reduce } = await import("../../../desktop/ui/src/store");

      // Model server that answers /v1/models and holds /v1/responses open while app-server is killed.
      let resolveTurnHit: (() => void) | null = null;
      const turnHit = new Promise<void>((resolve) => {
        resolveTurnHit = resolve;
      });
      const openResponses: http.ServerResponse[] = [];
      const hangModel = http.createServer((req, res) => {
        if (req.method === "GET" && req.url?.startsWith("/v1/models")) {
          const body = JSON.stringify({
            object: "list",
            data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }],
          });
          res.writeHead(200, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) });
          res.end(body);
          return;
        }
        if (req.method === "POST" && req.url?.startsWith("/v1/responses")) {
          req.resume();
          req.on("end", () => {
            res.writeHead(200, { "Content-Type": "text/event-stream" });
            openResponses.push(res);
            resolveTurnHit?.();
          });
          return;
        }
        res.writeHead(404).end();
      });
      await new Promise<void>((resolve, reject) => hangModel.once("error", reject).listen(0, "127.0.0.1", resolve));
      const addr = hangModel.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-disconnect-")));
      const { workspace, env } = makeScratchEnv(root, `http://127.0.0.1:${port}`);

      let spawnedChild: ChildProcess | null = null;
      let state = initialState;
      const exits: (number | null)[] = [];
      const client = new RpcClient({
        send: (msg: object) => server.send(msg),
      });
      client.onNotification = (notification) => {
        state = reduce(state, { type: "notification", notification });
      };

      const server = new AppServer(
        {
          message: (payload) => client.receive(payload),
          protocolError: () => undefined,
          stderr: () => undefined,
          exit: (code) => {
            exits.push(code);
            client.fail(SERVER_EXITED);
            state = reduce(state, { type: "server", status: "exited", error: SERVER_EXITED });
          },
        },
        {
          env,
          cwd: workspace,
          restart: null,
          spawn: (found, events, opts) => {
            const proc = new ChildProcess(
              { file: found.path, args: APP_SERVER_ARGS, env: childEnvironment(opts.env), cwd: opts.cwd },
              events,
            );
            spawnedChild = proc;
            return proc;
          },
        },
      );

      try {
        server.start({ path: REAL_RAGON, via: "setting" });
        await client.request("initialize", {
          clientInfo: { name: "ragon_vscode", title: "Ragon for VS Code", version: "0.9.10" },
          capabilities: { experimentalApi: true, requestAttestation: false },
        });
        await client.initialized();
        state = reduce(state, { type: "server", status: "ready" });

        const opened = await client.request("thread/start", { cwd: workspace } as never);
        state = reduce(state, { type: "opened", thread: opened.thread });
        await client.request("turn/start", {
          threadId: opened.thread.id,
          input: [{ type: "text", text: "hold until disconnect", text_elements: [] }],
        });

        await turnHit;
        const pid = (spawnedChild as ChildProcess | null)?.pid;
        expect(typeof pid === "number" && pid > 0).toBe(true);
        process.kill(pid!, "SIGKILL");

        for (let i = 0; i < 100 && exits.length === 0; i++) {
          await new Promise((r) => setTimeout(r, 30));
        }
        expect(exits.length).toBe(1);
        expect(state.server).toBe("exited");
        await expect(client.request("thread/list", { limit: 5 })).rejects.toThrow(/not running|exited/i);
      } finally {
        server.stop();
        for (const res of openResponses) res.destroy();
        hangModel.closeAllConnections();
        await new Promise<void>((resolve) => hangModel.close(() => resolve()));
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
    60_000,
  );
});

it.runIf(process.platform === "win32")("takes no path without a drive on Windows itself", () => {
  const all = () => true;
  expect(findRagon({ setting: "\\tools\\ragon.exe", env: {}, isFile: all })).toBeNull();
  expect(findRagon({ env: { PATH: "\\tools" }, isFile: all })).toBeNull();
});
